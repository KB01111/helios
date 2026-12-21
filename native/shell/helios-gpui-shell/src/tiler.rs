//! Helios Desktop's tiling controller: the one owner of window tiling while the shell runs, with or without the hub.
//!
//! This half is the decision-making, written against [`Desk`] so every behavior is tested with a fake desktop; the
//! Win32 half (`tiler_win32.rs`) feeds it window events and hot keys on its own thread and implements `Desk` with
//! documented calls only (`SetWindowPos`, DWM frame bounds, no injection into other processes).
//!
//! - Each display has a workspace (master and stack, `helios_tiling`). Opening, closing, minimizing or cloaking a
//!   window reflows its display.
//! - Every move is journaled and verified ([`helios_tiling::journal`]): a window that refuses two moves floats for
//!   good, and Helios puts back only windows it verifiably moved and that are still where it left them.
//! - Dragging a tiled window onto another swaps them; dropping it anywhere else snaps it back. Floating a window
//!   hands it back where it was.
//! - Nothing moves while a full-screen window or game is in front; the display catches up when it leaves.
//! - Tiling shortcuts and drags leave [`Cue`]s for the overlay (`tile_overlay.rs`): the focus frame glides to the
//!   focused tile, and a drag shows where the window will land. Only the overlay animates; each window is placed
//!   once.
//! - A display that disappears hands its windows to the primary display; layouts are saved per workspace and display
//!   by app slot, so they survive new window handles and fall back when a monitor is gone.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use helios_tiling::journal::{Check, Journal};
use helios_tiling::policy::{self, Candidate};
use helios_tiling::saved::{self, SavedLayouts};
use helios_tiling::template::{self, Role, Template};
use helios_tiling::{Direction, Layout, Rect, WindowId, Workspace};

pub use crate::tile_overlay::Cue;

/// One display as the controller needs it. `key` is stable across sessions (the monitor's device interface name).
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub key: String,
    pub work_area: Rect,
    pub scale: f64,
}

/// The desktop as the controller sees it. Implemented with Win32 in `tiler_win32.rs` and by a fake in the tests.
pub trait Desk {
    /// Physical cursor position and Shift state during an interactive move.
    fn drag_pointer(&self) -> Option<(i32, i32, bool)> {
        None
    }
    /// Top-level windows, front to back.
    fn windows(&self) -> Vec<WindowId>;
    /// `None` once the window is gone.
    fn candidate(&self, window: WindowId) -> Option<Candidate>;
    /// The visible frame (DWM extended frame bounds), in physical pixels.
    fn frame(&self, window: WindowId) -> Option<Rect>;
    fn display_of(&self, window: WindowId) -> Option<String>;
    /// Every display, the primary first.
    fn displays(&self) -> Vec<Display>;
    /// The window's app: its AppUserModelID, else its executable path.
    fn app_of(&self, window: WindowId) -> Option<String>;
    fn foreground(&self) -> Option<WindowId>;
    /// Moves a window's visible frame to `rect` without activating it.
    fn place(&mut self, window: WindowId, rect: Rect);
    /// Check saved screen coordinates against the displays still attached at release.
    fn restore_target(&self, original: Rect) -> Rect {
        original
    }
    /// A minimized window: moves its restore position by however far `to` is from `from` (both visible frames),
    /// leaving it minimized.
    fn place_normal(&mut self, window: WindowId, from: Rect, to: Rect);
    /// A minimized window's restore frame, roughly (from its placement record; borders within the journal's
    /// tolerance).
    fn normal_frame(&self, window: WindowId) -> Option<Rect>;
    /// Where a maximized window goes when un-maximized (its restore frame); `None` for a window that is not
    /// maximized. Placing a window un-maximizes it, so this is read before the first move.
    fn maximized_normal(&self, window: WindowId) -> Option<Rect>;
    /// Puts a window back to maximized, with `normal` as the frame it un-maximizes to. A minimized window stays
    /// minimized and restores to maximized.
    fn restore_maximized(&mut self, window: WindowId, normal: Rect);
    fn activate(&mut self, window: WindowId);
    fn launch(&mut self, app: &str);
    /// The clock that limits how long a template waits for an app it started.
    fn now(&self) -> Instant;
}

/// How long a template waits for an app it started to show a window. Running the template again meanwhile does not
/// start the app again; past this, the workspace says which role stayed empty and stops waiting.
pub const LAUNCH_WAIT: Duration = Duration::from_secs(45);

/// An app a template started that has not shown a window Helios tiles yet.
#[derive(Clone, Debug)]
struct Awaiting {
    role: Role,
    app: String,
    /// The display the template runs on: the window joins it wherever the app opens it.
    space: String,
    until: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Shown, restored from minimized, uncloaked, or worth another look (a window that was not ready yet).
    Shown(WindowId),
    /// Destroyed.
    Gone(WindowId),
    /// Hidden or cloaked; the handle can still be shown again.
    Hidden(WindowId),
    Minimized(WindowId),
    Foreground(WindowId),
    /// The user started moving or resizing a window with the mouse.
    MoveSizeStart(WindowId),
    /// The window being dragged moved (only reported between `MoveSizeStart` and `MoveSizeEnd`).
    Moving(WindowId),
    /// A move or resize the user made with the mouse ended.
    MoveSizeEnd(WindowId),
    DisplaysChanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Focus(Direction),
    Move(Direction),
    Grow,
    Shrink,
    /// Floats the foreground window, or tiles it again.
    ToggleFloat,
    Fullscreen,
    /// Takes in every window that should tile and puts every tile back in place.
    Retile,
    Mosaic,
    /// Arranges a template workspace (`code`) on the foreground window's display, starting its missing apps.
    Workspace(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub active: bool,
    /// A full-screen window or game is in front.
    pub paused: bool,
    pub windows: usize,
    /// The template workspace on the primary display, if any.
    pub workspace: Option<String>,
}

#[derive(Clone, Debug)]
struct Space {
    tiles: Workspace,
    /// The saved-layout name: `desktop`, or a template id once one is applied.
    name: String,
    dirty: bool,
    /// The display geometry used to arrange the current tiles.
    display: Option<Display>,
}

impl Space {
    fn new(layout: Layout) -> Self {
        Self { tiles: Workspace::new(layout), name: DEFAULT_WORKSPACE.into(), dirty: true, display: None }
    }
}

pub const DEFAULT_WORKSPACE: &str = "desktop";

#[derive(Default)]
pub struct Tiler {
    layout: Layout,
    active: bool,
    paused: bool,
    gaps: String,
    spaces: HashMap<String, Space>,
    journal: Journal,
    /// Natural frames for live windows that temporarily left their tiles.
    preferred: HashMap<WindowId, Rect>,
    /// Floated by the user or after refusing to move. Cleared when the window goes away.
    floating: HashSet<WindowId>,
    /// Waiting for their move to be verified.
    pending: Vec<WindowId>,
    /// Windows that were maximized before Helios first moved them, with the frame each un-maximizes to. Tiling
    /// un-maximizes a window, so putting it back means maximizing it again, not placing it at the maximized frame.
    maximized: HashMap<WindowId, Rect>,
    saved: SavedLayouts,
    desktop_layout_key: Option<String>,
    saved_changed: bool,
    /// The app for each Code role; refreshed by the Win32 side before a template runs.
    roles: Vec<(Role, Option<String>)>,
    /// Apps a template started, until their window arrives or [`LAUNCH_WAIT`] runs out.
    awaiting: Vec<Awaiting>,
    /// Windows already used to fill a role, including across minimize and restore.
    claimed: HashSet<WindowId>,
    /// The tile being dragged, and the last drop target shown for it.
    dragging: Option<WindowId>,
    drag_target: Option<Cue>,
    /// What the overlay should show next; drained by the Win32 side.
    cues: Vec<Cue>,
}

impl Tiler {
    pub fn new(saved: SavedLayouts, gaps: &str) -> Self {
        Self { saved, gaps: gaps.into(), ..Self::default() }
    }

    pub fn for_desktop(saved: SavedLayouts, gaps: &str, workspace: Option<&str>) -> Self {
        let mut tiler = Self::new(saved, gaps);
        tiler.set_desktop_workspace(workspace);
        tiler
    }

    pub fn active(&self) -> bool {
        self.active
    }

    pub fn status(&self, desk: &impl Desk) -> Status {
        let primary = desk.displays().into_iter().next().map(|d| d.key);
        Status {
            active: self.active,
            paused: self.paused,
            windows: self.spaces.values().map(|s| s.tiles.len()).sum(),
            workspace: primary
                .and_then(|key| self.spaces.get(&key))
                .map(|s| s.name.clone())
                .filter(|name| name != DEFAULT_WORKSPACE),
        }
    }

    /// Only the current workspace owns the file contents and role bindings.
    pub fn switch_to(&mut self, mut next: Self) -> Self {
        std::mem::swap(&mut self.saved, &mut next.saved);
        std::mem::swap(&mut self.saved_changed, &mut next.saved_changed);
        std::mem::swap(&mut self.roles, &mut next.roles);
        std::mem::replace(self, next)
    }

    pub fn set_desktop_workspace(&mut self, workspace: Option<&str>) {
        self.desktop_layout_key = workspace.map(|id| format!("desktop-workspace:{id}"));
    }

    fn layout_key<'a>(&'a self, name: &'a str) -> &'a str {
        if name == DEFAULT_WORKSPACE { self.desktop_layout_key.as_deref().unwrap_or(name) } else { name }
    }

    /// Destroy notifications also invalidate sleeping trees, without arranging them.
    pub fn destroyed(&mut self, window: WindowId) {
        self.remove(window);
        self.floating.remove(&window);
        self.claimed.remove(&window);
        self.journal.forget(window);
        self.maximized.remove(&window);
        self.preferred.remove(&window);
    }

    /// Detach a live window so its next workspace can still release its original placement.
    pub fn transfer_window(&mut self, window: WindowId, frame: Option<Rect>, destination: &mut Self) {
        self.remove(window);
        self.floating.remove(&window);
        self.claimed.remove(&window);
        // The move may have landed before the verification timer fired.
        if let Some((actual, target)) = frame.zip(self.journal.outstanding(window))
            && helios_tiling::journal::near(actual, target, helios_tiling::journal::TOLERANCE)
        {
            self.journal.verify(window, actual);
        }
        self.journal.transfer(window, &mut destination.journal);
        destination.maximized.extend(self.maximized.remove(&window).map(|normal| (window, normal)));
        destination.preferred.extend(self.preferred.remove(&window).map(|frame| (window, frame)));
    }

    /// Saved layouts to write, when they changed since the last call.
    pub fn take_saved(&mut self) -> Option<String> {
        std::mem::take(&mut self.saved_changed).then(|| self.saved.to_json())
    }

    pub fn tiled(&self, window: WindowId) -> bool {
        self.space_of(window).is_some()
    }

    /// The tile being dragged, while one is.
    pub fn dragging(&self) -> Option<WindowId> {
        self.dragging
    }

    /// The overlay cues since the last call.
    pub fn take_cues(&mut self) -> Vec<Cue> {
        std::mem::take(&mut self.cues)
    }

    /// Flashes the focus frame on `window`'s tile, where the last arrange put it. Never while paused.
    fn cue_focus(&mut self, window: WindowId, desk: &impl Desk, dropped: bool) {
        if self.paused {
            return;
        }
        let Some((key, rect)) = self.spaces.iter().find_map(|(k, s)| s.tiles.tile(window).map(|r| (k.clone(), r)))
        else {
            return;
        };
        let scale = desk.displays().into_iter().find(|d| d.key == key).map_or(1., |d| d.scale);
        self.cues.push(if dropped { Cue::Drop { rect, scale } } else { Cue::Focus { rect, scale } });
    }

    /// Where the dragged window would land now: the tile under its center (a swap) or its own tile (back).
    fn drag_moved(&mut self, window: WindowId, desk: &impl Desk) {
        if self.dragging != Some(window) || self.paused {
            return;
        }
        let Some(frame) = desk.frame(window) else { return };
        let Some(from) = self.space_of(window) else { return };
        let target = self.drop_target(window, frame, desk);
        let (rect, scale, swap) = if let Some((to, other)) = target {
            let space = &self.spaces[to];
            let Some(display) = &space.display else { return };
            let tiles = &space.tiles;
            let rect = if tiles.fullscreen().is_none() && tiles.layout == Layout::Master {
                // Without fullscreen, the swap simply replaces the occupant of the same slot.
                tiles.tile(other)
            } else {
                let tiles = self.preview_swap(window, other, from, to);
                tiles.tile(window)
            };
            let Some(rect) = rect else { return };
            (rect, display.scale, true)
        } else {
            let space = &self.spaces[from];
            let Some(rect) = space.tiles.tile(window) else { return };
            (rect, space.display.as_ref().map_or(1., |d| d.scale), false)
        };
        let cue = Cue::Target { rect, scale, swap };
        if self.drag_target != Some(cue) {
            self.drag_target = Some(cue);
            self.cues.push(cue);
        }
    }

    fn under_pointer(&self, desk: &impl Desk) -> Option<(&str, &Space, i32, i32)> {
        let (x, y, shift) = desk.drag_pointer()?;
        self.spaces.iter().find_map(|(key, space)| {
            let display = space.display.as_ref()?;
            let a = display.work_area;
            let edge = (24. * display.scale) as i32;
            (a.contains(x, y) && (shift || (x - a.x).min(a.right() - x).min(y - a.y).min(a.bottom() - y) <= edge))
                .then_some((key.as_str(), space, x, y))
        })
    }

    // A Mosaic swap can reflow every neighbour. Use the same simulated layout
    // for the active target and all the surrounding outlines.
    fn preview_swap(&self, window: WindowId, other: WindowId, from: &str, to: &str) -> Workspace {
        let space = &self.spaces[to];
        let display = space.display.as_ref().expect("preview requires a connected display");
        // Fullscreen belongs to a window, not its slot. Run the same swap and placement rules as the drop.
        let mut tiles = space.tiles.clone();
        if from == to {
            tiles.swap(window, other);
        } else {
            Self::replace_tile(&mut tiles, other, window);
            if let Some(r) = self.spaces[from].tiles.preferred(window) {
                tiles.prefer(window, r);
            }
        }
        let (inner, outer) = policy::gap_pixels(&self.gaps, display.scale);
        tiles.arrange(display.work_area, inner, outer);
        tiles
    }

    pub fn drop_zones(&self, desk: &impl Desk) -> Vec<(Rect, f64)> {
        let Some(window) = self.dragging.filter(|_| !self.paused) else { return Vec::new() };
        let Some((to, space, x, y)) = self.under_pointer(desk) else { return Vec::new() };
        let preview = Self::nearest(space, x, y)
            .filter(|&other| {
                other != window && (space.tiles.layout == Layout::Mosaic || space.tiles.fullscreen().is_some())
            })
            .and_then(|other| Some(self.preview_swap(window, other, self.space_of(window)?, to)));
        let tiles = preview.as_ref().unwrap_or(&space.tiles);
        let scale = space.display.as_ref().map_or(1., |d| d.scale);
        tiles.windows().iter().filter_map(|&id| tiles.tile(id).map(|rect| (rect, scale))).collect()
    }

    fn nearest(space: &Space, x: i32, y: i32) -> Option<WindowId> {
        space.tiles.windows().iter().copied().min_by_key(|&id| {
            space.tiles.tile(id).map_or(i64::MAX, |r| {
                let dx = i64::from(x.clamp(r.x, r.right()) - x);
                let dy = i64::from(y.clamp(r.y, r.bottom()) - y);
                dx * dx + dy * dy
            })
        })
    }

    fn drop_target(&self, window: WindowId, frame: Rect, desk: &impl Desk) -> Option<(&str, WindowId)> {
        if let Some((key, space, x, y)) = self.under_pointer(desk) {
            // Include the dragged slot so hovering it still means snap back.
            let nearest = Self::nearest(space, x, y);
            return nearest.filter(|&id| id != window).map(|id| (key, id));
        }
        let (x, y) = (frame.x + frame.width / 2, frame.y + frame.height / 2);
        self.spaces.iter().find_map(|(key, s)| s.tiles.window_at(x, y, Some(window)).map(|other| (key.as_str(), other)))
    }

    fn replace_tile(tiles: &mut Workspace, outgoing: WindowId, incoming: WindowId) {
        tiles.add(incoming);
        tiles.swap(outgoing, incoming);
        tiles.remove(outgoing);
    }

    fn end_drag(&mut self) {
        if self.dragging.take().is_some() {
            self.drag_target = None;
            self.cues.push(Cue::EndDrag);
        }
    }

    /// Whether a move is waiting to be verified.
    /// Moves wait to be checked. Never while paused: a fullscreen game gets no timers from Helios.
    pub fn has_pending(&self) -> bool {
        !self.paused && !self.pending.is_empty()
    }

    fn space_of(&self, window: WindowId) -> Option<&str> {
        self.spaces.iter().find(|(_, s)| s.tiles.contains(window)).map(|(k, _)| k.as_str())
    }

    pub fn set_gaps(&mut self, gaps: &str, desk: &mut impl Desk) {
        if self.gaps != gaps {
            self.gaps = gaps.into();
            self.spaces.values_mut().for_each(|s| s.dirty = true);
            self.arrange(desk);
        }
    }

    /// Resume the workspace tree and reconcile windows closed or opened while it slept.
    pub fn resume_workspace(&mut self, desk: &mut impl Desk, gaps: &str) {
        self.dragging = None;
        self.drag_target = None;
        self.cues.push(Cue::Clear);
        if !self.active {
            self.gaps = gaps.into();
            self.enable(desk);
            return;
        }
        self.paused = desk.foreground().and_then(|w| desk.candidate(w)).is_some_and(|c| policy::suspended(&c));
        let stale: Vec<_> = self
            .spaces
            .values()
            .flat_map(|space| space.tiles.windows().iter().copied())
            .filter(|w| desk.candidate(*w).is_none_or(|c| !policy::should_tile(&c)))
            .collect();
        for w in stale {
            // Destruction is reported separately. Parked and minimized windows retain their journal.
            self.remove(w);
        }
        self.set_gaps(gaps, desk);
        self.handle(Event::DisplaysChanged, desk);
        for w in desk.windows() {
            self.handle(Event::Shown(w), desk);
        }
        self.arrange(desk);
    }

    /// Starts tiling: takes in every window that should tile, the frontmost focused, and lays out each display.
    pub fn enable(&mut self, desk: &mut impl Desk) {
        if self.active {
            return;
        }
        self.active = true;
        self.paused = desk.foreground().and_then(|w| desk.candidate(w)).is_some_and(|c| policy::suspended(&c));
        let front_to_back = desk.windows();
        for &window in front_to_back.iter().rev() {
            self.adopt(window, desk);
        }
        for display in desk.displays().into_iter().rev() {
            self.apply_saved(&display.key, desk);
        }
        self.arrange(desk);
    }

    /// Stops tiling and hands every window back: each one Helios moved goes back where it was, unless it has moved
    /// since.
    pub fn disable(&mut self, desk: &mut impl Desk) {
        if !self.active {
            return;
        }
        self.active = false;
        self.dragging = None;
        self.drag_target = None;
        self.cues.push(Cue::Clear);
        self.release_available(desk, |_| false);
        self.spaces.clear();
        self.preferred.clear();
        self.pending.clear();
        self.floating.clear();
        self.maximized.clear();
        self.awaiting.clear();
        self.claimed.clear();
    }

    pub fn recovery_target(&self, window: WindowId, frame: Rect) -> Option<(Rect, bool)> {
        match self.maximized.get(&window) {
            Some(&normal) => self.journal.verified_original(window, frame).map(|_| (normal, true)),
            None => self.journal.release_target(window, frame).map(|original| (original, false)),
        }
    }

    /// A retired workspace may still have windows parked off screen. Keep their original
    /// placements until the parking move has been undone and the frame can be verified.
    pub fn release_available(&mut self, desk: &mut impl Desk, parked: impl Fn(WindowId) -> bool) -> bool {
        let mut windows: Vec<WindowId> = self.spaces.values().flat_map(|s| s.tiles.windows().to_vec()).collect();
        // Minimized tiles left the layout but still have their restore position on a tile.
        windows.extend(self.journal.moved().filter(|w| !windows.contains(w)).collect::<Vec<_>>());
        let mut pending = false;
        for window in windows {
            if parked(window) {
                pending = true;
                continue;
            }
            self.remove(window);
            if desk.candidate(window).is_some_and(|c| c.minimized) {
                let maximized = self.maximized.remove(&window);
                if let Some((placed, original)) = self.journal.release_minimized(window, desk.normal_frame(window)) {
                    match maximized {
                        // It will restore to maximized again, un-maximizing to the frame it had.
                        Some(normal) => desk.restore_maximized(window, normal),
                        None => desk.place_normal(window, placed, desk.restore_target(original)),
                    }
                }
                continue;
            }
            self.release(window, desk);
        }
        pending
    }

    fn release(&mut self, window: WindowId, desk: &mut impl Desk) {
        self.preferred.remove(&window);
        if let Some(current) = desk.frame(window)
            && let Some((original, maximized)) = self.recovery_target(window, current)
        {
            if maximized {
                if desk.maximized_normal(window).is_none() {
                    desk.restore_maximized(window, original);
                }
            } else {
                desk.place(window, desk.restore_target(original));
            }
        }
        self.maximized.remove(&window);
        self.journal.forget(window);
    }

    /// Adds a window to its display's workspace if it should tile. True when added.
    fn adopt(&mut self, window: WindowId, desk: &impl Desk) -> bool {
        if self.tiled(window) {
            if self.claim_awaited(window, desk) {
                self.follow_template(window, desk);
            }
            return false;
        }
        if self.floating.contains(&window) || self.journal.refused(window) {
            return false;
        }
        let Some(candidate) = desk.candidate(window) else {
            return false;
        };
        if !policy::should_tile(&candidate) {
            return false;
        }
        let Some(display) = desk.display_of(window) else {
            return false;
        };
        let space = self.spaces.entry(display).or_insert_with(|| Space::new(self.layout));
        space.tiles.add(window);
        if let Some(frame) =
            self.preferred.remove(&window).or_else(|| desk.maximized_normal(window)).or_else(|| desk.frame(window))
        {
            space.tiles.prefer(window, frame);
        }
        space.dirty = true;
        if self.journal.pending(window) && !self.pending.contains(&window) {
            self.pending.push(window);
        }
        self.claim_awaited(window, desk);
        self.follow_template(window, desk);
        true
    }

    fn apply_saved(&mut self, key: &str, desk: &impl Desk) {
        let name = self.spaces.get(key).map(|space| space.name.as_str()).unwrap_or(DEFAULT_WORKSPACE);
        let name = self.layout_key(name);
        let layout = self
            .saved
            .layouts
            .iter()
            .find(|layout| layout.workspace == name && layout.display == key)
            .or_else(|| self.spaces.contains_key(key).then(|| self.saved.find(name, key)).flatten());
        if let Some(layout) = layout {
            self.layout = layout.layout;
            if let Some(space) = self.spaces.get_mut(key) {
                space.dirty |= saved::apply(layout, &mut space.tiles, |w| desk.app_of(w));
            }
            // Layout is workspace-wide. Displays are restored primary last.
            for other in self.spaces.values_mut() {
                if other.tiles.layout != self.layout {
                    other.tiles.layout = self.layout;
                    other.dirty = true;
                }
            }
        }
    }

    fn remember(&mut self, key: &str, desk: &impl Desk) {
        if let Some(space) = self.spaces.get(key) {
            let name = self.layout_key(&space.name).to_owned();
            self.saved.save(&name, key, &space.tiles, |w| desk.app_of(w));
            self.saved_changed = true;
        }
    }

    fn remove(&mut self, window: WindowId) -> bool {
        self.pending.retain(|&w| w != window);
        let mut removed = false;
        for space in self.spaces.values_mut() {
            let preferred = space.tiles.preferred(window);
            if space.tiles.remove(window) {
                if let Some(frame) = preferred {
                    self.preferred.insert(window, frame);
                }
                space.dirty = true;
                removed = true;
            }
        }
        if removed && self.dragging == Some(window) {
            self.end_drag();
        }
        removed
    }

    pub fn handle(&mut self, event: Event, desk: &mut impl Desk) {
        if !self.active {
            return;
        }
        let mut refocus = None;
        match event {
            // A drag only moves the overlay: nothing is laid out until it ends.
            Event::MoveSizeStart(window) => {
                if self.tiled(window) && !self.paused {
                    self.dragging = Some(window);
                    self.drag_target = None;
                }
                return;
            }
            Event::Moving(window) => {
                self.drag_moved(window, desk);
                return;
            }
            Event::Shown(window) => {
                self.adopt(window, desk);
            }
            Event::Gone(window) => self.destroyed(window),
            Event::Hidden(window) => {
                self.remove(window);
                self.floating.remove(&window);
                self.journal.forget(window);
                self.maximized.remove(&window);
                self.preferred.remove(&window);
            }
            Event::Minimized(window) => {
                self.remove(window);
            }
            Event::Foreground(window) => {
                let candidate = desk.candidate(window);
                let suspend = candidate.as_ref().is_some_and(policy::suspended);
                if suspend != self.paused {
                    self.paused = suspend;
                    // A full-screen game: no overlay over it, and no drag in progress.
                    if suspend {
                        self.dragging = None;
                        self.drag_target = None;
                        self.cues.push(Cue::Clear);
                    }
                }
                // A tiled window that went full screen by itself (F11 in a browser, a video) stops being a tile.
                if candidate.as_ref().is_some_and(|c| c.fullscreen) && self.remove(window) {
                    self.journal.forget(window);
                    self.maximized.remove(&window);
                    self.preferred.remove(&window);
                } else if !self.tiled(window) && !self.floating.contains(&window) {
                    self.adopt(window, desk);
                }
                for space in self.spaces.values_mut() {
                    let fullscreen = space.tiles.fullscreen();
                    space.tiles.focus(window);
                    // Focus moving off a fullscreen tile ends its fullscreen: lay the display out again.
                    if space.tiles.fullscreen() != fullscreen {
                        space.dirty = true;
                    }
                }
            }
            Event::MoveSizeEnd(window) => {
                let dragged = self.dragging == Some(window);
                if dragged {
                    self.end_drag();
                    refocus = Some(window);
                }
                self.dropped(window, desk);
            }
            Event::DisplaysChanged => self.displays_changed(desk),
        }
        self.arrange(desk);
        if let Some(window) = refocus {
            self.cue_focus(window, desk, true);
        }
    }

    /// A user's drag ended. Onto another tile: the two swap (across displays too). Anywhere else: back to its tile.
    /// A floating window keeps the user's placement, so a later restore leaves it alone.
    fn dropped(&mut self, window: WindowId, desk: &mut impl Desk) {
        let Some(frame) = desk.frame(window) else {
            return;
        };
        let Some(from) = self.space_of(window).map(str::to_owned) else {
            if self.journal.user_moved(window, frame) {
                self.maximized.remove(&window);
            }
            return;
        };
        let target = self.drop_target(window, frame, desk).map(|(key, other)| (key.to_owned(), other));
        self.swap_slots(window, from, target, desk);
    }

    pub fn overview_swap(&mut self, window: WindowId, other: WindowId, desk: &mut impl Desk) -> bool {
        if self.paused || self.dragging.is_some() || window == other {
            return false;
        }
        let (Some(from), Some(to)) = (self.space_of(window), self.space_of(other)) else { return false };
        self.swap_slots(window, from.to_owned(), Some((to.to_owned(), other)), desk);
        self.arrange(desk);
        true
    }

    fn swap_slots(&mut self, window: WindowId, from: String, target: Option<(String, WindowId)>, desk: &impl Desk) {
        match target {
            Some((to, other)) if to == from => {
                let space = self.spaces.get_mut(&from).expect("space");
                space.tiles.swap(window, other);
                space.dirty = true;
                self.journal.unsettle(other);
                self.remember(&from, desk);
            }
            Some((to, other)) => {
                let first = self.spaces[&from].tiles.preferred(window);
                let second = self.spaces[&to].tiles.preferred(other);
                let a = self.spaces.get_mut(&from).expect("space");
                Self::replace_tile(&mut a.tiles, window, other);
                if let Some(r) = second {
                    a.tiles.prefer(other, r);
                }
                a.dirty = true;
                let b = self.spaces.get_mut(&to).expect("space");
                Self::replace_tile(&mut b.tiles, other, window);
                if let Some(r) = first {
                    b.tiles.prefer(window, r);
                }
                b.dirty = true;
                self.journal.unsettle(other);
            }
            None => {}
        }
        self.journal.unsettle(window);
        if let Some(space) = self.spaces.get_mut(&from) {
            space.dirty = true;
        }
    }

    fn displays_changed(&mut self, desk: &mut impl Desk) {
        let displays = desk.displays();
        let Some(primary) = displays.first().map(|d| d.key.clone()) else {
            return;
        };
        let gone: Vec<String> =
            self.spaces.keys().filter(|key| !displays.iter().any(|d| &d.key == *key)).cloned().collect();
        for key in gone {
            let space = self.spaces.remove(&key).expect("space");
            let target = self.spaces.entry(primary.clone()).or_insert_with(|| Space::new(self.layout));
            for &window in space.tiles.windows() {
                target.tiles.add(window);
                if let Some(r) = space.tiles.preferred(window) {
                    target.tiles.prefer(window, r);
                }
                self.journal.unsettle(window);
            }
            target.dirty = true;
        }
        self.apply_saved(&primary, desk);
        self.spaces.values_mut().for_each(|s| s.dirty = true);
    }

    /// Keeps a template workspace's roles in place as their apps open.
    fn follow_template(&mut self, window: WindowId, desk: &impl Desk) {
        let Some(key) = self.space_of(window).map(str::to_owned) else {
            return;
        };
        let space = self.spaces.get_mut(&key).expect("space");
        let Some(template) = template_by_id(&space.name) else {
            return;
        };
        let windows: Vec<(WindowId, String)> =
            space.tiles.windows().iter().map(|&w| (w, desk.app_of(w).unwrap_or_default())).collect();
        let plan = template::plan(&template, &self.roles, &windows);
        if space.tiles.reorder(&plan.order) {
            space.dirty = true;
        }
    }

    /// Runs a keyboard or palette command. Returns a line for the shell's notice, when there is something to say.
    pub fn command(&mut self, command: Command, desk: &mut impl Desk) -> Option<String> {
        if !self.active {
            return Some("Window tiling is off. Turn it on from Quick Access.".into());
        }
        let foreground = desk.foreground();
        let key = foreground.and_then(|w| self.space_of(w).map(str::to_owned));
        let mut notice = None;
        match command {
            Command::Mosaic => {
                let mosaic = self.layout != Layout::Mosaic;
                self.layout = if mosaic { Layout::Mosaic } else { Layout::Master };
                for space in self.spaces.values_mut() {
                    space.tiles.layout = self.layout;
                    space.dirty = true;
                }
                notice = Some(if mosaic { "Mosaic layout" } else { "Master layout" }.into());
            }
            Command::Focus(direction) => {
                if let (Some(window), Some(key)) = (foreground, &key) {
                    let space = self.spaces.get_mut(key).expect("space");
                    let fullscreen = space.tiles.fullscreen();
                    space.tiles.focus(window);
                    let next = space.tiles.neighbor(direction);
                    if let Some(next) = next {
                        space.tiles.focus(next);
                        desk.activate(next);
                    }
                    if space.tiles.fullscreen() != fullscreen {
                        space.dirty = true;
                        self.arrange(desk);
                    }
                    self.cue_focus(next.unwrap_or(window), desk, false);
                }
                return None;
            }
            Command::Move(direction) => {
                if let (Some(window), Some(key)) = (foreground, &key) {
                    let space = self.spaces.get_mut(key).expect("space");
                    space.tiles.focus(window);
                    if space.tiles.swap_direction(direction) {
                        space.dirty = true;
                        self.remember(key, desk);
                    }
                }
            }
            Command::Grow | Command::Shrink => {
                if let (Some(window), Some(key)) = (foreground, &key) {
                    let space = self.spaces.get_mut(key).expect("space");
                    space.tiles.focus(window);
                    // Grow makes the focused window bigger: the main window's edge moves right, a stack window's left.
                    let main = space.tiles.windows().first() == Some(&window);
                    let right = matches!(command, Command::Grow) == main;
                    if space.tiles.resize(if right { Direction::Right } else { Direction::Left }) {
                        space.dirty = true;
                        self.remember(key, desk);
                    }
                }
            }
            Command::ToggleFloat => {
                let window = foreground?;
                if self.remove(window) {
                    self.floating.insert(window);
                    self.release(window, desk);
                    notice = Some("Floating. The same shortcut tiles it again.".into());
                } else if (self.floating.remove(&window) || desk.candidate(window).is_some())
                    && !self.adopt(window, desk)
                {
                    notice = Some("This window does not tile (a dialog, a game, or an app Helios cannot move).".into());
                }
            }
            Command::Fullscreen => {
                if let (Some(window), Some(key)) = (foreground, &key) {
                    let space = self.spaces.get_mut(key).expect("space");
                    space.tiles.focus(window);
                    space.tiles.toggle_fullscreen();
                    space.dirty = true;
                }
            }
            Command::Retile => {
                for window in desk.windows().into_iter().rev() {
                    self.adopt(window, desk);
                }
                for space in self.spaces.values_mut() {
                    for &window in space.tiles.windows() {
                        self.journal.unsettle(window);
                    }
                    space.dirty = true;
                }
                let count: usize = self.spaces.values().map(|s| s.tiles.len()).sum();
                notice = Some(if count == 1 { "Tiled 1 window".into() } else { format!("Tiled {count} windows") });
            }
            Command::Workspace(id) => {
                let template = template_by_id(&id)?;
                notice = Some(self.open_template(template, foreground, desk));
            }
        }
        self.arrange(desk);
        // The frame shows which tile the shortcut acted on, where it now is.
        if let Some(window) = foreground.filter(|&w| self.tiled(w)) {
            self.cue_focus(window, desk, false);
        }
        notice
    }

    pub fn set_roles(&mut self, roles: Vec<(Role, Option<String>)>) {
        self.roles = roles;
        self.awaiting.retain(|wait| {
            self.roles.iter().any(|(role, app)| {
                *role == wait.role && app.as_ref().is_some_and(|app| saved::app_key(app) == saved::app_key(&wait.app))
            })
        });
    }

    fn open_template(&mut self, template: Template, foreground: Option<WindowId>, desk: &mut impl Desk) -> String {
        let key = foreground
            .and_then(|w| desk.display_of(w))
            .or_else(|| desk.displays().into_iter().next().map(|d| d.key))
            .unwrap_or_default();
        let now = desk.now();
        self.awaiting.retain(|a| a.until > now);
        self.spaces.entry(key.clone()).or_insert_with(|| Space::new(self.layout));
        self.gather_roles(&template, &key, desk);
        let windows = self.space_apps(&key, desk);
        let plan = template::plan(&template, &self.roles, &windows);
        // Windows the plan already assigned must not consume a wait for another role on restore.
        let filled = template.roles.len() - plan.launch.len() - plan.missing.len();
        self.claimed.extend(plan.order.iter().take(filled).copied());
        let space = self.spaces.get_mut(&key).expect("space");
        space.name = template.id.into();
        space.dirty = true;
        space.tiles.reorder(&plan.order);
        if let Some(layout) = self.saved.find(template.id, &key) {
            space.tiles.set_master_ratio(layout.master_ratio);
        }
        let (mut starting, mut waiting, mut floating) = (Vec::new(), Vec::new(), Vec::new());
        let mut started: Vec<&str> = Vec::new();
        for (role, app) in &plan.launch {
            // The user floated this app's window: it stays where they put it, and no second copy is started.
            if self
                .floating
                .iter()
                .any(|&w| desk.candidate(w).is_some() && desk.app_of(w).is_some_and(|a| template::same_app(app, &a)))
            {
                floating.push(*role);
                continue;
            }
            // Started by an earlier run and still on its way: wait for it (on this display now) instead of
            // starting it again.
            if let Some(awaited) = self.awaiting.iter_mut().find(|a| a.role == *role && template::same_app(&a.app, app))
            {
                awaited.space.clone_from(&key);
                waiting.push(*role);
                continue;
            }
            // One app chosen for two roles is started once per run; each role still gets a window of its own.
            if !started.iter().any(|s| template::same_app(s, app)) {
                desk.launch(app);
                started.push(app);
            }
            self.awaiting.push(Awaiting {
                role: *role,
                app: app.clone(),
                space: key.clone(),
                until: now + LAUNCH_WAIT,
            });
            starting.push(*role);
        }
        self.remember(&key, desk);
        let mut parts = Vec::new();
        if !starting.is_empty() {
            parts.push(format!("starting the {}", roles_text(&starting)));
        }
        if !waiting.is_empty() {
            parts.push(format!("still waiting for the {}", roles_text(&waiting)));
        }
        if !floating.is_empty() {
            parts.push(format!("your {} floats (Ctrl+Alt+Win+F tiles it)", roles_text(&floating)));
        }
        if !plan.missing.is_empty() {
            parts.push(format!(
                "no {} to place; choose one with Configure Code workspace in Quick Access",
                roles_text(&plan.missing)
            ));
        }
        if parts.is_empty() {
            format!("{} workspace", template.name)
        } else {
            format!("{} workspace: {}", template.name, parts.join("; "))
        }
    }

    /// The tiled windows on a display with their apps, in tile order.
    fn space_apps(&self, key: &str, desk: &impl Desk) -> Vec<(WindowId, String)> {
        self.spaces
            .get(key)
            .map(|space| space.tiles.windows().iter().map(|&w| (w, desk.app_of(w).unwrap_or_default())).collect())
            .unwrap_or_default()
    }

    /// Brings a role's window tiled on another display to the template's display, so running the template never
    /// starts a second copy of an app that is already open. Another display that runs the same template keeps its
    /// windows.
    fn gather_roles(&mut self, template: &Template, key: &str, desk: &impl Desk) {
        let windows = self.space_apps(key, desk);
        let plan = template::plan(template, &self.roles, &windows);
        let mut others: Vec<String> =
            self.spaces.iter().filter(|(k, s)| *k != key && s.name != template.id).map(|(k, _)| k.clone()).collect();
        others.sort();
        for (_, app) in plan.launch {
            let found = others.iter().find_map(|from| {
                let space = &self.spaces[from];
                let window = space
                    .tiles
                    .windows()
                    .iter()
                    .copied()
                    .find(|&w| desk.app_of(w).is_some_and(|a| template::same_app(&app, &a)))?;
                Some((from.clone(), window))
            });
            if let Some((from, window)) = found {
                self.move_tile(window, &from, key);
            }
        }
    }

    fn move_tile(&mut self, window: WindowId, from: &str, to: &str) {
        let preferred = self.spaces.get(from).and_then(|s| s.tiles.preferred(window));
        if let Some(space) = self.spaces.get_mut(from)
            && space.tiles.remove(window)
        {
            space.dirty = true;
        }
        if let Some(space) = self.spaces.get_mut(to) {
            space.tiles.layout = self.layout;
            space.tiles.add(window);
            if let Some(r) = preferred {
                space.tiles.prefer(window, r);
            }
            space.dirty = true;
        }
        self.journal.unsettle(window);
    }

    /// A window of an app a template started: it takes its role on the template's display, even when the app
    /// opened it on another one.
    fn claim_awaited(&mut self, window: WindowId, desk: &impl Desk) -> bool {
        if self.awaiting.is_empty() || self.claimed.contains(&window) {
            return false;
        }
        let Some(app) = desk.app_of(window) else { return false };
        let now = desk.now();
        let Some(index) = self.awaiting.iter().position(|a| a.until > now && template::same_app(&a.app, &app)) else {
            return false;
        };
        let Some(from) = self.space_of(window).map(str::to_owned) else { return false };
        let awaited = self.awaiting.remove(index);
        self.claimed.insert(window);
        let target_shown = desk.displays().iter().any(|d| d.key == awaited.space);
        if from != awaited.space && target_shown && self.spaces.contains_key(&awaited.space) {
            self.move_tile(window, &from, &awaited.space);
        }
        true
    }

    /// When the next started app's wait runs out.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.awaiting.iter().map(|a| a.until).min()
    }

    /// Stops waiting for started apps whose time ran out, and says which roles stayed empty. The rest of the
    /// workspace keeps its place; nothing is started again.
    pub fn overdue(&mut self, desk: &impl Desk) -> Option<String> {
        let now = desk.now();
        let mut late = Vec::new();
        self.awaiting.retain(|a| {
            let keep = a.until > now;
            if !keep && !late.contains(&a.role) {
                late.push(a.role);
            }
            keep
        });
        if late.is_empty() || !self.active {
            return None;
        }
        Some(format!(
            "Code workspace: the {} did not open a window Helios can tile, so {} left out. The rest is in place.",
            roles_text(&late),
            if late.len() == 1 { "its tile is" } else { "their tiles are" }
        ))
    }

    /// Lays out every display that changed. Nothing moves while paused; the displays stay marked and catch up.
    pub fn arrange(&mut self, desk: &mut impl Desk) {
        if !self.active || self.paused {
            return;
        }
        let displays = desk.displays();
        let keys: Vec<String> = self.spaces.iter().filter(|(_, s)| s.dirty).map(|(k, _)| k.clone()).collect();
        let mut arranged = false;
        for key in keys {
            let Some(display) = displays.iter().find(|d| d.key == key) else {
                continue;
            };
            let (inner, outer) = policy::gap_pixels(&self.gaps, display.scale);
            let space = self.spaces.get_mut(&key).expect("space");
            space.dirty = false;
            space.display = Some(display.clone());
            arranged = true;
            for placement in space.tiles.arrange(display.work_area, inner, outer) {
                let window = placement.window;
                // Already sent there and not checked yet: sending again would spend its retry before the first check.
                if self.dragging == Some(window)
                    || !self.journal.should_move(window, placement.rect)
                    || self.journal.outstanding(window) == Some(placement.rect)
                {
                    continue;
                }
                let Some(current) = desk.frame(window) else {
                    continue;
                };
                // Placing a window un-maximizes it: keep where it un-maximizes to, once, before the first move.
                if !self.journal.started(window) {
                    match desk.maximized_normal(window) {
                        Some(normal) => self.maximized.insert(window, normal),
                        None => self.maximized.remove(&window),
                    };
                }
                self.journal.sending(window, current, placement.rect);
                desk.place(window, placement.rect);
                if !self.pending.contains(&window) {
                    self.pending.push(window);
                }
            }
        }
        if arranged && let Some(window) = self.dragging {
            self.drag_moved(window, desk);
        }
    }

    /// Checks windows sent somewhere since the last call: re-sends a move once to a window that missed it, and floats
    /// one that refused twice (and reflows its display). Returns a notice for a window that now floats.
    pub fn verify(&mut self, desk: &mut impl Desk) -> Option<String> {
        // Paused (a fullscreen game): keep the moves waiting, unsent, until it leaves.
        if self.paused {
            return None;
        }
        let mut notice = None;
        for window in std::mem::take(&mut self.pending) {
            if self.dragging == Some(window) {
                continue;
            }
            let Some(frame) = desk.frame(window) else {
                continue;
            };
            match self.journal.verify(window, frame) {
                Check::Placed => {}
                Check::Retry => {
                    if let Some(target) = self.spaces.values().find_map(|s| s.tiles.tile(window)) {
                        self.journal.sending(window, frame, target);
                        desk.place(window, target);
                        self.pending.push(window);
                    }
                }
                Check::Refused => {
                    self.remove(window);
                    self.floating.insert(window);
                    notice = Some("An app refused to move, so it floats.".into());
                }
            }
        }
        if notice.is_some() {
            self.arrange(desk);
        }
        notice
    }
}

/// `editor`, `editor and browser`, `editor, browser and AI app`.
fn roles_text(roles: &[Role]) -> String {
    let labels: Vec<&str> = roles.iter().map(|r| r.label()).collect();
    match labels.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

pub fn template_by_id(id: &str) -> Option<Template> {
    [template::CODE].into_iter().find(|t| t.id.eq_ignore_ascii_case(id))
}

/// AI apps the Code workspace looks for when none is chosen, by their Start menu name.
pub const KNOWN_AI_APPS: &[&str] = &["Claude", "ChatGPT", "Microsoft Copilot", "Copilot", "Perplexity"];

/// One Start menu app, as `win32::AppEntry` lists it.
pub struct StartApp<'a> {
    pub name: &'a str,
    /// AppUserModelID or parsing name.
    pub id: &'a str,
    /// The executable a shortcut points at.
    pub target: Option<&'a str>,
}

/// How a role names its app: the executable when there is one (that is what a window's process reports), else
/// the AppUserModelID (a packaged app's windows report that).
pub fn role_app(app: &StartApp) -> String {
    app.target.filter(|t| t.to_lowercase().ends_with(".exe")).unwrap_or(app.id).to_owned()
}

/// The app for each Code role. A choice in `shell-state.json` wins; then the hub's coding app (editor), the browser
/// Windows opens `https` links with, and the first known editor or AI app installed. A role nothing fills stays
/// `None`, and the workspace says so instead of guessing.
pub fn resolve_roles(
    chosen: [&str; 3],
    coding_app: Option<&str>,
    default_browser: Option<&str>,
    apps: &[StartApp],
) -> Vec<(Role, Option<String>)> {
    let pick = |value: &str| Some(value.trim().to_owned()).filter(|v| !v.is_empty());
    let from_start = |id: &str| apps.iter().find(|a| a.id.eq_ignore_ascii_case(id)).map(role_app);
    let editor = pick(chosen[0])
        .or_else(|| {
            let target = coding_app?.trim();
            let id = target.strip_prefix(r"shell:AppsFolder\").unwrap_or(target);
            from_start(id).or_else(|| pick(id))
        })
        .or_else(|| {
            template::KNOWN_EDITORS.iter().find_map(|editor| {
                apps.iter()
                    .find(|a| a.target.is_some_and(|t| t.to_lowercase().ends_with(&format!(r"\{editor}"))))
                    .map(role_app)
            })
        });
    let browser = pick(chosen[1]).or_else(|| default_browser.and_then(pick));
    let ai = pick(chosen[2]).or_else(|| {
        KNOWN_AI_APPS.iter().find_map(|name| apps.iter().find(|a| a.name.eq_ignore_ascii_case(name)).map(role_app))
    });
    vec![(Role::Editor, editor), (Role::Browser, browser), (Role::Ai, ai)]
}

/// The Start menu app a role's value names: by AppUserModelID or parsing name (with or without
/// `shell:AppsFolder\`), else by the executable its shortcut points at, also after an update into a new version
/// folder.
pub fn find_app(value: &str, apps: &[StartApp]) -> Option<usize> {
    let value = value.trim();
    let id = value.strip_prefix(r"shell:AppsFolder\").unwrap_or(value);
    if id.is_empty() {
        return None;
    }
    apps.iter()
        .position(|a| a.id.eq_ignore_ascii_case(id))
        .or_else(|| apps.iter().position(|a| template::same_app(value, &role_app(a))))
}

/// What a role's saved value is now. A choice that is gone is reported, never swapped for another app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Nothing chosen: the default fills the role.
    Default,
    /// An installed app, by its Start menu name (or the executable's name for a program the Start menu lacks).
    App(String),
    /// Chosen, but no longer installed.
    Missing(String),
}

/// Looks up a saved value. `exists` tells whether a typed executable path is on disk (programs that have no Start
/// menu entry); `apps_known` is false until the Start menu has been read, when nothing counts as missing.
pub fn choice(value: &str, apps: &[StartApp], apps_known: bool, exists: impl Fn(&str) -> bool) -> Choice {
    let value = value.trim();
    if value.is_empty() {
        return Choice::Default;
    }
    if let Some(index) = find_app(value, apps) {
        return Choice::App(apps[index].name.to_owned());
    }
    let name = display_name(value);
    if !apps_known || (executable_path(value) && exists(value)) { Choice::App(name) } else { Choice::Missing(name) }
}

fn executable_path(value: &str) -> bool {
    value.contains(['\\', '/']) && !value.starts_with(r"shell:AppsFolder\") && value.to_lowercase().ends_with(".exe")
}

/// Resolves an explicit choice without substituting a default when the app is gone.
pub fn resolve_choice(
    value: &str,
    apps: &[StartApp],
    apps_known: bool,
    exists: impl Fn(&str) -> bool,
) -> Option<String> {
    let value = value.trim();
    if executable_path(value) {
        if exists(value) {
            return Some(value.to_owned());
        }
        let current = role_app(&apps[find_app(value, apps)?]);
        return (!executable_path(&current) || exists(&current)).then_some(current);
    }
    matches!(choice(value, apps, apps_known, exists), Choice::App(_)).then(|| value.to_owned())
}

/// A readable name for a value no Start menu entry matches: the executable's name, or the package's app name.
pub fn display_name(value: &str) -> String {
    let value = value.trim();
    let value = value.strip_prefix(r"shell:AppsFolder\").unwrap_or(value);
    // A packaged app's AppUserModelID: `Family_publisherhash!App`.
    if let Some((family, _)) = value.split_once('!') {
        return family.split('_').next().unwrap_or(family).to_owned();
    }
    let file = value.rsplit(['\\', '/']).next().unwrap_or(value);
    let stem = if file.to_lowercase().ends_with(".exe") { &file[..file.len() - 4] } else { file };
    stem.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A desktop in memory. Windows obey moves unless marked stubborn; `log` records each move.
    #[derive(Default)]
    struct FakeDesk {
        pointer: Option<(i32, i32, bool)>,
        /// Front to back.
        order: Vec<WindowId>,
        frames: HashMap<WindowId, Rect>,
        candidates: HashMap<WindowId, Candidate>,
        apps: HashMap<WindowId, String>,
        on: HashMap<WindowId, String>,
        displays: Vec<Display>,
        stubborn: HashSet<WindowId>,
        foreground: Option<WindowId>,
        moves: Vec<(WindowId, Rect)>,
        normal_moves: Vec<(WindowId, Rect, Rect)>,
        /// Maximized windows, with the frame each un-maximizes to. Any move un-maximizes, as on Windows.
        maximized: HashMap<WindowId, Rect>,
        remaximized: Vec<(WindowId, Rect)>,
        launched: Vec<String>,
        /// How long since the test began.
        elapsed: Duration,
    }

    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

    fn app_window() -> Candidate {
        Candidate { switcher_candidate: true, resizable: true, maximizable: true, ..Candidate::default() }
    }

    const MAIN: Rect = Rect::new(0, 0, 1920, 1080);

    impl FakeDesk {
        fn new() -> Self {
            Self { displays: vec![Display { key: "A".into(), work_area: MAIN, scale: 1.0 }], ..Self::default() }
        }

        fn open(&mut self, window: WindowId, app: &str) {
            self.order.insert(0, window);
            self.frames.insert(window, Rect::new(100 + window as i32, 100, 640, 480));
            self.candidates.insert(window, app_window());
            self.apps.insert(window, app.into());
            self.on.insert(window, "A".into());
            self.foreground = Some(window);
        }

        fn close(&mut self, window: WindowId) {
            self.order.retain(|&w| w != window);
            self.candidates.remove(&window);
            self.frames.remove(&window);
        }

        fn frame_of(&self, window: WindowId) -> Rect {
            self.frames[&window]
        }
    }

    impl Desk for FakeDesk {
        fn drag_pointer(&self) -> Option<(i32, i32, bool)> {
            self.pointer
        }
        fn windows(&self) -> Vec<WindowId> {
            self.order.clone()
        }
        fn candidate(&self, window: WindowId) -> Option<Candidate> {
            self.candidates.get(&window).cloned()
        }
        fn frame(&self, window: WindowId) -> Option<Rect> {
            self.frames.get(&window).copied()
        }
        fn display_of(&self, window: WindowId) -> Option<String> {
            self.on.get(&window).cloned()
        }
        fn displays(&self) -> Vec<Display> {
            self.displays.clone()
        }
        fn app_of(&self, window: WindowId) -> Option<String> {
            self.apps.get(&window).cloned()
        }
        fn foreground(&self) -> Option<WindowId> {
            self.foreground
        }
        fn place(&mut self, window: WindowId, rect: Rect) {
            self.moves.push((window, rect));
            if !self.stubborn.contains(&window) {
                self.maximized.remove(&window);
                self.frames.insert(window, rect);
            }
        }
        fn maximized_normal(&self, window: WindowId) -> Option<Rect> {
            self.maximized.get(&window).copied()
        }
        fn restore_maximized(&mut self, window: WindowId, normal: Rect) {
            self.remaximized.push((window, normal));
            self.maximized.insert(window, normal);
            self.frames.insert(window, MAIN);
        }
        fn place_normal(&mut self, window: WindowId, from: Rect, to: Rect) {
            self.normal_moves.push((window, from, to));
        }
        fn normal_frame(&self, window: WindowId) -> Option<Rect> {
            // A minimized fake window keeps its last frame as its restore position.
            self.frames.get(&window).copied()
        }
        fn activate(&mut self, window: WindowId) {
            self.foreground = Some(window);
        }
        fn launch(&mut self, app: &str) {
            self.launched.push(app.into());
        }
        fn now(&self) -> Instant {
            *START + self.elapsed
        }
    }

    fn tiler() -> Tiler {
        Tiler::new(SavedLayouts::default(), "none")
    }

    #[test]
    fn a_minimized_tile_gets_its_restore_position_back_when_tiling_stops() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let before = desk.frame_of(1);
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        let tile = desk.frame_of(1);
        desk.candidates.get_mut(&1).expect("window").minimized = true;
        tiler.handle(Event::Minimized(1), &mut desk);
        tiler.disable(&mut desk);
        assert_eq!(desk.normal_moves, vec![(1, tile, before)]);
    }

    #[test]
    fn a_tile_minimized_before_its_move_is_verified_is_put_back_from_where_it_landed() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let before = desk.frame_of(2);
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        let first = desk.frame_of(2);
        // A third window reflows the stack: 2 is sent a new tile, lands there, and is minimized before the check.
        desk.open(3, "c.exe");
        tiler.handle(Event::Shown(3), &mut desk);
        let second = desk.frame_of(2);
        assert_ne!(first, second);
        desk.candidates.get_mut(&2).expect("window").minimized = true;
        tiler.handle(Event::Minimized(2), &mut desk);
        tiler.disable(&mut desk);
        assert!(desk.normal_moves.contains(&(2, second, before)), "{:?}", desk.normal_moves);
    }

    /// A maximized browser, as Windows has it: it fills the display and un-maximizes to a smaller frame.
    fn maximize(desk: &mut FakeDesk, window: WindowId) -> Rect {
        let normal = Rect::new(240, 160, 1200, 800);
        desk.frames.insert(window, MAIN);
        desk.maximized.insert(window, normal);
        normal
    }

    #[test]
    fn a_maximized_window_is_maximized_again_with_its_normal_frame_when_tiling_stops() {
        let mut desk = FakeDesk::new();
        desk.open(1, "browser.exe");
        desk.open(2, "editor.exe");
        let normal = maximize(&mut desk, 1);
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        assert!(desk.maximized_normal(1).is_none(), "tiling un-maximized it");
        tiler.disable(&mut desk);
        assert_eq!(desk.remaximized, vec![(1, normal)]);
        assert_eq!(desk.maximized_normal(1), Some(normal));
        assert_eq!(desk.frame_of(1), MAIN);
        // The other window was never maximized: it goes back by frame, as before.
        assert_eq!(desk.frame_of(2), Rect::new(102, 100, 640, 480));
    }

    #[test]
    fn moved_windows_restore_their_original_placements_after_adoption() {
        let mut desk = FakeDesk::new();
        desk.open(1, "browser.exe");
        desk.open(2, "editor.exe");
        desk.open(3, "terminal.exe");
        let normal = maximize(&mut desk, 1);
        let original = desk.frame_of(2);
        let mut source = tiler();
        source.enable(&mut desk);
        // Transfer before verification, as the user can move windows immediately after they land.
        let mut destination = tiler();
        for w in [1, 2] {
            assert_ne!(desk.frame_of(w), if w == 1 { MAIN } else { original });
            source.transfer_window(w, Some(desk.frame_of(w)), &mut destination);
            assert!(!source.tiled(w));
            assert_eq!(source.recovery_target(w, desk.frame_of(w)), None);
        }
        desk.order.retain(|&w| w != 3);
        destination.resume_workspace(&mut desk, "none");
        assert!(destination.tiled(1) && destination.tiled(2));
        desk.activate(1);
        destination.command(Command::Fullscreen, &mut desk);
        destination.verify(&mut desk);
        assert_eq!(desk.frame_of(1), MAIN);
        assert!(desk.maximized_normal(1).is_none(), "the full-size tile is not maximized");
        destination.disable(&mut desk);
        assert_eq!(desk.remaximized, vec![(1, normal)]);
        assert_eq!(desk.frame_of(2), original);
    }

    #[test]
    fn a_restored_tile_keeps_its_natural_size_until_destroyed() {
        let mut desk = FakeDesk::new();
        desk.open(1, "editor.exe");
        let original = desk.frame_of(1);
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        assert_ne!(desk.frame_of(1).width, original.width);
        desk.candidates.get_mut(&1).unwrap().minimized = true;
        tiler.handle(Event::Minimized(1), &mut desk);
        desk.candidates.get_mut(&1).unwrap().minimized = false;
        tiler.handle(Event::Shown(1), &mut desk);
        tiler.command(Command::Mosaic, &mut desk);
        assert_eq!(desk.frame_of(1).width, original.width);
        tiler.handle(Event::Minimized(1), &mut desk);
        tiler.handle(Event::Gone(1), &mut desk);
        desk.close(1);
        desk.open(1, "another.exe");
        let new_frame = Rect::new(100, 100, 800, 600);
        desk.frames.insert(1, new_frame);
        tiler.handle(Event::Shown(1), &mut desk);
        assert_eq!(desk.frame_of(1).width, new_frame.width);
    }

    #[test]
    fn a_maximized_window_the_user_changed_since_is_left_alone() {
        let mut desk = FakeDesk::new();
        desk.open(1, "browser.exe");
        desk.open(2, "editor.exe");
        maximize(&mut desk, 1);
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        // The user maximizes it again themselves, then tiling stops: that is theirs.
        desk.frames.insert(1, MAIN);
        desk.maximized.insert(1, Rect::new(10, 10, 500, 500));
        tiler.disable(&mut desk);
        assert!(desk.remaximized.is_empty());
        assert_eq!(desk.maximized_normal(1), Some(Rect::new(10, 10, 500, 500)));
    }

    #[test]
    fn a_maximized_tile_minimized_afterwards_restores_to_maximized() {
        let mut desk = FakeDesk::new();
        desk.open(1, "browser.exe");
        desk.open(2, "editor.exe");
        let normal = maximize(&mut desk, 1);
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        desk.candidates.get_mut(&1).expect("window").minimized = true;
        tiler.handle(Event::Minimized(1), &mut desk);
        tiler.disable(&mut desk);
        assert_eq!(desk.remaximized, vec![(1, normal)]);
        assert!(desk.normal_moves.is_empty());
    }

    #[test]
    fn a_window_that_was_never_maximized_is_unaffected_by_the_maximized_bookkeeping() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        let before = desk.frame_of(1);
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        tiler.disable(&mut desk);
        assert!(desk.remaximized.is_empty());
        assert_eq!(desk.frame_of(1), before);
    }

    #[test]
    fn retired_tree_releases_each_tile_when_it_is_back_on_screen() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let original = (desk.frame_of(1), desk.frame_of(2));
        let mut work = tiler();
        work.enable(&mut desk);
        work.verify(&mut desk);
        let tile = desk.frame_of(2);
        desk.frames.insert(2, Rect::new(-2000, 0, tile.width, tile.height));
        assert!(work.release_available(&mut desk, |w| w == 2));
        assert_eq!(desk.frame_of(1), original.0);
        desk.frames.insert(2, tile);
        assert!(!work.release_available(&mut desk, |_| false));
        assert_eq!(desk.frame_of(2), original.1);
    }

    #[test]
    fn a_float_survives_switching_but_not_handle_reuse() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        let mut work = tiler();
        work.enable(&mut desk);
        work.command(Command::ToggleFloat, &mut desk);
        let mut cached = work.switch_to(tiler());
        desk.open(2, "b.exe");
        cached.resume_workspace(&mut desk, "none");
        assert!(!cached.tiled(1));
        desk.close(1);
        cached.destroyed(1);
        desk.open(1, "another.exe");
        cached.resume_workspace(&mut desk, "none");
        assert!(cached.tiled(1));
    }

    #[test]
    fn resume_rechecks_fullscreen_before_changing_gaps() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        let mut work = tiler();
        work.enable(&mut desk);
        desk.open(9, "game.exe");
        desk.candidates.insert(9, Candidate { fullscreen: true, ..app_window() });
        desk.foreground = Some(9);
        let before = desk.moves.len();
        work.resume_workspace(&mut desk, "large");
        assert!(work.status(&desk).paused);
        assert_eq!(desk.moves.len(), before);
        desk.foreground = Some(1);
        work.resume_workspace(&mut desk, "large");
        assert!(!work.status(&desk).paused);
        assert!(desk.moves.len() > before);
    }

    #[test]
    fn resume_retains_the_maximized_restore_for_a_minimized_window() {
        let mut desk = FakeDesk::new();
        desk.open(1, "browser.exe");
        desk.open(2, "editor.exe");
        let normal = maximize(&mut desk, 1);
        let mut work = tiler();
        work.enable(&mut desk);
        work.verify(&mut desk);
        desk.candidates.get_mut(&1).unwrap().minimized = true;
        work.resume_workspace(&mut desk, "none");
        assert!(!work.tiled(1));
        work.disable(&mut desk);
        assert_eq!(desk.remaximized, vec![(1, normal)]);
    }

    #[test]
    fn resume_preserves_the_workspace_layout_and_adopts_new_windows() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let mut work = tiler();
        work.enable(&mut desk);
        work.verify(&mut desk);
        let before = (desk.frame_of(1), desk.frame_of(2));
        work.resume_workspace(&mut desk, "none");
        assert_eq!((desk.frame_of(1), desk.frame_of(2)), before);
        desk.open(3, "c.exe");
        work.resume_workspace(&mut desk, "none");
        assert!(work.tiled(3));
    }

    #[test]
    fn empty_secondary_display_still_restores_its_saved_mosaic_mode() {
        let mut desk = FakeDesk::new();
        desk.displays.push(Display { key: "B".into(), work_area: Rect::new(1920, 0, 1280, 1024), scale: 1.0 });
        let mut saved = SavedLayouts::default();
        saved.save(DEFAULT_WORKSPACE, "B", &Workspace::new(Layout::Mosaic), |_| None);
        let mut tiler = Tiler::new(saved, "none");

        tiler.enable(&mut desk);

        assert!(tiler.spaces.is_empty());
        assert_eq!(tiler.layout, Layout::Mosaic);
    }

    #[test]
    fn saves_each_desktop_workspace_without_changing_the_legacy_work_key() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        let mut work = tiler();
        work.enable(&mut desk);
        let display = desk.displays[0].key.clone();
        work.remember(&display, &desk);

        let mut research = tiler();
        research.set_desktop_workspace(Some("research"));
        let _cached_work = work.switch_to(research);
        work.enable(&mut desk);
        work.remember(&display, &desk);

        let saved = SavedLayouts::from_json(&work.take_saved().unwrap());
        assert_eq!(saved.layouts.len(), 2);
        assert!(saved.find(DEFAULT_WORKSPACE, &display).is_some());
        assert!(saved.find("desktop-workspace:research", &display).is_some());
    }

    #[test]
    fn enabling_tiles_open_windows_and_disabling_puts_them_back() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let before = (desk.frame_of(1), desk.frame_of(2));
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        // 2 was in front, so it is focused and was added last: 1 is the main window.
        assert_eq!(desk.frame_of(1), Rect::new(0, 0, 1056, 1080));
        assert_eq!(desk.frame_of(2), Rect::new(1056, 0, 864, 1080));
        tiler.disable(&mut desk);
        assert_eq!((desk.frame_of(1), desk.frame_of(2)), before);
    }

    #[test]
    fn opening_and_closing_windows_reflows() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        assert_eq!(desk.frame_of(1), MAIN);
        desk.open(2, "b.exe");
        tiler.handle(Event::Shown(2), &mut desk);
        assert_eq!(desk.frame_of(1).width, 1056);
        desk.close(2);
        tiler.handle(Event::Gone(2), &mut desk);
        assert_eq!(desk.frame_of(1), MAIN);
    }

    #[test]
    fn dialogs_games_and_privileged_windows_never_tile() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        for (window, change) in [
            (2, Candidate { owned: true, ..app_window() }),
            (3, Candidate { privileged: true, ..app_window() }),
            (4, Candidate { topmost: true, ..app_window() }),
            (5, Candidate { resizable: false, ..app_window() }),
        ] {
            desk.open(window, "x.exe");
            desk.candidates.insert(window, change);
        }
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        assert!(tiler.tiled(1));
        assert!((2..=5).all(|w| !tiler.tiled(w)));
        assert!(desk.moves.iter().all(|(w, _)| *w == 1));
    }

    #[test]
    fn a_window_that_refuses_floats_without_endless_retries() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "stubborn.exe");
        desk.stubborn.insert(2);
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        assert_eq!(tiler.verify(&mut desk), None, "one retry first");
        assert!(tiler.verify(&mut desk).is_some(), "then it floats");
        assert!(!tiler.tiled(2));
        assert_eq!(desk.frame_of(1), MAIN, "the rest reflow");
        let attempts = desk.moves.iter().filter(|(w, _)| *w == 2).count();
        tiler.command(Command::Retile, &mut desk);
        tiler.handle(Event::Shown(2), &mut desk);
        for _ in 0..5 {
            tiler.verify(&mut desk);
        }
        assert_eq!(desk.moves.iter().filter(|(w, _)| *w == 2).count(), attempts, "never sent again");
        assert!(!tiler.has_pending());
    }

    #[test]
    fn a_focus_shortcut_flashes_the_frame_on_the_neighbor_tile() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        tiler.take_cues();
        desk.foreground = Some(1);
        tiler.command(Command::Focus(Direction::Right), &mut desk);
        assert_eq!(desk.foreground, Some(2));
        assert_eq!(tiler.take_cues(), vec![Cue::Focus { rect: desk.frame_of(2), scale: 1.0 }]);
        // A swap: the frame follows the focused window to its new tile, and the windows moved once each.
        let moves = desk.moves.len();
        tiler.command(Command::Move(Direction::Left), &mut desk);
        let cues = tiler.take_cues();
        assert_eq!(cues, vec![Cue::Focus { rect: desk.frame_of(2), scale: 1.0 }]);
        assert_eq!(desk.moves.len(), moves + 2, "each window is placed once; only the overlay animates");
    }

    #[test]
    fn secondary_saved_mosaic_applies_to_unsaved_primary_and_move_targets() {
        let mut desk = FakeDesk::new();
        desk.displays.push(Display { key: "B".into(), work_area: Rect::new(1920, 0, 1280, 1024), scale: 1.0 });
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        desk.on.insert(2, "B".into());
        let mut saved = SavedLayouts::default();
        saved.save(DEFAULT_WORKSPACE, "B", &Workspace::new(Layout::Mosaic), |w| desk.app_of(w));
        let mut tiler = Tiler::new(saved, "none");
        tiler.enable(&mut desk);
        assert_eq!(tiler.spaces["A"].tiles.layout, Layout::Mosaic);
        tiler.spaces.insert("C".into(), Space::new(Layout::Master));
        tiler.move_tile(1, "A", "C");
        assert_eq!(tiler.spaces["C"].tiles.layout, Layout::Mosaic);
    }

    #[test]
    fn saved_mosaic_survives_adoption_and_toggles_back_to_master() {
        let mut desk = FakeDesk::new();
        desk.open(1, "editor.exe");
        let mut saved = SavedLayouts::default();
        saved.save(DEFAULT_WORKSPACE, "A", &Workspace::new(Layout::Mosaic), |w| desk.app_of(w));
        let mut tiler = Tiler::new(saved, "none");
        tiler.enable(&mut desk);
        desk.open(2, "terminal.exe");
        tiler.handle(Event::Shown(2), &mut desk);
        assert_eq!(desk.frame_of(2).width, 640);
        assert_eq!(tiler.command(Command::Mosaic, &mut desk).as_deref(), Some("Master layout"));
        assert_eq!(tiler.spaces["A"].tiles.layout, Layout::Master);
    }

    #[test]
    fn overview_swaps_and_mosaic_survives_an_empty_workspace() {
        let mut desk = FakeDesk::new();
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.command(Command::Mosaic, &mut desk);
        for id in 1..=2 {
            desk.open(id, "a.exe");
            tiler.handle(Event::Shown(id), &mut desk);
            tiler.verify(&mut desk);
        }
        let (a, b) = (desk.frame_of(1), desk.frame_of(2));
        assert_eq!((a.width, b.height), (640, 480));
        assert!(!tiler.overview_swap(1, 99, &mut desk));
        assert!(tiler.overview_swap(1, 2, &mut desk));
        assert_eq!((desk.frame_of(1), desk.frame_of(2)), (b, a));
    }

    #[test]
    fn mosaic_outlines_predict_the_entire_swap() {
        let mut desk = FakeDesk::new();
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.command(Command::Mosaic, &mut desk);
        for id in 1..=2 {
            desk.open(id, "a.exe");
            desk.frames.insert(id, Rect::new(0, 0, 300 * id as i32, 400));
            tiler.handle(Event::Shown(id), &mut desk);
            tiler.verify(&mut desk);
        }
        let old = desk.frame_of(2);
        desk.pointer = Some((old.x + 10, old.y + 10, true));
        tiler.handle(Event::MoveSizeStart(1), &mut desk);
        let zones = tiler.drop_zones(&desk);
        tiler.handle(Event::MoveSizeEnd(1), &mut desk);
        assert_ne!(desk.frame_of(2), old);
        assert_eq!(zones, vec![(desk.frame_of(2), 1.), (desk.frame_of(1), 1.)]);
    }

    #[test]
    fn shift_and_edge_preview_match_drop_even_with_frame_on_original_tile() {
        for pointer in [(1919, 500, false), (1400, 500, true)] {
            let mut desk = FakeDesk::new();
            desk.open(1, "a.exe");
            desk.open(2, "b.exe");
            let mut tiler = tiler();
            tiler.enable(&mut desk);
            tiler.verify(&mut desk);
            tiler.take_cues();
            let right = desk.frame_of(2);
            desk.pointer = Some(pointer);
            tiler.handle(Event::MoveSizeStart(1), &mut desk);
            tiler.handle(Event::Moving(1), &mut desk);
            assert_eq!(tiler.drop_zones(&desk).len(), 2);
            assert_eq!(tiler.take_cues(), vec![Cue::Target { rect: right, scale: 1., swap: true }]);
            tiler.handle(Event::MoveSizeEnd(1), &mut desk);
            assert_eq!(desk.frame_of(1), right);
            assert!(tiler.drop_zones(&desk).is_empty());
        }
    }

    #[test]
    fn a_drag_shows_where_the_window_will_land_and_hands_over_to_the_focus_frame() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        tiler.take_cues();
        let (left, right) = (desk.frame_of(1), desk.frame_of(2));
        let moves = desk.moves.len();
        tiler.handle(Event::MoveSizeStart(1), &mut desk);
        assert_eq!(tiler.dragging(), Some(1));
        // Still over its own tile: the quiet snap-back marker.
        desk.frames.insert(1, Rect::new(left.x + 20, left.y + 20, left.width, left.height));
        tiler.handle(Event::Moving(1), &mut desk);
        assert_eq!(tiler.take_cues(), vec![Cue::Target { rect: left, scale: 1.0, swap: false }]);
        // Over the other tile: the swap target. Repeated moves over it add nothing.
        desk.frames.insert(1, Rect::new(1200, 200, 640, 480));
        tiler.handle(Event::Moving(1), &mut desk);
        tiler.handle(Event::Moving(1), &mut desk);
        assert_eq!(tiler.take_cues(), vec![Cue::Target { rect: right, scale: 1.0, swap: true }]);
        assert_eq!(desk.moves.len(), moves, "nothing is placed while dragging");
        // Dropped: they swap, and the frame lands on the dragged window's new tile.
        tiler.handle(Event::MoveSizeEnd(1), &mut desk);
        assert_eq!((desk.frame_of(1), desk.frame_of(2)), (right, left));
        assert_eq!(tiler.take_cues(), vec![Cue::EndDrag, Cue::Drop { rect: right, scale: 1.0 }]);
        assert_eq!(tiler.dragging(), None);
    }

    #[test]
    fn fullscreen_drag_preview_matches_the_placement_after_a_swap() {
        for fullscreen in [1, 2] {
            let mut desk = FakeDesk::new();
            desk.open(1, "a.exe");
            desk.open(2, "b.exe");
            let mut tiler = tiler();
            tiler.enable(&mut desk);
            tiler.verify(&mut desk);
            let right_slot = desk.frame_of(2);
            desk.foreground = Some(fullscreen);
            tiler.command(Command::Fullscreen, &mut desk);
            tiler.verify(&mut desk);
            tiler.take_cues();

            tiler.handle(Event::MoveSizeStart(1), &mut desk);
            desk.frames.insert(1, right_slot);
            tiler.handle(Event::Moving(1), &mut desk);
            let expected = if fullscreen == 1 { MAIN } else { right_slot };
            if fullscreen == 2 {
                desk.pointer = Some((right_slot.x + 10, right_slot.y + 10, true));
                assert!(tiler.drop_zones(&desk).contains(&(right_slot, 1.0)));
            }
            assert_eq!(tiler.take_cues(), vec![Cue::Target { rect: expected, scale: 1.0, swap: true }]);
            tiler.handle(Event::MoveSizeEnd(1), &mut desk);
            assert_eq!(desk.frame_of(1), expected);
        }
    }

    #[test]
    fn removing_another_tile_refreshes_the_preview_without_a_move_event() {
        for toggle_float in [false, true] {
            let mut desk = FakeDesk::new();
            desk.open(1, "a.exe");
            desk.open(2, "b.exe");
            let mut tiler = tiler();
            tiler.enable(&mut desk);
            tiler.verify(&mut desk);
            tiler.handle(Event::MoveSizeStart(1), &mut desk);
            let dragged_frame = Rect::new(1200, 200, 640, 480);
            desk.frames.insert(1, dragged_frame);
            tiler.handle(Event::Moving(1), &mut desk);
            assert!(matches!(tiler.take_cues().as_slice(), [Cue::Target { swap: true, .. }]));

            if toggle_float {
                desk.foreground = Some(2);
                tiler.command(Command::ToggleFloat, &mut desk);
            } else {
                tiler.handle(Event::Gone(2), &mut desk);
            }
            assert_eq!(tiler.dragging(), Some(1));
            assert_eq!(desk.frame_of(1), dragged_frame);
            assert_eq!(tiler.take_cues(), vec![Cue::Target { rect: MAIN, scale: 1.0, swap: false }]);
            tiler.handle(Event::Moving(1), &mut desk);
            assert!(tiler.take_cues().is_empty());

            desk.foreground = Some(1);
            tiler.command(Command::ToggleFloat, &mut desk);
            assert_eq!(tiler.dragging(), None);
            assert_eq!(tiler.take_cues(), vec![Cue::EndDrag]);
        }
    }

    #[test]
    fn a_full_screen_game_clears_the_overlay_and_gets_no_cues() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.handle(Event::MoveSizeStart(1), &mut desk);
        tiler.take_cues();
        desk.open(9, "game.exe");
        desk.candidates.insert(9, Candidate { fullscreen: true, ..app_window() });
        tiler.handle(Event::Foreground(9), &mut desk);
        assert_eq!(tiler.take_cues(), vec![Cue::Clear]);
        assert_eq!(tiler.dragging(), None);
        desk.foreground = Some(1);
        tiler.command(Command::Retile, &mut desk);
        tiler.handle(Event::Moving(1), &mut desk);
        assert!(tiler.take_cues().is_empty(), "nothing is drawn over a full-screen game");
    }

    #[test]
    fn dragging_onto_another_tile_swaps_and_elsewhere_snaps_back() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        let (left, right) = (desk.frame_of(1), desk.frame_of(2));
        // Drag 1 over 2's tile.
        desk.frames.insert(1, Rect::new(1200, 200, 640, 480));
        tiler.handle(Event::MoveSizeEnd(1), &mut desk);
        assert_eq!((desk.frame_of(1), desk.frame_of(2)), (right, left));
        // Drag 1 over its own tile: back where it was.
        desk.frames.insert(1, Rect::new(1100, 10, 300, 300));
        tiler.handle(Event::MoveSizeEnd(1), &mut desk);
        assert_eq!(desk.frame_of(1), right);
    }

    #[test]
    fn a_user_move_of_a_floating_window_is_kept_when_tiling_stops() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        desk.foreground = Some(2);
        let original = Rect::new(102, 100, 640, 480);
        tiler.command(Command::ToggleFloat, &mut desk);
        assert_eq!(desk.frame_of(2), original, "floating hands it back");
        assert_eq!(desk.frame_of(1), MAIN);
        let moved = Rect::new(500, 500, 700, 400);
        desk.frames.insert(2, moved);
        tiler.handle(Event::MoveSizeEnd(2), &mut desk);
        tiler.disable(&mut desk);
        assert_eq!(desk.frame_of(2), moved);
    }

    #[test]
    fn a_window_the_user_moved_some_other_way_is_not_restored() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        tiler.verify(&mut desk);
        let snapped = Rect::new(0, 0, 960, 1080);
        desk.frames.insert(1, snapped);
        tiler.disable(&mut desk);
        assert_eq!(desk.frame_of(1), snapped);
    }

    #[test]
    fn nothing_moves_behind_a_fullscreen_game_and_it_catches_up_after() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        desk.open(9, "game.exe");
        desk.candidates.insert(9, Candidate { fullscreen: true, ..app_window() });
        tiler.handle(Event::Foreground(9), &mut desk);
        assert!(tiler.status(&desk).paused);
        desk.open(2, "b.exe");
        desk.foreground = Some(9);
        let moves = desk.moves.len();
        tiler.handle(Event::Shown(2), &mut desk);
        assert_eq!(desk.moves.len(), moves, "paused");
        desk.foreground = Some(2);
        tiler.handle(Event::Foreground(2), &mut desk);
        assert!(!tiler.status(&desk).paused);
        assert_eq!(desk.frame_of(1).width, 1056);
    }

    #[test]
    fn a_display_that_disappears_hands_its_windows_to_the_primary() {
        let mut desk = FakeDesk::new();
        desk.displays.push(Display { key: "B".into(), work_area: Rect::new(1920, 0, 1280, 1024), scale: 1.0 });
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        desk.on.insert(2, "B".into());
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        assert_eq!(desk.frame_of(2), Rect::new(1920, 0, 1280, 1024));
        desk.displays.truncate(1);
        desk.on.insert(2, "A".into());
        tiler.handle(Event::DisplaysChanged, &mut desk);
        assert_eq!(tiler.status(&desk).windows, 2);
        assert!(desk.frame_of(2).x < 1920);
    }

    #[test]
    fn code_puts_editor_left_browser_top_right_and_ai_bottom_right() {
        let mut desk = FakeDesk::new();
        desk.open(1, "claude.exe");
        desk.open(2, "firefox.exe");
        let mut tiler = tiler();
        tiler.roles = vec![
            (Role::Editor, Some("code.exe".into())),
            (Role::Browser, Some("firefox.exe".into())),
            (Role::Ai, Some("claude.exe".into())),
        ];
        tiler.enable(&mut desk);
        let notice = tiler.command(Command::Workspace("code".into()), &mut desk).unwrap();
        assert_eq!(notice, "Code workspace: starting the editor");
        assert_eq!(desk.launched, vec!["code.exe".to_string()]);
        desk.open(3, "code.exe");
        tiler.handle(Event::Shown(3), &mut desk);
        tiler.verify(&mut desk);
        assert_eq!(desk.frame_of(3), Rect::new(0, 0, 1056, 1080), "editor on the left");
        assert_eq!(desk.frame_of(2), Rect::new(1056, 0, 864, 540), "browser top right");
        assert_eq!(desk.frame_of(1), Rect::new(1056, 540, 864, 540), "AI bottom right");
        assert_eq!(tiler.status(&desk).workspace.as_deref(), Some("code"));
    }

    #[test]
    fn layouts_are_saved_by_app_and_come_back_with_new_windows() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        desk.foreground = Some(1);
        tiler.command(Command::Move(Direction::Right), &mut desk);
        let saved = tiler.take_saved().expect("saved after a move");
        assert!(tiler.take_saved().is_none());

        // Next session, new handles.
        let mut desk = FakeDesk::new();
        desk.open(7, "a.exe");
        desk.open(8, "b.exe");
        let mut tiler = Tiler::new(SavedLayouts::from_json(&saved), "none");
        tiler.enable(&mut desk);
        assert_eq!(desk.frame_of(8).x, 0, "b.exe is the main window again");
    }

    #[test]
    fn keyboard_focus_moves_between_tiles() {
        let mut desk = FakeDesk::new();
        desk.open(1, "a.exe");
        desk.open(2, "b.exe");
        let mut tiler = tiler();
        tiler.enable(&mut desk);
        desk.foreground = Some(2);
        tiler.command(Command::Focus(Direction::Left), &mut desk);
        assert_eq!(desk.foreground, Some(1));
        tiler.command(Command::Grow, &mut desk);
        assert!(desk.frame_of(1).width > 1056);
    }

    #[test]
    fn roles_come_from_choices_then_the_hub_then_what_is_installed() {
        let apps = [
            StartApp {
                name: "Visual Studio Code",
                id: "Microsoft.VisualStudioCode",
                target: Some(r"C:\VS Code\Code.exe"),
            },
            StartApp { name: "Claude", id: "Claude_pzs8sxrjxfjjc!Claude", target: None },
            StartApp { name: "Zed", id: "dev.zed.Zed", target: Some(r"C:\Zed\zed.exe") },
        ];
        let roles = resolve_roles(["", "", ""], None, Some(r"C:\Firefoxirefox.exe"), &apps);
        assert_eq!(roles[0].1.as_deref(), Some(r"C:\VS Code\Code.exe"), "first known editor, as its executable");
        assert_eq!(roles[1].1.as_deref(), Some(r"C:\Firefoxirefox.exe"), "the default browser");
        assert_eq!(roles[2].1.as_deref(), Some("Claude_pzs8sxrjxfjjc!Claude"), "a packaged AI app by its id");

        let roles = resolve_roles(["", "", ""], Some(r"shell:AppsFolder\dev.zed.Zed"), None, &apps);
        assert_eq!(roles[0].1.as_deref(), Some(r"C:\Zed\zed.exe"), "the hub's coding app");
        assert_eq!(roles[1].1, None, "no browser found is not guessed");

        let roles = resolve_roles([r"D:im.exe", "", "ChatGPT.exe"], None, None, &[]);
        assert_eq!(roles[0].1.as_deref(), Some(r"D:im.exe"));
        assert_eq!(roles[2].1.as_deref(), Some("ChatGPT.exe"));
    }

    #[test]
    fn explicit_choices_keep_live_paths_and_recover_moved_apps() {
        let old = r"C:\Apps\Zed\0.150\zed.exe";
        let current = r"C:\Apps\Zed\0.151\zed.exe";
        let apps = [StartApp { name: "Zed", id: "dev.zed.Zed", target: Some(current) }];
        assert!(matches!(choice(old, &apps, true, |_| false), Choice::App(_)));
        assert_eq!(resolve_choice(old, &apps, true, |path| path == current).as_deref(), Some(current));
        assert_eq!(resolve_choice(old, &apps, true, |_| true).as_deref(), Some(old));
        assert_eq!(resolve_choice(old, &apps, true, |_| false), None);
        assert_eq!(resolve_choice(r"C:\Apps\Other.exe", &apps, true, |path| path == current), None);
    }

    fn code_roles(editor: &str, browser: &str, ai: &str) -> Vec<(Role, Option<String>)> {
        vec![(Role::Editor, Some(editor.into())), (Role::Browser, Some(browser.into())), (Role::Ai, Some(ai.into()))]
    }

    #[test]
    fn running_the_code_workspace_again_never_starts_a_second_copy() {
        let mut desk = FakeDesk::new();
        desk.open(1, "firefox.exe");
        let mut tiler = tiler();
        tiler.roles = code_roles("code.exe", "firefox.exe", "claude.exe");
        tiler.enable(&mut desk);
        tiler.command(Command::Workspace("code".into()), &mut desk);
        assert_eq!(desk.launched, vec!["code.exe".to_string(), "claude.exe".to_string()]);
        // Again before the apps are up: nothing more starts.
        desk.elapsed = Duration::from_secs(5);
        let notice = tiler.command(Command::Workspace("code".into()), &mut desk).unwrap();
        assert_eq!(notice, "Code workspace: still waiting for the editor and AI app");
        assert_eq!(desk.launched.len(), 2);
        // Up and running: a third run reuses every window.
        desk.open(2, "code.exe");
        tiler.handle(Event::Shown(2), &mut desk);
        desk.open(3, "claude.exe");
        tiler.handle(Event::Shown(3), &mut desk);
        desk.elapsed = Duration::from_secs(120);
        assert_eq!(tiler.command(Command::Workspace("code".into()), &mut desk).unwrap(), "Code workspace");
        assert_eq!(desk.launched.len(), 2);
        assert_eq!(tiler.overdue(&desk), None, "the windows arrived, so nothing is late");
        tiler.verify(&mut desk);
        assert_eq!(desk.frame_of(2).x, 0, "editor on the left");
        assert_eq!(desk.frame_of(1), Rect::new(1056, 0, 864, 540), "browser top right");
        assert_eq!(desk.frame_of(3), Rect::new(1056, 540, 864, 540), "AI bottom right");
    }

    #[test]
    fn an_app_that_never_opens_is_named_once_and_the_rest_stays() {
        let mut desk = FakeDesk::new();
        desk.open(1, "firefox.exe");
        desk.open(2, "code.exe");
        let mut tiler = tiler();
        tiler.roles = code_roles("code.exe", "firefox.exe", "slow.exe");
        tiler.enable(&mut desk);
        tiler.command(Command::Workspace("code".into()), &mut desk);
        assert_eq!(tiler.next_deadline(), Some(desk.now() + LAUNCH_WAIT));
        desk.elapsed = LAUNCH_WAIT;
        let notice = tiler.overdue(&desk).unwrap();
        assert!(notice.contains("the AI app did not open a window"), "{notice}");
        assert_eq!(tiler.overdue(&desk), None, "said once, no retries");
        assert_eq!(tiler.next_deadline(), None);
        assert_eq!(desk.launched, vec!["slow.exe".to_string()]);
        tiler.verify(&mut desk);
        assert_eq!(desk.frame_of(2).x, 0, "the editor kept its place");
        assert_eq!(desk.frame_of(1).x, 1056);
    }

    #[test]
    fn one_app_for_two_roles_starts_once_and_never_fills_two_tiles_with_one_window() {
        let mut desk = FakeDesk::new();
        desk.open(1, "code.exe");
        let mut tiler = tiler();
        tiler.roles = code_roles("code.exe", "edge.exe", "edge.exe");
        tiler.enable(&mut desk);
        tiler.command(Command::Workspace("code".into()), &mut desk);
        assert_eq!(desk.launched, vec!["edge.exe".to_string()], "started once for both roles");
        desk.open(2, "edge.exe");
        tiler.handle(Event::Shown(2), &mut desk);
        tiler.verify(&mut desk);
        assert_eq!(tiler.spaces["A"].tiles.windows(), &[1, 2], "one Edge window, one tile");
        for event in [Event::Minimized(2), Event::Hidden(2)] {
            tiler.handle(event, &mut desk);
            tiler.handle(Event::Shown(2), &mut desk);
            assert!(tiler.next_deadline().is_some(), "restoring the browser leaves the AI role waiting");
        }
        // A second Edge window takes the AI tile.
        desk.open(3, "edge.exe");
        tiler.handle(Event::Shown(3), &mut desk);
        assert_eq!(tiler.spaces["A"].tiles.windows(), &[1, 2, 3]);
        assert_eq!(tiler.next_deadline(), None);
    }

    #[test]
    fn all_adoption_paths_claim_waits_on_the_template_display() {
        for method in ["foreground", "retile", "toggle float", "shown after app identification"] {
            let mut desk = FakeDesk::new();
            desk.displays.push(Display { key: "B".into(), work_area: Rect::new(1920, 0, 1920, 1080), scale: 1. });
            desk.open(1, "code.exe");
            desk.open(2, "edge.exe");
            let mut tiler = tiler();
            tiler.set_roles(code_roles("code.exe", "edge.exe", "claude.exe"));
            tiler.enable(&mut desk);
            tiler.command(Command::Workspace("code".into()), &mut desk);
            desk.open(3, "claude.exe");
            desk.on.insert(3, "B".into());
            match method {
                "foreground" => tiler.handle(Event::Foreground(3), &mut desk),
                "retile" => {
                    tiler.command(Command::Retile, &mut desk);
                }
                "toggle float" => {
                    tiler.command(Command::ToggleFloat, &mut desk);
                }
                _ => {
                    desk.apps.remove(&3);
                    tiler.handle(Event::Foreground(3), &mut desk);
                    assert_eq!(tiler.space_of(3), Some("B"));
                    desk.apps.insert(3, "claude.exe".into());
                }
            }
            if method != "shown after app identification" {
                assert_eq!(tiler.next_deadline(), None, "{method} should claim the wait before Shown");
            }
            tiler.handle(Event::Shown(3), &mut desk);
            assert_eq!(tiler.space_of(3), Some("A"), "{method}");
            assert_eq!(tiler.next_deadline(), None, "{method}");
        }
    }

    #[test]
    fn changing_roles_cancels_replaced_and_cleared_waits_but_keeps_unchanged_ones() {
        let mut desk = FakeDesk::new();
        let mut tiler = tiler();
        tiler.set_roles(code_roles(r"C:\Old\code.exe", "edge.exe", "claude.exe"));
        tiler.enable(&mut desk);
        tiler.command(Command::Workspace("code".into()), &mut desk);

        let mut roles = code_roles(r"C:\New\code.exe", "edge.exe", "claude.exe");
        roles[2].1 = None;
        tiler.set_roles(roles);
        let notice = tiler.command(Command::Workspace("code".into()), &mut desk).unwrap();
        assert!(notice.contains("still waiting for the browser"), "{notice}");
        assert_eq!(desk.launched, [r"C:\Old\code.exe", "edge.exe", "claude.exe", r"C:\New\code.exe"]);

        desk.open(1, "edge.exe");
        tiler.handle(Event::Shown(1), &mut desk);
        desk.open(2, r"C:\New\code.exe");
        tiler.handle(Event::Shown(2), &mut desk);
        assert_eq!(tiler.next_deadline(), None, "there are no waits left for the old choices");
    }

    #[test]
    fn a_role_window_on_another_display_joins_the_workspace_instead_of_a_new_copy() {
        let mut desk = FakeDesk::new();
        desk.displays.push(Display { key: "B".into(), work_area: Rect::new(1920, 0, 1920, 1080), scale: 1.5 });
        desk.open(1, "firefox.exe");
        desk.open(2, "code.exe");
        desk.on.insert(2, "B".into());
        let mut tiler = tiler();
        tiler.roles = code_roles("code.exe", "firefox.exe", "claude.exe");
        tiler.enable(&mut desk);
        desk.foreground = Some(1);
        tiler.command(Command::Workspace("code".into()), &mut desk);
        assert_eq!(desk.launched, vec!["claude.exe".to_string()]);
        assert_eq!(tiler.spaces["A"].tiles.windows(), &[2, 1], "the editor came over from display B");
        // Claude opens on display B: it still takes the AI tile on A.
        desk.open(3, "claude.exe");
        desk.on.insert(3, "B".into());
        tiler.handle(Event::Shown(3), &mut desk);
        assert_eq!(tiler.spaces["A"].tiles.windows(), &[2, 1, 3]);
        assert!(tiler.spaces.get("B").is_none_or(|s| s.tiles.is_empty()));
    }

    #[test]
    fn a_floating_role_window_is_left_alone_and_not_started_again() {
        let mut desk = FakeDesk::new();
        desk.open(1, "code.exe");
        desk.open(2, "firefox.exe");
        desk.open(3, "claude.exe");
        let mut tiler = tiler();
        tiler.roles = code_roles("code.exe", "firefox.exe", "claude.exe");
        tiler.enable(&mut desk);
        desk.foreground = Some(3);
        tiler.command(Command::ToggleFloat, &mut desk);
        let notice = tiler.command(Command::Workspace("code".into()), &mut desk).unwrap();
        assert!(notice.contains("your AI app floats"), "{notice}");
        assert!(desk.launched.is_empty());
        assert!(!tiler.tiled(3));
    }

    #[test]
    fn stopping_tiling_forgets_apps_on_their_way() {
        let mut desk = FakeDesk::new();
        let mut tiler = tiler();
        tiler.roles = code_roles("code.exe", "firefox.exe", "claude.exe");
        tiler.enable(&mut desk);
        tiler.command(Command::Workspace("code".into()), &mut desk);
        assert!(tiler.next_deadline().is_some());
        tiler.disable(&mut desk);
        assert_eq!(tiler.next_deadline(), None);
    }

    #[test]
    fn a_missing_role_is_named_and_points_at_the_configuration() {
        let mut desk = FakeDesk::new();
        desk.open(1, "code.exe");
        let mut tiler = tiler();
        tiler.roles = vec![(Role::Editor, Some("code.exe".into())), (Role::Browser, None), (Role::Ai, None)];
        tiler.enable(&mut desk);
        let notice = tiler.command(Command::Workspace("code".into()), &mut desk).unwrap();
        assert_eq!(
            notice,
            "Code workspace: no browser and AI app to place; choose one with Configure Code workspace in Quick Access"
        );
        assert!(desk.launched.is_empty());
    }

    #[test]
    fn a_saved_choice_is_found_reported_missing_or_left_to_the_default() {
        let apps = [
            StartApp {
                name: "Visual Studio Code",
                id: "Microsoft.VisualStudioCode",
                target: Some(r"C:\VS Code\Code.exe"),
            },
            StartApp { name: "Claude", id: "Claude_pzs8sxrjxfjjc!Claude", target: None },
        ];
        let never = |_: &str| false;
        assert_eq!(choice("", &apps, true, never), Choice::Default);
        assert_eq!(choice(r"C:\VS Code\Code.exe", &apps, true, never), Choice::App("Visual Studio Code".into()));
        assert_eq!(choice(r"D:\New\VS Code\code.exe", &apps, true, never), Choice::App("Visual Studio Code".into()));
        assert_eq!(
            choice(r"shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude", &apps, true, never),
            Choice::App("Claude".into())
        );
        assert_eq!(choice("Perplexity_abc!App", &apps, true, never), Choice::Missing("Perplexity".into()));
        assert_eq!(choice(r"C:\Tools\vim.exe", &apps, true, never), Choice::Missing("vim".into()));
        assert_eq!(choice(r"C:\Tools\vim.exe", &apps, true, |_| true), Choice::App("vim".into()));
        assert_eq!(choice(r"C:\Tools\vim.exe", &[], false, never), Choice::App("vim".into()), "apps not read yet");
        assert_eq!(find_app("Microsoft.VisualStudioCode", &apps), Some(0));
    }

    #[test]
    fn commands_while_off_say_so() {
        let mut desk = FakeDesk::new();
        assert!(tiler().command(Command::Retile, &mut desk).unwrap().contains("off"));
    }
}
