//! Master and stack, ported from the hub's `TilingWorkspace` (`src/Helios.Library/Tiling.cs`) rule for rule. The
//! golden fixtures in `tests/fixtures/tiling` run against both, so the two cannot drift: C#'s `Math.Round` rounds
//! halves to even, hence `round_ties_even` here.

use serde::{Deserialize, Serialize};

/// A window, as the controller names it (an `HWND` value). Layout state never outlives the window.
pub type WindowId = u64;

/// A rectangle in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { x, y, width, height }
    }

    pub const fn right(&self) -> i32 {
        self.x + self.width
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    pub const fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn center_x(&self) -> f64 {
        f64::from(self.x) + f64::from(self.width) / 2.0
    }

    pub fn center_y(&self) -> f64 {
        f64::from(self.y) + f64::from(self.height) / 2.0
    }

    pub fn deflate(&self, amount: i32) -> Self {
        Self::new(self.x + amount, self.y + amount, (self.width - 2 * amount).max(0), (self.height - 2 * amount).max(0))
    }

    pub const fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub const fn intersects(&self, other: &Rect) -> bool {
        self.x < other.right() && other.x < self.right() && self.y < other.bottom() && other.y < self.bottom()
    }

    /// The area two rectangles share, 0 when they do not touch.
    pub fn overlap_area(&self, other: &Rect) -> i64 {
        let width = (self.right().min(other.right()) - self.x.max(other.x)).max(0);
        let height = (self.bottom().min(other.bottom()) - self.y.max(other.y)).max(0);
        i64::from(width) * i64::from(height)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// How a workspace arranges its windows. Master and stack is the first layout ported from the hub.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Layout {
    /// One main window on the left; the rest share a stack on the right.
    #[default]
    Master,
    Mosaic,
}

/// Where one window goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub window: WindowId,
    pub rect: Rect,
    pub on_screen: bool,
}

/// How far one resize step moves the main window's edge.
pub const RESIZE_STEP: f64 = 1.0 / 12.0;
pub const MIN_RATIO: f64 = 0.15;
pub const MAX_RATIO: f64 = 0.85;
pub const DEFAULT_MASTER_RATIO: f64 = 0.55;
/// The smallest slice edge, in physical pixels, the stack produces. Below it the gap shrinks first; when even a
/// gapless split cannot give every slice this much, they overlap in the same space instead.
pub const MIN_TILE: i32 = 48;

/// C#'s `(int)Math.Round(value)`: halves round to even.
fn round(value: f64) -> i32 {
    value.round_ties_even() as i32
}

/// The tiled windows on one display and how they are arranged. Pure state: the controller feeds it window ids and a
/// work area and applies the placements it returns.
#[derive(Clone, Debug, Default)]
pub struct Workspace {
    pub layout: Layout,
    windows: Vec<WindowId>,
    preferred: std::collections::HashMap<WindowId, Rect>,
    arranged: Vec<(WindowId, Rect)>,
    focused: Option<WindowId>,
    fullscreen: Option<WindowId>,
    fullscreen_rect: Rect,
    master_ratio: Option<f64>,
}

impl Workspace {
    pub fn new(layout: Layout) -> Self {
        Self { layout, ..Self::default() }
    }

    /// Tiled windows in order: the first is the main window.
    pub fn windows(&self) -> &[WindowId] {
        &self.windows
    }

    pub fn len(&self) -> usize {
        self.windows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    pub fn contains(&self, window: WindowId) -> bool {
        self.windows.contains(&window)
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.focused
    }

    /// A window that fills the screen above the others until it is toggled back or loses focus.
    pub fn fullscreen(&self) -> Option<WindowId> {
        self.fullscreen
    }

    pub fn master_ratio(&self) -> f64 {
        self.master_ratio.unwrap_or(DEFAULT_MASTER_RATIO)
    }

    /// Restores a saved main window width (clamped).
    pub fn set_master_ratio(&mut self, ratio: f64) {
        if ratio.is_finite() {
            self.master_ratio = Some(ratio.clamp(MIN_RATIO, MAX_RATIO));
        }
    }

    fn index(&self, window: WindowId) -> Option<usize> {
        self.windows.iter().position(|&w| w == window)
    }

    /// Adds a window after the focused one (or at the end) and focuses it.
    pub fn add(&mut self, window: WindowId) -> bool {
        if self.contains(window) {
            return false;
        }
        let anchor = match self.focused {
            Some(focused) if self.contains(focused) => Some(focused),
            _ => self.windows.last().copied(),
        };
        let at = anchor.and_then(|a| self.index(a)).map_or(self.windows.len(), |i| i + 1);
        self.windows.insert(at, window);
        self.focused = Some(window);
        self.fullscreen = None;
        true
    }

    /// Removes a window. Focus passes to the one before it, as it would when the window closes.
    pub fn remove(&mut self, window: WindowId) -> bool {
        self.preferred.remove(&window);
        let Some(index) = self.index(window) else {
            return false;
        };
        self.windows.remove(index);
        self.arranged.retain(|&(w, _)| w != window);
        if self.fullscreen == Some(window) {
            self.fullscreen = None;
        }
        if self.focused == Some(window) {
            self.focused = if self.windows.is_empty() {
                None
            } else {
                Some(self.windows[index.saturating_sub(1).min(self.windows.len() - 1)])
            };
        }
        true
    }

    /// Marks a window focused. Focusing another window leaves full screen.
    pub fn focus(&mut self, window: WindowId) -> bool {
        if !self.contains(window) {
            return false;
        }
        if self.fullscreen.is_some_and(|full| full != window) {
            self.fullscreen = None;
        }
        let changed = self.focused != Some(window);
        self.focused = Some(window);
        changed
    }

    pub fn exit_fullscreen(&mut self) -> bool {
        self.fullscreen.take().is_some()
    }

    pub fn toggle_fullscreen(&mut self) -> bool {
        let Some(focused) = self.focused else {
            return false;
        };
        self.fullscreen = if self.fullscreen == Some(focused) { None } else { Some(focused) };
        true
    }

    /// Puts the windows in this order (saved slots, a workspace template). Unknown ids are ignored; windows not
    /// named keep their relative order after the named ones.
    pub fn reorder(&mut self, order: &[WindowId]) -> bool {
        let mut next: Vec<WindowId> = order.iter().copied().filter(|w| self.contains(*w)).collect();
        next.dedup();
        for &window in &self.windows {
            if !next.contains(&window) {
                next.push(window);
            }
        }
        let changed = next != self.windows;
        self.windows = next;
        changed
    }

    /// The window next to the focused one in a direction, judged from the last arrangement: the nearest window whose
    /// edge faces the focused one and that overlaps it across the other axis, else the nearest one that way at all.
    pub fn neighbor(&self, direction: Direction) -> Option<WindowId> {
        let focused = self.focused?;
        let from = self.arranged.iter().find(|(w, _)| *w == focused)?.1;
        let mut best = None;
        let mut best_score = (2, f64::MAX, f64::MAX);
        for &(window, rect) in &self.arranged {
            if window == focused {
                continue;
            }
            let (gap, offset, overlap, behind) = match direction {
                Direction::Left => (
                    from.x - rect.right(),
                    (rect.center_y() - from.center_y()).abs(),
                    from.bottom().min(rect.bottom()) - from.y.max(rect.y),
                    rect.center_x() >= from.center_x(),
                ),
                Direction::Right => (
                    rect.x - from.right(),
                    (rect.center_y() - from.center_y()).abs(),
                    from.bottom().min(rect.bottom()) - from.y.max(rect.y),
                    rect.center_x() <= from.center_x(),
                ),
                Direction::Up => (
                    from.y - rect.bottom(),
                    (rect.center_x() - from.center_x()).abs(),
                    from.right().min(rect.right()) - from.x.max(rect.x),
                    rect.center_y() >= from.center_y(),
                ),
                Direction::Down => (
                    rect.y - from.bottom(),
                    (rect.center_x() - from.center_x()).abs(),
                    from.right().min(rect.right()) - from.x.max(rect.x),
                    rect.center_y() <= from.center_y(),
                ),
            };
            if behind {
                continue;
            }
            let score = (i32::from(overlap <= 0), f64::from(gap.max(0)), offset);
            if score.partial_cmp(&best_score) == Some(std::cmp::Ordering::Less) {
                best_score = score;
                best = Some(window);
            }
        }
        best
    }

    /// Swaps the focused window with its neighbor in a direction. Focus stays with the moved window.
    pub fn swap_direction(&mut self, direction: Direction) -> bool {
        match (self.focused, self.neighbor(direction)) {
            (Some(focused), Some(other)) => self.swap(focused, other),
            _ => false,
        }
    }

    /// Exchanges two windows' places (drag one onto another, or a keyboard move).
    pub fn swap(&mut self, first: WindowId, second: WindowId) -> bool {
        match (self.index(first), self.index(second)) {
            (Some(a), Some(b)) if a != b => {
                self.windows.swap(a, b);
                true
            }
            _ => false,
        }
    }

    /// Moves the main window's edge left or right by one step.
    pub fn resize(&mut self, direction: Direction) -> bool {
        if self.focused.is_none() {
            return false;
        }
        let step = if matches!(direction, Direction::Right | Direction::Down) { RESIZE_STEP } else { -RESIZE_STEP };
        if matches!(direction, Direction::Up | Direction::Down) || self.windows.len() < 2 {
            return false;
        }
        let current = self.master_ratio();
        let ratio = (current + step).clamp(MIN_RATIO, MAX_RATIO);
        self.master_ratio = Some(ratio);
        (ratio - current).abs() > 1e-9
    }

    /// The window shown at a point, for drag and drop. A full-screen window covers the others.
    pub fn window_at(&self, x: i32, y: i32, except: Option<WindowId>) -> Option<WindowId> {
        if let Some(full) = self.fullscreen
            && Some(full) != except
            && self.fullscreen_rect.contains(x, y)
        {
            return Some(full);
        }
        self.arranged.iter().find(|(w, rect)| Some(*w) != except && rect.contains(x, y)).map(|(w, _)| *w)
    }

    /// Where a window was last placed: the whole area for the fullscreen window, else its tile. A retried move
    /// must go to the same place as the first.
    pub fn tile(&self, window: WindowId) -> Option<Rect> {
        let tile = self.arranged.iter().find(|(w, _)| *w == window).map(|(_, rect)| *rect)?;
        Some(if self.fullscreen == Some(window) && !self.fullscreen_rect.is_empty() {
            self.fullscreen_rect
        } else {
            tile
        })
    }

    /// Lays every window out in `area` (the display's work area, in physical pixels).
    pub fn arrange(&mut self, area: Rect, inner_gap: i32, outer_gap: i32) -> Vec<Placement> {
        self.arranged.clear();
        let mut placements = Vec::with_capacity(self.windows.len());
        if self.windows.is_empty() || area.is_empty() {
            return placements;
        }
        let inner = area.deflate(outer_gap.max(0));
        let gap = inner_gap.max(0);
        match self.layout {
            Layout::Mosaic if self.pack(inner, gap, &mut placements) => (),
            Layout::Master | Layout::Mosaic => self.arrange_master(inner, gap, &mut placements),
        }
        self.arranged.extend(placements.iter().map(|p| (p.window, p.rect)));
        if let Some(full) = self.fullscreen
            && let Some(placement) = placements.iter_mut().find(|p| p.window == full)
        {
            placement.rect = inner;
            placement.on_screen = true;
            self.fullscreen_rect = inner;
        }
        placements
    }

    pub fn preferred(&self, window: WindowId) -> Option<Rect> {
        self.preferred.get(&window).copied()
    }

    pub fn prefer(&mut self, window: WindowId, frame: Rect) {
        if self.contains(window) && !frame.is_empty() {
            self.preferred.insert(window, frame);
        }
    }

    /// Find the lowest stack of rows preserving swap order. Greedy wrapping can
    /// split two tall neighbours across rows and force an unnecessary resize.
    fn pack(&self, area: Rect, gap: i32, out: &mut Vec<Placement>) -> bool {
        let Some(sizes) = self.windows.iter().map(|id| self.preferred.get(id)).collect::<Option<Vec<_>>>() else {
            return false;
        };
        for transpose in [false, true] {
            let axes = |w, h| if transpose { (h, w) } else { (w, h) };
            let (width, height) = axes(area.width, area.height);
            // Each suffix stores its total height and the first row's end and dimensions.
            let mut best = vec![None; sizes.len() + 1];
            best[sizes.len()] = Some((0, sizes.len(), 0, 0));
            for start in (0..sizes.len()).rev() {
                let (mut w, mut h) = (0, 0);
                for (i, r) in sizes.iter().enumerate().skip(start) {
                    let (rw, rh) = axes(r.width, r.height);
                    let spacing = if i == start { 0 } else { gap };
                    if width - w - spacing < rw {
                        break;
                    }
                    w += spacing + rw;
                    h = h.max(rh);
                    let Some((rest, ..)) = best[i + 1] else { continue };
                    let below = if rest == 0 { 0 } else { gap };
                    if height - rest - below < h {
                        continue;
                    }
                    let total = h + below + rest;
                    if best[start].is_none_or(|(old, ..)| total <= old) {
                        best[start] = Some((total, i + 1, w, h));
                    }
                }
            }
            let Some((total, ..)) = best[0] else { continue };
            let mut y = (height - total) / 2;
            let mut start = 0;
            while start < sizes.len() {
                let (_, end, w, h) = best[start].unwrap();
                let mut x = (width - w) / 2;
                for (&window, r) in self.windows[start..end].iter().zip(&sizes[start..end]) {
                    let (rw, rh) = axes(r.width, r.height);
                    let (dx, dy) = axes(x, y + (h - rh) / 2);
                    let rect = Rect::new(area.x + dx, area.y + dy, r.width, r.height);
                    out.push(Placement { window, rect, on_screen: true });
                    x += rw;
                    if x < (width - w) / 2 + w {
                        x += gap;
                    }
                }
                start = end;
                if end < sizes.len() {
                    y += h + gap;
                }
            }
            return true;
        }
        false
    }

    fn arrange_master(&self, area: Rect, gap: i32, placements: &mut Vec<Placement>) {
        if self.windows.len() == 1 {
            placements.push(Placement { window: self.windows[0], rect: area, on_screen: true });
            return;
        }
        let main_width = round(f64::from(area.width - gap) * self.master_ratio());
        placements.push(Placement {
            window: self.windows[0],
            rect: Rect { width: main_width, ..area },
            on_screen: true,
        });
        let stack = Rect::new(area.x + main_width + gap, area.y, area.width - main_width - gap, area.height);
        for (&window, rect) in self.windows[1..].iter().zip(split(stack, self.windows.len() - 1, gap)) {
            placements.push(Placement { window, rect, on_screen: true });
        }
    }
}

/// Equal slices stacked top to bottom with gaps between them; the last slice takes any rounding remainder.
fn split(area: Rect, count: usize, gap: i32) -> Vec<Rect> {
    let count_i = i32::try_from(count).unwrap_or(i32::MAX);
    let length = area.height;
    if length < MIN_TILE.saturating_mul(count_i) {
        // Too many windows for usable slices: they share the stack's space, overlapping.
        return vec![area; count];
    }
    let gap = if count > 1 { gap.min((length - MIN_TILE * count_i) / (count_i - 1)) } else { gap };
    let each = (length - gap * (count_i - 1)) / count_i;
    let mut position = 0;
    (0..count)
        .map(|index| {
            let size = if index == count - 1 { (length - position).max(0) } else { each };
            let rect = Rect::new(area.x, area.y + position, area.width, size);
            position += size + gap;
            rect
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mosaic_wraps_centers_and_recovers_after_overflow() {
        let mut w = Workspace::new(Layout::Mosaic);
        for id in 1..=3 {
            w.add(id);
            w.prefer(id, Rect::new(0, 0, 100, 80));
        }
        let area = Rect::new(-250, 0, 250, 200);
        let packed = w.arrange(area, 10, 0);
        assert_eq!(packed[0].rect, Rect::new(-230, 15, 100, 80));
        assert_eq!(packed[2].rect, Rect::new(-175, 105, 100, 80));
        let small = Rect::new(0, 0, 170, 140);
        let fallback = w.arrange(small, 10, 0);
        let mut master = w.clone();
        master.layout = Layout::Master;
        assert_eq!(fallback, master.arrange(small, 10, 0));
        assert_eq!(packed, w.arrange(area, 10, 0));
    }

    #[test]
    fn mosaic_reflows_before_resizing() {
        for (area, sizes) in
            [((210, 130), [(100, 20), (100, 100), (100, 100)]), ((210, 110), [(100, 100), (100, 50), (100, 50)])]
        {
            let mut w = Workspace::new(Layout::Mosaic);
            for (id, (width, height)) in sizes.into_iter().enumerate() {
                w.add(id as WindowId);
                w.prefer(id as WindowId, Rect::new(0, 0, width, height));
            }
            let placed = w.arrange(Rect::new(0, 0, area.0, area.1), 10, 0);
            for (p, size) in placed.iter().zip(sizes) {
                assert_eq!((p.rect.width, p.rect.height), size);
            }
            assert_eq!(placed[2].rect.right(), 210);
            assert_eq!(placed[2].rect.bottom(), area.1);
        }
    }

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1080);

    fn with(windows: &[WindowId]) -> Workspace {
        let mut workspace = Workspace::new(Layout::Master);
        for &w in windows {
            workspace.add(w);
        }
        workspace
    }

    fn rects(workspace: &mut Workspace, inner: i32, outer: i32) -> Vec<(WindowId, Rect)> {
        workspace.arrange(SCREEN, inner, outer).into_iter().map(|p| (p.window, p.rect)).collect()
    }

    #[test]
    fn one_window_fills_the_screen_inside_the_margin() {
        assert_eq!(rects(&mut with(&[1]), 10, 20), vec![(1, Rect::new(20, 20, 1880, 1040))]);
    }

    #[test]
    fn main_on_the_left_and_the_rest_stacked() {
        // Added 1, 2, 3 with focus following each new window: 3 lands after 2.
        let r = rects(&mut with(&[1, 2, 3]), 0, 0);
        assert_eq!(r[0], (1, Rect::new(0, 0, 1056, 1080)));
        assert_eq!(r[1], (2, Rect::new(1056, 0, 864, 540)));
        assert_eq!(r[2], (3, Rect::new(1056, 540, 864, 540)));
    }

    #[test]
    fn halves_round_to_even_like_csharp() {
        // (1920 - 10) * 0.55 = 1050.5: C# gives 1050, f64::round would give 1051.
        let mut workspace = with(&[1, 2]);
        assert_eq!(workspace.arrange(SCREEN, 10, 0)[0].rect.width, 1050);
    }

    #[test]
    fn a_crowded_stack_overlaps_instead_of_shrinking_below_min_tile() {
        let mut workspace = with(&[1, 2, 3, 4]);
        let placements = workspace.arrange(Rect::new(0, 0, 800, 100), 0, 0);
        assert!(placements[1..].iter().all(|p| p.rect == placements[1].rect));
    }

    #[test]
    fn resize_moves_the_main_edge_within_bounds() {
        let mut workspace = with(&[1, 2]);
        assert!(workspace.resize(Direction::Right));
        assert!((workspace.master_ratio() - (DEFAULT_MASTER_RATIO + RESIZE_STEP)).abs() < 1e-12);
        assert!(!workspace.resize(Direction::Up));
        for _ in 0..20 {
            workspace.resize(Direction::Right);
        }
        assert!(!workspace.resize(Direction::Right));
        assert!((workspace.master_ratio() - MAX_RATIO).abs() < 1e-12);
    }

    #[test]
    fn neighbors_and_swaps_follow_the_arrangement() {
        let mut workspace = with(&[1, 2, 3]);
        workspace.arrange(SCREEN, 0, 0);
        workspace.focus(1);
        assert_eq!(workspace.neighbor(Direction::Right), Some(2));
        workspace.focus(3);
        assert_eq!(workspace.neighbor(Direction::Up), Some(2));
        assert_eq!(workspace.neighbor(Direction::Left), Some(1));
        assert!(workspace.swap_direction(Direction::Left));
        assert_eq!(workspace.windows(), &[3, 2, 1]);
        assert_eq!(workspace.focused(), Some(3));
    }

    #[test]
    fn removing_passes_focus_to_the_previous_window() {
        let mut workspace = with(&[1, 2, 3]);
        workspace.focus(2);
        workspace.remove(2);
        assert_eq!(workspace.focused(), Some(1));
        workspace.remove(1);
        assert_eq!(workspace.focused(), Some(3));
    }

    #[test]
    fn reorder_puts_named_windows_first() {
        let mut workspace = with(&[1, 2, 3, 4]);
        assert!(workspace.reorder(&[3, 9, 1]));
        assert_eq!(workspace.windows(), &[3, 1, 2, 4]);
    }

    #[test]
    fn fullscreen_covers_the_others_until_focus_moves() {
        let mut workspace = with(&[1, 2]);
        workspace.toggle_fullscreen();
        let placements = workspace.arrange(SCREEN, 0, 0);
        assert_eq!(placements[1].rect, SCREEN);
        assert_eq!(workspace.window_at(10, 10, None), Some(2));
        workspace.focus(1);
        assert_eq!(workspace.fullscreen(), None);
    }
}
