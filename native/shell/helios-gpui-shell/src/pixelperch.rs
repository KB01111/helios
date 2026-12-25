//! PixelPerch, the dynamic island in the middle of the top bar (`native/vendor/pixelperch`, built with
//! `--features helios`). See docs/architecture/pixelperch.md.
//!
//! - **Its process.** `pixelperch.exe` beside the shell is started once the window is up, created inside a job object
//!   that ends it with the shell (`PROC_THREAD_ATTRIBUTE_JOB_LIST`: it is never outside the job, so a shell crash at
//!   any moment takes it along; when Windows refuses, nothing is started). A started process is not a ready island:
//!   the bar keeps its clock until this instance's own window is up and it has written its look. A start that sticks
//!   or crashes is tried three times, a crash later on five (a few seconds apart), then the bar keeps its own clock
//!   and the shell's notice line says so. Its own Quit is respected: an exit with code 0 after it has run a while is
//!   not restarted. An island that was switched off is remembered until it is gone, and the next start waits for it.
//! - **Its keys.** Helios owns its shortcuts (`reserved_keys`, handed over as `HELIOS_RESERVED_KEYS`): the island does
//!   not register them, whatever its saved settings say, and its settings file is left as the user wrote it.
//! - **Its files** live in `<Helios data>\PixelPerch` (`PIXELPERCH_DATA_DIR`). The first start writes a
//!   `config.toml` that fits Helios: a floating island on the primary screen, no Run entry, its dock off (Helios has
//!   one).
//! - **Its look.** It writes `helios-look.json` whenever its colours or shapes change (a theme, the wallpaper's
//!   colours, the music's tint). The bar and the dock are then drawn in those colours (`bar_theme`), and the bar is
//!   exactly as tall as the island so the side controls line up.
//! - **Checks.** `HELIOS_SHELL_ISLAND=preview` draws the bar and the dock as if the island ran (its look file, or
//!   PixelPerch's default glass), in a window too, without starting it: for screenshots of the shell's own window.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use futures::channel::mpsc::UnboundedSender;
use gpui::{App, Global};
use helios_theme::{Color, Metrics, Theme};
use serde::Deserialize;

pub const EXE: &str = "pixelperch.exe";
pub const FOLDER: &str = "PixelPerch";
pub const LOOK_FILE: &str = "helios-look.json";
const LOOK_VERSION: u32 = 1;
/// The island's own face (`Segoe UI Variable Text`); `theme::resolve_fonts` falls back when it is missing.
const FONT: &str = "Segoe UI Variable Text";
/// Room between the island and the controls on either side of it.
pub const ISLAND_GAP: f32 = 10.;
/// A hanging island's curved shoulders (PixelPerch's `SHOULDER_DIP`).
pub const SHOULDER: f32 = 12.;
/// Restarts after crashes before the bar falls back to its own clock.
const MAX_RESTARTS: u32 = 5;
/// An exit with code 0 after this long is the user's Quit; earlier it is another copy holding the single instance.
const QUIT_AFTER: Duration = Duration::from_secs(10);
/// PixelPerch's window class (`window/overlay.rs`) and its own quit message (`WM_APP + 11`, `events.rs`), which its
/// updater sends too. It is not `WM_CLOSE`.
const OVERLAY_CLASS: windows::core::PCWSTR = windows::core::w!("PixelPerchOverlay");
static ACTION_PID: AtomicU32 = AtomicU32::new(0);

/// Route only to our supervised child. An older island or disabled tab leaves the OS shortcut intact.
pub fn post_action(action: usize) -> bool {
    use windows::Win32::{
        Foundation::{LPARAM, WPARAM},
        UI::WindowsAndMessaging::{GetPropW, PostMessageW},
    };
    let pid = ACTION_PID.load(Ordering::Acquire);
    if pid == 0 {
        return false;
    }
    let Some(h) = overlay_of(pid) else {
        return false;
    };
    // SAFETY: integer-only capability and message, no foreign pointers.
    unsafe {
        GetPropW(h, windows::core::w!("Helios.Island.Actions.v1")).0 as usize & action != 0
            && PostMessageW(Some(h), 0x8048, WPARAM(action), LPARAM(0)).is_ok()
    }
}

const WM_APP_QUIT: u32 = 0x8000 + 11;
/// How long the island may take to quit when switched off, and when the shell exits (GPUI waits about 200 ms for
/// its quit observers), before the job ends it.
const QUIT_WAIT: Duration = Duration::from_secs(3);
const EXIT_WAIT: Duration = Duration::from_millis(400);
/// A presentation backend gets a short normal cleanup window; Guard loss and
/// failed readiness still force-stop immediately.
const NATIVE_QUIT_WAIT: Duration = Duration::from_millis(150);

fn stop_wait(native: bool, ordinary: Duration) -> Duration {
    if native { ordinary.min(NATIVE_QUIT_WAIT) } else { ordinary }
}
/// Tries in a row for a start that never showed its island (stuck, or crashed while starting).
const MAX_UNREADY: u32 = 3;
/// How long a process that never showed its island may take to quit when it is ended.
const STUCK_QUIT_WAIT: Duration = Duration::from_secs(1);
/// How long a start waits for the previous process to end (it is asked to quit for `QUIT_WAIT`, then ended).
const PREVIOUS_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Floating,
    Hanging,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Island {
    pub shape: Shape,
    /// The closed island, in logical pixels.
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    /// From the top of the screen, when floating.
    pub top: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dock {
    /// Flush with the bottom edge with rounded top corners (PixelPerch's notch dock), or a floating pill.
    pub notch: bool,
    pub gap: f32,
    pub zoom: bool,
}

/// What `helios-look.json` says.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub fill: Color,
    pub text: Color,
    pub subtext: Color,
    pub accent: Color,
    pub island: Island,
    pub dock: Dock,
}

#[derive(Deserialize)]
struct LookFile {
    version: u32,
    fill: String,
    text: String,
    subtext: String,
    accent: String,
    island: IslandFile,
    dock: DockFile,
}

#[derive(Deserialize)]
struct IslandFile {
    shape: String,
    width: f32,
    height: f32,
    radius: f32,
    top: f32,
}

#[derive(Deserialize)]
struct DockFile {
    shape: String,
    gap: f32,
    #[serde(default = "zoom_on")]
    zoom: bool,
}

fn zoom_on() -> bool {
    true
}

/// Reads `helios-look.json`. None for another version or anything unreadable: the bar keeps the Helios theme.
pub fn parse(text: &str) -> Option<Look> {
    let file: LookFile = serde_json::from_str(text).ok()?;
    if file.version != LOOK_VERSION {
        return None;
    }
    let finite = |v: f32, min: f32, max: f32| if v.is_finite() { v.clamp(min, max) } else { min };
    let height = finite(file.island.height, 20., 64.);
    Some(Look {
        fill: Color::parse(&file.fill)?,
        text: Color::parse(&file.text)?,
        subtext: Color::parse(&file.subtext)?,
        accent: Color::parse(&file.accent)?,
        island: Island {
            shape: if file.island.shape == "hanging" { Shape::Hanging } else { Shape::Floating },
            width: finite(file.island.width, 80., 480.),
            height,
            radius: finite(file.island.radius, 0., height / 2.),
            top: finite(file.island.top, 0., 40.),
        },
        dock: Dock { notch: file.dock.shape == "notch", gap: finite(file.dock.gap, 0., 24.), zoom: file.dock.zoom },
    })
}

pub fn read_look(path: &Path) -> Option<Look> {
    parse(&std::fs::read_to_string(path).ok()?)
}

/// The bar's height with the island: down to the island's lower edge, so its controls and the island line up.
pub fn bar_height(island: &Island) -> f32 {
    let top = if island.shape == Shape::Floating { island.top } else { 0. };
    (top + island.height).max(28.)
}

/// The width the bar leaves free in its middle for the closed island.
pub fn island_room(island: &Island) -> f32 {
    let shoulders = if island.shape == Shape::Hanging { 2. * SHOULDER } else { 0. };
    island.width + shoulders + 2. * ISLAND_GAP
}

/// The top bar follows the running island's geometry.
pub fn fit(metrics: &mut Metrics, look: &Look) {
    metrics.top_bar_height = bar_height(&look.island);
}

/// The theme the bar and the dock draw with: the island's glass, text and accent, its face, and hairlines from its
/// text colour (so a light island gets dark hairlines). Everything else (sizes, status colours) stays Helios's.
pub fn tint(mut theme: Theme, look: &Look) -> Theme {
    let c = &mut theme.color;
    c.accent = look.accent;
    c.accent_bright = look.accent;
    c.accent_glow = look.accent.with_alpha(0.45);
    c.text_primary = look.text;
    c.text_body = look.text;
    c.text_secondary = look.subtext;
    c.text_date = look.subtext;
    c.eyebrow = look.subtext;
    c.glass_base = look.fill;
    // Popovers stay denser than the bar, as the open island is.
    c.glass_elevated = look.fill.with_alpha(look.fill.alpha().max(0.94));
    c.hairline = look.text.with_alpha(0.10);
    c.hairline_hover = look.text.with_alpha(0.22);
    c.divider = look.text.with_alpha(0.08);
    // PixelPerch's lit rim: white at 10 %.
    c.catchlight = Color::rgba(0xFFFFFF1A);
    theme.font.ui = FONT.into();
    theme
}

/// Why the bar keeps its clock and not the island.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// `pixelperch.exe` is missing or would not start.
    Missing,
    /// It started but did not show its island, in three tries.
    NotReady,
    /// It keeps ending.
    KeepsEnding,
    /// Windows would not start it inside the shell's job object (which ends it after a shell crash), so it was not
    /// started.
    NotTied,
    /// The island that was switched off would not end, so a second one was not started beside it.
    StillEnding,
}

impl Reason {
    fn notice(self) -> &'static str {
        match self {
            Reason::Missing => "PixelPerch could not be started; the top bar keeps its clock.",
            Reason::NotReady => {
                "PixelPerch did not show its island; the top bar keeps its clock. Hide and show the dynamic island in the Helios menu to try again."
            }
            Reason::KeepsEnding => {
                "PixelPerch keeps ending; the top bar keeps its clock. Hide and show the dynamic island in the Helios menu to try again."
            }
            Reason::NotTied => {
                "PixelPerch could not be tied to Helios, so it was not started; the top bar keeps its clock. Hide and show the dynamic island in the Helios menu to try again."
            }
            Reason::StillEnding => {
                "The previous PixelPerch did not end; the top bar keeps its clock. Hide and show the dynamic island in the Helios menu to try again."
            }
        }
    }
}

/// Where the island is. Only `Ready` puts it in the bar; in every other phase the bar has its clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Switched off, or quit by the user (until it is switched on again).
    Off,
    /// Its process was started, or is being started again, and has not shown its island: a started process is not
    /// a ready island.
    Starting,
    /// This instance's window is up and it has written its look.
    Ready,
    /// Given up for now. Switching the island off and on tries again.
    Fallback(Reason),
}

/// What a supervisor tells the UI thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    /// The island of the process just started is up.
    Ready,
    /// The process ended, or its window went away: the clock is back, and a restart may follow.
    Down,
    /// An exit with code 0 after a while is the user's own Quit.
    Quit,
    GaveUp(Reason),
}

impl Phase {
    fn after(self, report: Report) -> Phase {
        match report {
            Report::Ready => Phase::Ready,
            Report::Down => Phase::Starting,
            Report::Quit => Phase::Off,
            Report::GaveUp(reason) => Phase::Fallback(reason),
        }
    }
}

/// The island's state as the views see it.
pub struct PerchGlobal {
    pub look: Option<Arc<Look>>,
    pub phase: Phase,
    /// The shell fills the screen: the island sits in its bar. In a window it does not.
    pub presented: bool,
    look_path: PathBuf,
    data_dir: PathBuf,
    /// The chords Helios owns, as `reserved_keys` writes them, so the island leaves them alone.
    reserved: String,
    events: UnboundedSender<Event>,
    host: Option<Host>,
    enabled: bool,
    native_requested: bool,
    native_failed: bool,
    /// A clean native Quit is not a failure, and stays off until an explicit retry.
    native_quit: bool,
    /// Islands switched off that may still be ending: each start waits for all of them, since one still holds
    /// PixelPerch's single-instance name. Kept until its supervisor and its process are gone.
    ending: Vec<Ending>,
    /// Counts starts and stops, so a report from an earlier run's supervisor (still ending) is ignored.
    run: u64,
    /// `HELIOS_SHELL_ISLAND=preview`.
    pub preview: bool,
}

/// PixelPerch's default glass theme and shapes, as Helios first configures it.
const DEFAULT_LOOK: &str = r##"{
    "version": 1, "fill": "#1C1C1EAC", "text": "#FFFFFFFF", "subtext": "#FFFFFF99", "accent": "#2BE4EAFF",
    "island": { "shape": "floating", "width": 200.0, "height": 34.0, "radius": 17.0, "top": 8.0 },
    "dock": { "shape": "island", "gap": 8.0 }
}"##;

impl Global for PerchGlobal {}

impl PerchGlobal {
    pub fn new(data_dir: &Path, presented: bool, reserved: String, events: UnboundedSender<Event>) -> Self {
        let look_path = data_dir.join(FOLDER).join(LOOK_FILE);
        let preview = std::env::var("HELIOS_SHELL_ISLAND").is_ok_and(|v| v == "preview");
        let look = read_look(&look_path).or_else(|| if preview { parse(DEFAULT_LOOK) } else { None });
        Self {
            look: look.map(Arc::new),
            preview,
            phase: Phase::Off,
            presented,
            look_path,
            data_dir: data_dir.to_path_buf(),
            reserved,
            events,
            host: None,
            enabled: false,
            native_requested: false,
            native_failed: false,
            native_quit: false,
            ending: Vec::new(),
            run: 0,
        }
    }

    /// Switches the island on (`start` is given the run's number and the islands still ending) or off. Returns
    /// whether the island was in the bar, so the bar's theme goes back to the clock's. Never waits: an island
    /// switched off ends on its own thread, and a new one waits for it on its supervisor's.
    fn toggle(&mut self, on: bool, start: impl FnOnce(u64, Vec<Ending>) -> Result<Host, Reason>) -> bool {
        // Nothing to do when it is wanted and has a supervisor (which may have given up: off and on tries again), or
        // not wanted and already off.
        if self.preview || (on && self.host.is_some()) || (!on && self.host.is_none() && self.phase == Phase::Off) {
            return false;
        }
        self.run += 1;
        // The island going away is remembered until it is gone; dropping its host below only asks it to end.
        if let Some(host) = &self.host {
            self.ending.push(host.ending());
        }
        self.ending.retain(|ending| !ending.gone());
        let (host, phase) = if !on {
            (None, Phase::Off)
        } else {
            match start(self.run, self.ending.clone()) {
                Ok(host) => (Some(host), Phase::Starting),
                Err(reason) => (None, Phase::Fallback(reason)),
            }
        };
        self.host = host;
        // Stopped (or not started): the bar has its clock back now, not when the old supervisor gets round to it.
        std::mem::replace(&mut self.phase, phase) == Phase::Ready
    }

    /// Enables the requested backend. Synchronous native host creation has no supervisor to
    /// report failure, so fall back to the ordinary island immediately, just once.
    fn enable(
        &mut self,
        on: bool,
        mut start: impl FnMut(u64, Vec<Ending>, bool) -> Result<Host, Reason>,
    ) -> (bool, bool) {
        self.enabled = on;
        if !on {
            self.native_quit = false;
        }
        let native = self.native_requested;
        let mut changed = self.toggle(on, |run, after| start(run, after, native));
        let failed = on && native && self.host.is_none() && matches!(self.phase, Phase::Fallback(_));
        if failed {
            self.native_failed = true;
            self.native_requested = false;
            changed |= self.toggle(true, |run, after| start(run, after, false));
        }
        (changed, failed)
    }

    fn reject_standalone(&mut self) -> Event {
        self.native_failed = true;
        Event::NativeBlockedByStandalone { run: self.run }
    }

    fn coexistence_notice(&self, run: u64) -> Option<&'static str> {
        (run == self.run && self.native_failed && !self.native_requested).then_some(NATIVE_COEXISTENCE_NOTICE)
    }

    fn native_fallback_notice(&self) -> &'static str {
        if matches!(self.phase, Phase::Fallback(_)) {
            NATIVE_AND_ISLAND_FALLBACK_NOTICE
        } else {
            NATIVE_FALLBACK_NOTICE
        }
    }

    pub fn look_path(&self) -> &Path {
        &self.look_path
    }

    /// The look to draw with, while the island is on screen in the bar.
    pub fn active(&self) -> Option<&Look> {
        if self.preview || (self.phase == Phase::Ready && self.presented) { self.look.as_deref() } else { None }
    }

    /// Classify the current native supervisor's terminal report before the phase is changed.
    /// Only actual failure should restart the ordinary island; a clean Quit leaves both off.
    fn native_report(&mut self, run: u64, report: Report) -> bool {
        if run != self.run || !self.native_requested {
            return false;
        }
        match report {
            Report::GaveUp(_) => {
                self.native_failed = true;
                true
            }
            Report::Quit => {
                self.native_requested = false;
                self.native_quit = true;
                false
            }
            _ => false,
        }
    }

    /// A supervisor's report: whether the island is ready now when it was not (or the other way round), and the
    /// reason when it gave up. Only the current run's reports count.
    fn note(&mut self, run: u64, report: Report) -> (bool, Option<Reason>) {
        if run != self.run {
            return (false, None);
        }
        let was = self.phase == Phase::Ready;
        self.phase = self.phase.after(report);
        let gave_up = if let Report::GaveUp(reason) = report { Some(reason) } else { None };
        (was != (self.phase == Phase::Ready), gave_up)
    }
}

pub fn active(cx: &App) -> Option<Arc<Look>> {
    cx.try_global::<PerchGlobal>().and_then(|g| g.active().is_some().then(|| g.look.clone()).flatten())
}

pub fn dock_look(cx: &App) -> Option<Dock> {
    cx.try_global::<PerchGlobal>()?.look.as_ref().map(|look| look.dock)
}

const NATIVE_COEXISTENCE_NOTICE: &str = "Close the separately running PixelPerch before using Helios's native dock preview. Toggle Preview off and on to retry.";
const NATIVE_FALLBACK_NOTICE: &str =
    "PixelPerch native dock unavailable; the Helios dock is restored. Toggle Preview off and on to retry.";
const NATIVE_AND_ISLAND_FALLBACK_NOTICE: &str = "PixelPerch native dock and ordinary island unavailable; the Helios dock and clock are restored. Toggle Preview off and on to retry.";

/// What the supervisor and the look file's watcher report to the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The supervisor of start number `run` reports.
    Island {
        run: u64,
        report: Report,
    },
    Look,
    /// Host creation itself failed, before any supervisor could send a report.
    NativeStartFailed {
        run: u64,
    },
    NativeBlockedByStandalone {
        run: u64,
    },
    /// The child no longer has a native presentation surface (or has exited).
    NativeDockGone,
}

/// Starts or stops the island. Stopping ends its process (through the job object).
pub fn set_enabled(on: bool, cx: &mut App) {
    let global = cx.global_mut::<PerchGlobal>();
    let (dir, reserved, events) = (global.data_dir.clone(), global.reserved.clone(), global.events.clone());
    let (changed, failed) =
        global.enable(on, |run, after, native| Host::start(&dir, &reserved, run, events.clone(), after, native));
    if failed {
        // Use the ordinary event path for notices; no unrelated store update or layout sync is required.
        let _ = global.events.unbounded_send(Event::NativeStartFailed { run: global.run });
    }
    if changed || (failed && matches!(global.phase, Phase::Fallback(_))) {
        crate::views::recompose_theme(cx);
    }
}

/// Only the Store requests this mode; it has to confirm its own guard first.
pub fn set_native_dock(wanted: bool, cx: &mut App) {
    if !cx.has_global::<PerchGlobal>() {
        return;
    }
    let global = cx.global::<PerchGlobal>();
    let wanted = wanted && !global.native_failed && !global.native_quit;
    // Do not put a second native taskbar surface beside a separately installed PixelPerch.
    // Check once at the opt-in boundary; never stop or reconfigure somebody else's process.
    if wanted && !global.native_requested && separate_copy_running() {
        let global = cx.global_mut::<PerchGlobal>();
        let event = global.reject_standalone();
        eprintln!("helios-gpui-shell: {NATIVE_COEXISTENCE_NOTICE}");
        let _ = global.events.unbounded_send(event);
        return;
    }
    if global.native_requested == wanted {
        return;
    }
    let enabled = {
        let global = cx.global_mut::<PerchGlobal>();
        global.native_requested = wanted;
        global.toggle(false, |_, _| unreachable!());
        global.enabled
    };
    // Keep the last bar geometry through a backend handover. Resetting it between Ready events
    // would release the guard, which would stop the native dock, triggering another guard cycle.
    set_enabled(enabled, cx);
}

pub fn retry_native_dock(cx: &mut App) {
    if cx.has_global::<PerchGlobal>() {
        let global = cx.global_mut::<PerchGlobal>();
        global.native_failed = false;
        global.native_quit = false;
    }
}

/// The fallback dock is removed for the current supervised, live native window.
/// During its bounded graceful stop, do not draw a competing dock until the
/// supervisor observes process exit. This is separate from the requested backend.
/// A hidden native window (e.g. intentional fullscreen suppression) is not a failure.
pub fn native_dock_active(cx: &App) -> bool {
    cx.try_global::<PerchGlobal>().is_some_and(|global| {
        global.presented
            && (global.ending.iter().any(|ending| ending.completion.native_stopping())
                || (global.native_requested
                    && global.phase == Phase::Ready
                    && global.host.as_ref().is_some_and(|host| {
                        host.native_dock
                            && native_window_valid(
                                host.pid.load(Ordering::Acquire),
                                host.dock_hwnd.load(Ordering::Acquire),
                            )
                    })))
    })
}

/// Guard is no longer confirmed; do not allow a native surface to compete with
/// Explorer while it is being restored. This includes any earlier graceful stop.
pub fn guard_released(cx: &mut App) {
    let Some(global) = cx.try_global::<PerchGlobal>() else { return };
    let mut changed = false;
    if let Some(host) = global.host.as_ref().filter(|host| host.native_dock) {
        changed |= host.end_now();
    }
    for ending in global.ending.iter().filter(|ending| ending.native_dock) {
        ending.job.terminate();
        changed |= ending.completion.clear_native_stopping();
    }
    // Guard loss can happen after the requested backend is already GPUI,
    // so the normal backend switch may not touch the global again.
    if changed {
        let _ = cx.global_mut::<PerchGlobal>();
    }
}

/// The shell is quitting: the island quits too, as its own Quit does (it takes its tray icon away and keeps its
/// files), and is ended by the job if it takes longer than a moment. Islands still ending from a stop end now.
pub fn shutdown(cx: &mut App) {
    if !cx.has_global::<PerchGlobal>() {
        return;
    }
    let global = cx.global_mut::<PerchGlobal>();
    for ending in global.ending.drain(..) {
        ending.job.terminate();
    }
    let Some(host) = global.host.take() else { return };
    host.stop.store(true, Ordering::SeqCst);
    host.dock_hwnd.store(0, Ordering::Release);
    Host::end(&*host.platform, &host.job, host.pid.swap(0, Ordering::SeqCst), stop_wait(host.native_dock, EXIT_WAIT));
}

/// Applies what the supervisor or the look file's watcher reported; the theme follows. When the island was given
/// up, says so for the shell's notice line.
pub fn apply(event: Event, cx: &mut App) -> Option<&'static str> {
    // GPUI's global_mut notifies PerchGlobal observers even when Phase remains Ready.
    // HomeView, Dock and TopBar invalidate on this event, including a replacement dock HWND.
    let global = cx.global_mut::<PerchGlobal>();
    let mut restart_ordinary = false;
    let (changed, mut notice) = match event {
        Event::Island { run, report } => {
            let before = global.phase;
            restart_ordinary = global.native_report(run, report);
            let (changed, gave_up) = global.note(run, report);
            if run == global.run && before != global.phase {
                eprintln!("helios-gpui-shell: PixelPerch island: {:?}.", global.phase);
            }
            (changed, if restart_ordinary { None } else { gave_up.map(Reason::notice) })
        }
        Event::NativeStartFailed { run } => (false, (run == global.run).then(|| global.native_fallback_notice())),
        Event::NativeBlockedByStandalone { run } => (false, global.coexistence_notice(run)),
        Event::NativeDockGone => (false, None),
        Event::Look => {
            // A broken or half-written file keeps the last good look.
            let changed = read_look(&global.look_path).map(Arc::new).is_some_and(|look| {
                if global.look.as_ref() == Some(&look) {
                    return false;
                }
                global.look = Some(look);
                true
            });
            (changed, None)
        }
    };
    if restart_ordinary {
        // The native child has failed; restore the ordinary island once, with the
        // session latch preventing a guard/theme change from re-enabling native mode.
        set_native_dock(false, cx);
        notice = Some(cx.global::<PerchGlobal>().native_fallback_notice());
    }
    if changed || restart_ordinary {
        crate::views::recompose_theme(cx);
    }
    notice
}

/// The shell went to a window or back to the whole screen.
pub fn set_presented(presented: bool, cx: &mut App) {
    if std::mem::replace(&mut cx.global_mut::<PerchGlobal>().presented, presented) != presented {
        crate::views::recompose_theme(cx);
    }
}

/// What the Quick Access notice adds when a PixelPerch of its own is running.
pub const SEPARATE_COPY_HINT: &str =
    " A PixelPerch installed on its own is running and may hold it: set its search key to Off in its Settings.";

/// A process that is a PixelPerch Helios did not start.
fn is_separate_copy(exe: &str, parent: u32, shell: u32) -> bool {
    exe.eq_ignore_ascii_case(EXE) && parent != shell
}

/// Whether a PixelPerch that is not the island's is running (one installed on its own). A system-wide shortcut cannot
/// be shared with it, and its search key is Alt+Space unless changed, so Helios's Quick Access is often what it holds.
pub fn separate_copy_running() -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    let shell = std::process::id();
    // SAFETY: a process snapshot walked with a correctly sized entry; the handle is closed.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = false;
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more && !found {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            found =
                is_separate_copy(&String::from_utf16_lossy(&entry.szExeFile[..len]), entry.th32ParentProcessID, shell);
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

/// The chords Helios owns, for the island's `HELIOS_RESERVED_KEYS`: Quick Access as configured (Alt+Space unless the
/// user chose another), the shell's own shortcuts, the in-window fallbacks and the tiler's. `modifiers:key` in hex
/// (what `RegisterHotKey` takes), comma separated. The island does not register these, whatever its saved settings say.
pub fn reserved_keys(quick_access: &str) -> String {
    use crate::hotkey;
    let mut chords: Vec<(u32, u32)> = Vec::new();
    let mut add = |modifiers: u32, vk: u32| {
        if !chords.contains(&(modifiers, vk)) {
            chords.push((modifiers, vk));
        }
    };
    let specs = std::iter::once(quick_access).chain(hotkey::SHELL_BINDINGS.iter().map(|&(spec, _)| spec)).chain([
        hotkey::LOCAL_FALLBACK,
        hotkey::ALT_LOCAL_FALLBACK,
        "alt-tab",
        "alt-shift-tab",
    ]);
    for key in specs.filter_map(|spec| hotkey::parse(spec).ok()) {
        add(key.modifiers, key.vk);
    }
    for key in [crate::winkey::VK_LWIN, crate::winkey::VK_RWIN] {
        add(0, key);
    }
    for digit in 0x31..=0x39 {
        add(hotkey::MOD_WIN, digit);
        add(hotkey::MOD_WIN | hotkey::MOD_CONTROL, digit);
    }
    for (modifiers, vk, ..) in crate::tiler_win32::shortcuts() {
        add(modifiers, vk);
    }
    chords.iter().map(|(modifiers, vk)| format!("{modifiers:x}:{vk:x}")).collect::<Vec<_>>().join(",")
}

/// `pixelperch.exe` beside the shell, unless `HELIOS_PIXELPERCH=off` (or a path to use instead).
fn exe_path() -> Option<PathBuf> {
    match std::env::var_os("HELIOS_PIXELPERCH") {
        Some(v) if v.eq_ignore_ascii_case("off") => None,
        Some(v) if !v.is_empty() => Some(PathBuf::from(v)).filter(|p| p.is_file()),
        _ => {
            let exe = std::env::current_exe().ok()?.with_file_name(EXE);
            exe.is_file().then_some(exe)
        }
    }
}

/// The first `config.toml`: what Helios wants from the island. Written only when there is none, so the user's own
/// choices in PixelPerch's Settings stay.
pub const FIRST_CONFIG: &str = "\
# PixelPerch as Helios's dynamic island. Helios starts and stops it, and draws its bar and dock in the island's
# colours: change the theme or the shapes here or in PixelPerch's Settings, and Helios follows.
[general]
start_with_windows = false
updates = false
follow = \"primary\"

[island]
shape = \"floating\"
dodge = \"off\"
top_offset = 8.0

[taskbar]
# Helios has its own dock; it takes this one's shape and gap.
enabled = false
shape = \"island\"
";

fn seed_config(dir: &Path) {
    let path = dir.join("config.toml");
    if !path.exists() {
        let _ = std::fs::write(path, FIRST_CONFIG);
    }
}

/// What the supervisor asks of Windows and of the island. Tests give it stand-ins.
trait Platform: Send + Sync {
    /// Starts the island's process inside `job`, so it is never outside it; an error and no process when Windows
    /// refuses.
    fn start(&self, launch: &Launch, job: &Job) -> std::io::Result<Proc>;
    /// Asks process `pid` to quit as its own Quit does; false when it cannot be asked (it has no window yet).
    fn quit(&self, pid: u32) -> bool;
    /// The island of process `pid` is up: its window exists and it has written its look since `since`. A window or a
    /// look file left by an earlier instance does not count.
    fn ready(&self, pid: u32, dir: &Path, since: SystemTime) -> bool;
    /// Its window still exists.
    fn window_up(&self, pid: u32) -> bool;
    fn dock_ready(&self, _pid: u32, _dir: &Path, _since: SystemTime) -> Option<isize> {
        None
    }
    /// Fail closed by default: only a real observation of no dock surfaces can
    /// allow extra time for the process to finish cleanly.
    fn native_surface_up(&self, _pid: u32) -> bool {
        true
    }
}

struct Live;

impl Platform for Live {
    fn start(&self, launch: &Launch, job: &Job) -> std::io::Result<Proc> {
        spawn_in_job(launch, job)
    }

    fn quit(&self, pid: u32) -> bool {
        post_quit(pid)
    }

    fn ready(&self, pid: u32, dir: &Path, since: SystemTime) -> bool {
        let written = std::fs::metadata(dir.join(LOOK_FILE)).and_then(|meta| meta.modified()).ok();
        look_is_new(written, since) && overlay_of(pid).is_some()
    }

    fn window_up(&self, pid: u32) -> bool {
        overlay_of(pid).is_some()
    }

    fn dock_ready(&self, pid: u32, dir: &Path, since: SystemTime) -> Option<isize> {
        let path = dir.join("helios-dock-ready.json");
        let written = std::fs::metadata(&path).ok()?.modified().ok()?;
        if !look_is_new(Some(written), since) {
            return None;
        }
        let hwnd = ready_dock_marker(&std::fs::read_to_string(path).ok()?, pid)?;
        native_window_valid(pid, hwnd).then_some(hwnd)
    }

    fn native_surface_up(&self, pid: u32) -> bool {
        use windows::core::w;
        [w!("PixelPerchBar"), w!("PixelPerchFlyout"), w!("PixelPerchPeek"), w!("PixelPerchTip")]
            .into_iter()
            .any(|class| owned_window_of(pid, class).is_some())
    }
}

#[derive(Deserialize)]
struct DockReady {
    version: u32,
    pid: u32,
    hwnd: isize,
}

fn ready_dock_marker(text: &str, pid: u32) -> Option<isize> {
    let marker: DockReady = serde_json::from_str(text).ok()?;
    (marker.version == 1 && pid != 0 && marker.pid == pid && marker.hwnd != 0).then_some(marker.hwnd)
}

fn native_window_valid(pid: u32, window: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId};
    if pid == 0 || window == 0 {
        return false;
    }
    let hwnd = HWND(window as _);
    let mut owner = 0;
    let mut name = [0u16; 64];
    // SAFETY: HWND is a borrowed identifier; these queries fail for a destroyed window.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut owner)) != 0 && owner == pid && {
            let len = GetClassNameW(hwnd, &mut name);
            len > 0 && String::from_utf16_lossy(&name[..len as usize]) == "PixelPerchBar"
        }
    }
}

/// A look file written at or after `since` is this instance's own.
fn look_is_new(written: Option<SystemTime>, since: SystemTime) -> bool {
    written.is_some_and(|written| written >= since)
}

/// Display reconfiguration may remove the marker and replace its HWND while the child remains alive.
/// A missing or invalid marker is tolerated only for a short, bounded transition.
const NATIVE_RECONFIGURE_GRACE: Duration = Duration::from_secs(1);
/// A normal Quit can destroy all dock windows before its remaining cleanup
/// exits the process. Allow a short extra wait only while those surfaces are gone.
const NATIVE_EXIT_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq, Eq)]
enum NativeHealth {
    /// This HWND was just validated from the child's marker; the second value indicates recovery.
    Ready(isize, bool),
    Waiting,
    Exiting,
    Lost,
}

fn native_health(
    now: Instant,
    validated: Option<isize>,
    missing_since: &mut Option<Instant>,
    surface_up: impl FnOnce() -> bool,
) -> NativeHealth {
    if let Some(hwnd) = validated {
        return NativeHealth::Ready(hwnd, missing_since.take().is_some());
    }
    let elapsed = now.saturating_duration_since(*missing_since.get_or_insert(now));
    if elapsed < NATIVE_RECONFIGURE_GRACE {
        NativeHealth::Waiting
    } else if elapsed < NATIVE_RECONFIGURE_GRACE + NATIVE_EXIT_GRACE && !surface_up() {
        NativeHealth::Exiting
    } else {
        NativeHealth::Lost
    }
}

/// How long things may take. The island is looked for only while it starts (every `ready_step` for up to
/// `ready_within`); once up, its window is checked every `health_every` and the supervisor sleeps in between.
#[derive(Clone, Copy)]
struct Timing {
    ready_within: Duration,
    ready_step: Duration,
    health_every: Duration,
    /// One step of the wait before a restart: 1, 2, 4... steps.
    unit: Duration,
    /// How long an island switched off may take to quit before its job ends it.
    quit_wait: Duration,
    /// How long a start waits for the islands switched off before it to end, before it ends them.
    previous_wait: Duration,
}

impl Timing {
    const LIVE: Timing = Timing {
        ready_within: Duration::from_secs(10),
        ready_step: Duration::from_millis(100),
        health_every: Duration::from_secs(20),
        unit: Duration::from_secs(1),
        quit_wait: QUIT_WAIT,
        previous_wait: PREVIOUS_WAIT,
    };
}

/// What to start, and where.
struct Launch {
    exe: PathBuf,
    args: Vec<String>,
    /// `PIXELPERCH_DATA_DIR`.
    dir: PathBuf,
    /// `HELIOS_RESERVED_KEYS`.
    reserved: String,
    native_dock: bool,
}

/// How one process ran.
struct Outcome {
    ran: Duration,
    /// Its island was up at some point.
    became_ready: bool,
    /// It was ended for not showing its island in time.
    stuck: bool,
    /// It exited with code 0.
    clean_exit: bool,
}

impl Outcome {
    fn user_quit(&self) -> bool {
        self.became_ready && !self.stuck && self.clean_exit && self.ran >= QUIT_AFTER
    }

    fn native_report(&self) -> Report {
        if self.user_quit() { Report::Quit } else { Report::GaveUp(Reason::NotReady) }
    }
}

/// What the supervisor does next.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// The user's Quit.
    Quit,
    /// Start again after this many backoff steps.
    Retry(u32),
    GiveUp(Reason),
}

/// The attempts so far, which decide between another start and the clock.
#[derive(Default)]
struct Tally {
    /// Runs that ended after their island was up, in a row (a long run starts the count again).
    restarts: u32,
    /// Runs in a row that never showed their island: it was stuck, or crashed while it started.
    unready: u32,
}

impl Tally {
    fn after(&mut self, outcome: &Outcome) -> Next {
        if outcome.became_ready {
            self.unready = 0;
            if outcome.user_quit() {
                return Next::Quit;
            }
            self.restarts = if outcome.ran >= Duration::from_secs(120) { 1 } else { self.restarts + 1 };
            if self.restarts > MAX_RESTARTS {
                return Next::GiveUp(Reason::KeepsEnding);
            }
            // 1, 2, 4, 8, 16 steps.
            return Next::Retry(1 << (self.restarts - 1).min(4));
        }
        // An exit with code 0 that early is another copy holding the single instance (or a quick off and on).
        self.unready += 1;
        if self.unready >= MAX_UNREADY {
            return Next::GiveUp(if outcome.stuck { Reason::NotReady } else { Reason::KeepsEnding });
        }
        Next::Retry(1 << (self.unready - 1))
    }
}

/// How one start ended.
enum Run {
    Ended(Outcome),
    /// The island was switched off or the shell is quitting.
    Stopped,
    Failed(Reason),
}

/// One island's process, over and over until it is stopped or given up.
struct Supervisor {
    launch: Launch,
    platform: Arc<dyn Platform>,
    timing: Timing,
    job: Arc<Job>,
    stop: Arc<AtomicBool>,
    /// The running process, 0 between runs.
    pid: Arc<AtomicU32>,
    dock_hwnd: Arc<AtomicIsize>,
    run: u64,
    events: UnboundedSender<Event>,
    /// The islands switched off before this one, which may still be ending.
    after: Vec<Ending>,
}

impl Supervisor {
    fn report(&self, report: Report) {
        let _ = self.events.unbounded_send(Event::Island { run: self.run, report });
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn supervise(&self) {
        // Switched off and on at once: the old process holds PixelPerch's single-instance name until it is gone, and
        // two islands must never run side by side.
        if !self.previous_gone() {
            if !self.stopping() {
                eprintln!("helios-gpui-shell: the previous PixelPerch did not end; the bar keeps its clock.");
                self.report(Report::GaveUp(Reason::StillEnding));
            }
            return;
        }
        let mut tally = Tally::default();
        while !self.stopping() {
            let outcome = match self.once() {
                Run::Ended(outcome) => outcome,
                Run::Stopped => return,
                Run::Failed(reason) => return self.report(Report::GaveUp(reason)),
            };
            if self.launch.native_dock {
                // Classify Quit before asking the UI to fall back. The GPUI dock is the safe fallback;
                // do not repeatedly flash a failing native dock.
                return self.report(outcome.native_report());
            }
            match tally.after(&outcome) {
                Next::Quit => return self.report(Report::Quit),
                Next::GiveUp(reason) => {
                    eprintln!("helios-gpui-shell: PixelPerch is given up ({reason:?}); the bar keeps its clock.");
                    return self.report(Report::GaveUp(reason));
                }
                Next::Retry(steps) => self.pause(self.timing.unit * steps),
            }
        }
    }

    /// Waits until the islands switched off before this one are gone (their supervisors done, their jobs empty). They
    /// were asked to quit; after `previous_wait` they are ended, and given a moment more. False when this one is
    /// stopped meanwhile, or one would not end.
    fn previous_gone(&self) -> bool {
        let mut until = Instant::now() + self.timing.previous_wait;
        let mut ended = false;
        loop {
            if self.after.iter().all(Ending::gone) {
                return true;
            }
            if self.stopping() {
                return false;
            }
            if Instant::now() >= until {
                if ended {
                    return false;
                }
                for ending in &self.after {
                    ending.job.terminate();
                }
                (ended, until) = (true, Instant::now() + STUCK_QUIT_WAIT);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits, in short steps so that a stop is noticed.
    fn pause(&self, total: Duration) {
        let until = Instant::now() + total;
        while !self.stopping() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(200)));
        }
    }

    /// Starts the process and watches it until it ends.
    fn once(&self) -> Run {
        let started = Instant::now();
        let since = SystemTime::now();
        // A job no start has been ended in: the one from the previous try had `terminate` called on it.
        if !self.job.renew() {
            eprintln!("helios-gpui-shell: no job object for PixelPerch; the bar keeps its clock.");
            return Run::Failed(Reason::NotTied);
        }
        if self.stopping() {
            return Run::Stopped;
        }
        // Created inside the job, or not at all: a process outside it could outlive a shell crash.
        let child = match self.platform.start(&self.launch, &self.job) {
            Ok(child) => child,
            Err(error) => {
                let missing = is_launch_failure(&error);
                eprintln!(
                    "helios-gpui-shell: {} was not started{} ({error}); the bar keeps its clock.",
                    self.launch.exe.display(),
                    if missing { "" } else { " inside the shell's job" },
                );
                return Run::Failed(if missing { Reason::Missing } else { Reason::NotTied });
            }
        };
        let id = child.id();
        self.pid.store(id, Ordering::SeqCst);
        // Stopped while it started: the job may have been ended before this process was in it.
        if self.stopping() {
            child.end();
            let _ = ACTION_PID.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
            self.pid.store(0, Ordering::SeqCst);
            return Run::Stopped;
        }
        let (mut ready, mut was_ready, mut stuck) = (false, false, false);
        let mut deadline = started + self.timing.ready_within;
        let mut next_check = started;
        let mut native_missing_since = None;
        let health_every = if self.launch.native_dock { Duration::from_millis(200) } else { self.timing.health_every };
        let status = loop {
            // Not ready: look every step, until the deadline. Ready: sleep until the next check of its window.
            let wait = if ready && !self.stopping() {
                next_check.saturating_duration_since(Instant::now())
            } else {
                self.timing.ready_step
            };
            if let Some(code) = child.wait(wait) {
                break Some(code);
            }
            if self.stopping() {
                continue;
            }
            let now = Instant::now();
            if !ready {
                let native_ready = if self.launch.native_dock {
                    self.platform.dock_ready(id, &self.launch.dir, since)
                } else {
                    Some(0)
                };
                if self.platform.ready(id, &self.launch.dir, since)
                    && let Some(hwnd) = native_ready
                {
                    self.dock_hwnd.store(hwnd, Ordering::Release);
                    (ready, was_ready) = (true, true);
                    next_check = now + health_every;
                    ACTION_PID.store(id, Ordering::Release);
                    self.report(Report::Ready);
                } else if now >= deadline {
                    // Stuck, or its island went away and did not come back: ask it to quit, then end it.
                    stuck = true;
                    if self.launch.native_dock {
                        self.job.terminate();
                    } else {
                        Host::end(&*self.platform, &self.job, id, STUCK_QUIT_WAIT);
                    }
                    break child.wait(Duration::MAX);
                }
            } else if now >= next_check {
                if self.launch.native_dock {
                    let validated = if self.platform.window_up(id) {
                        self.platform.dock_ready(id, &self.launch.dir, since)
                    } else {
                        None
                    };
                    // Always read the marker: a failed paint can invalidate readiness
                    // while the cached HWND and class still exist.
                    match native_health(now, validated, &mut native_missing_since, || {
                        self.platform.native_surface_up(id)
                    }) {
                        NativeHealth::Ready(hwnd, recovered) => {
                            let old = self.dock_hwnd.swap(hwnd, Ordering::AcqRel);
                            if old != hwnd || recovered {
                                self.report(Report::Ready);
                            }
                        }
                        NativeHealth::Waiting => {}
                        NativeHealth::Exiting => {
                            // Return presentation to GPUI while a surface-free child
                            // finishes its bounded cleanup. No unvalidated dock may
                            // use this additional process-exit grace.
                            if self.dock_hwnd.swap(0, Ordering::AcqRel) != 0 {
                                let _ = self.events.unbounded_send(Event::NativeDockGone);
                            }
                        }
                        NativeHealth::Lost => {
                            // Terminate before fallback so an unconfirmed native surface cannot linger.
                            stuck = true;
                            self.job.terminate();
                            break child.wait(Duration::MAX);
                        }
                    }
                    next_check = now + health_every;
                } else if self.platform.window_up(id) {
                    next_check = now + health_every;
                } else {
                    // Gone while the process lives: the clock is back and it has the start's time to return.
                    ready = false;
                    let _ = ACTION_PID.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
                    deadline = now + self.timing.ready_within;
                    self.report(Report::Down);
                }
            }
        };
        let _ = ACTION_PID.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
        self.pid.store(0, Ordering::SeqCst);
        self.dock_hwnd.store(0, Ordering::Release);
        // Native runs are never retried. Sending Down before their terminal reason would race
        // the UI into starting an ordinary island even on the user's Quit.
        if !self.launch.native_dock {
            self.report(Report::Down);
        }
        if self.stopping() {
            return Run::Stopped;
        }
        Run::Ended(Outcome { ran: started.elapsed(), became_ready: was_ready, stuck, clean_exit: status == Some(0) })
    }
}

/// A process the shell started, by its handle (closed when this is dropped).
struct Proc {
    handle: isize,
    id: u32,
}

impl Proc {
    fn id(&self) -> u32 {
        self.id
    }

    fn handle(&self) -> windows::Win32::Foundation::HANDLE {
        windows::Win32::Foundation::HANDLE(self.handle as _)
    }

    /// Waits up to `wait` for it to end: its exit code when it has.
    fn wait(&self, wait: Duration) -> Option<u32> {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        let millis = wait.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        let mut code = 0;
        // SAFETY: the handle is open while `self` lives.
        unsafe {
            if WaitForSingleObject(self.handle(), millis) != WAIT_OBJECT_0 {
                return None;
            }
            GetExitCodeProcess(self.handle(), &mut code).ok()?;
        }
        Some(code)
    }

    /// Ends it now and waits for it, so none is left.
    fn end(&self) {
        // SAFETY: the handle is open while `self` lives.
        let _ = unsafe { windows::Win32::System::Threading::TerminateProcess(self.handle(), 1) };
        self.wait(Duration::MAX);
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateProcessW and is closed once.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.handle()) };
    }
}

/// Whether `error` says the program itself would not start (missing, not an executable, blocked by policy), as
/// opposed to Windows refusing to create it inside the job. Only the latter is `Reason::NotTied`.
fn is_launch_failure(error: &std::io::Error) -> bool {
    // 2 file not found, 3 path not found, 193 bad exe format, 216 wrong machine type, 1260 blocked by group policy,
    // 4551 blocked by an application control policy.
    matches!(error.raw_os_error(), Some(2 | 3 | 193 | 216 | 1260 | 4551))
}

/// `launch` as one command line, quoted as the C runtime splits it again.
fn command_line(launch: &Launch) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut line = Vec::new();
    let args = std::iter::once(launch.exe.as_os_str()).chain(launch.args.iter().map(std::ffi::OsStr::new));
    for (i, arg) in args.enumerate() {
        if i > 0 {
            line.push(u16::from(b' '));
        }
        let arg: Vec<u16> = arg.encode_wide().collect();
        let plain = !arg.is_empty() && !arg.iter().any(|&c| c == 0x20 || c == 0x09 || c == 0x22);
        if plain {
            line.extend(arg);
            continue;
        }
        line.push(0x22);
        let mut backslashes = 0;
        for c in arg {
            if c == 0x5C {
                backslashes += 1;
            } else {
                // Backslashes before a quote are doubled, and the quote escaped.
                if c == 0x22 {
                    line.extend(std::iter::repeat_n(0x5C, backslashes + 1));
                }
                backslashes = 0;
            }
            line.push(c);
        }
        // Backslashes before the closing quote are doubled.
        line.extend(std::iter::repeat_n(0x5C, backslashes));
        line.push(0x22);
    }
    line.push(0);
    line
}

/// The shell's environment with `extra` set, as a sorted Unicode environment block.
fn environment(extra: &[(&str, &std::ffi::OsStr)]) -> Vec<u16> {
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;
    // Names are case-insensitive in Windows; the block is sorted by them.
    let mut vars: BTreeMap<String, (OsString, OsString)> =
        std::env::vars_os().map(|(name, value)| (name.to_string_lossy().to_uppercase(), (name, value))).collect();
    for (name, value) in extra {
        vars.insert(name.to_uppercase(), ((*name).into(), (*value).into()));
    }
    let mut block = Vec::new();
    for (name, value) in vars.values() {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

/// Starts `launch` inside `job` with `PROC_THREAD_ATTRIBUTE_JOB_LIST`: Windows puts the process in the job as it
/// creates it, so there is no moment in which a shell crash could leave it outside (and running). When Windows
/// refuses, no process exists and the error says why.
fn spawn_in_job(launch: &Launch, job: &Job) -> std::io::Result<Proc> {
    job.with(|handle| spawn_with_job_handle(launch, handle))
}

fn spawn_with_job_handle(launch: &Launch, job: windows::Win32::Foundation::HANDLE) -> std::io::Result<Proc> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION, STARTUPINFOEXW, UpdateProcThreadAttribute,
    };
    let shell = std::process::id().to_string();
    let env = environment(&[
        ("PIXELPERCH_DATA_DIR", launch.dir.as_os_str()),
        ("HELIOS_SHELL_PID", shell.as_ref()),
        ("HELIOS_RESERVED_KEYS", launch.reserved.as_ref()),
        ("HELIOS_NATIVE_DOCK", if launch.native_dock { "1".as_ref() } else { "0".as_ref() }),
    ]);
    let mut line = command_line(launch);
    let jobs = [job];
    // SAFETY: the attribute list is sized as Windows asks, lives (with `jobs`, which it points to) until
    // CreateProcessW has returned, and is deleted once; the handles CreateProcessW returns are closed or owned.
    unsafe {
        let mut size = 0;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
        // usize-aligned storage for the opaque list.
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), 1, None, &mut size)?;
        let created = UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            Some(jobs.as_ptr().cast()),
            size_of_val(&jobs),
            None,
            None,
        )
        .and_then(|()| {
            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = list;
            let mut info = PROCESS_INFORMATION::default();
            CreateProcessW(
                None,
                Some(windows::core::PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
                Some(env.as_ptr().cast()),
                None,
                &startup.StartupInfo,
                &mut info,
            )
            .map(|()| info)
        });
        DeleteProcThreadAttributeList(list);
        let info = created.map_err(|error| std::io::Error::from_raw_os_error(error.code().0 & 0xFFFF))?;
        let _ = CloseHandle(info.hThread);
        Ok(Proc { handle: info.hProcess.0 as isize, id: info.dwProcessId })
    }
}

/// A single atomic lifecycle: a completed supervisor can never be marked as
/// stopping again, even if it exits concurrently with the UI backend switch.
struct Completion(AtomicU8);

impl Completion {
    const RUNNING: u8 = 0;
    const NATIVE_STOPPING: u8 = 1;
    const DONE: u8 = 2;

    fn new() -> Self {
        Self(AtomicU8::new(Self::RUNNING))
    }

    fn mark_native_stopping(&self) {
        let _ = self.0.compare_exchange(Self::RUNNING, Self::NATIVE_STOPPING, Ordering::AcqRel, Ordering::Acquire);
    }

    fn native_stopping(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::NATIVE_STOPPING
    }

    fn clear_native_stopping(&self) -> bool {
        self.0.compare_exchange(Self::NATIVE_STOPPING, Self::RUNNING, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Reports whether presentation consumers need waking after the old
    /// process has exited. The Done state prevents stale marks.
    fn finish(&self) -> bool {
        self.0.swap(Self::DONE, Ordering::AcqRel) == Self::NATIVE_STOPPING
    }

    fn done(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::DONE
    }
}

/// An island that was switched off: its job, and whether its supervisor thread has finished (which happens only after
/// its process has ended or been given up on).
#[derive(Clone)]
struct Ending {
    job: Arc<Job>,
    completion: Arc<Completion>,
    native_dock: bool,
}

impl Ending {
    /// Its supervisor is done and nothing is left in its job.
    fn gone(&self) -> bool {
        self.completion.done() && self.job.idle()
    }
}

/// The running island: the job object its process is in, shared with the supervisor so the handle stays open while
/// either uses it, and the supervisor's stop flag.
struct Host {
    stop: Arc<AtomicBool>,
    job: Arc<Job>,
    /// The running process, 0 between runs.
    pid: Arc<AtomicU32>,
    dock_hwnd: Arc<AtomicIsize>,
    native_dock: bool,
    /// Also records native presentation ownership during its bounded stop.
    completion: Arc<Completion>,
    platform: Arc<dyn Platform>,
    quit_wait: Duration,
}

impl Host {
    fn start(
        data_dir: &Path,
        reserved: &str,
        run: u64,
        events: UnboundedSender<Event>,
        after: Vec<Ending>,
        native_dock: bool,
    ) -> Result<Self, Reason> {
        let exe = exe_path().ok_or(Reason::Missing)?;
        let dir = data_dir.join(FOLDER);
        std::fs::create_dir_all(&dir).map_err(|_| Reason::Missing)?;
        seed_config(&dir);
        let launch = Launch { exe, args: Vec::new(), dir, reserved: reserved.to_string(), native_dock };
        Self::spawn(launch, Arc::new(Live), Timing::LIVE, run, events, after).ok_or(Reason::Missing)
    }

    fn spawn(
        launch: Launch,
        platform: Arc<dyn Platform>,
        timing: Timing,
        run: u64,
        events: UnboundedSender<Event>,
        after: Vec<Ending>,
    ) -> Option<Self> {
        let supervisor = Supervisor {
            launch,
            platform,
            timing,
            job: Arc::new(Job::new()?),
            stop: Arc::new(AtomicBool::new(false)),
            pid: Arc::new(AtomicU32::new(0)),
            dock_hwnd: Arc::new(AtomicIsize::new(0)),
            run,
            events,
            after,
        };
        let host = Self {
            stop: supervisor.stop.clone(),
            job: supervisor.job.clone(),
            pid: supervisor.pid.clone(),
            dock_hwnd: supervisor.dock_hwnd.clone(),
            native_dock: supervisor.launch.native_dock,
            completion: Arc::new(Completion::new()),
            platform: supervisor.platform.clone(),
            quit_wait: timing.quit_wait,
        };
        /// Says the supervisor is done however it returns: its process has ended by then.
        struct Done {
            completion: Arc<Completion>,
            events: UnboundedSender<Event>,
        }
        impl Drop for Done {
            fn drop(&mut self) {
                if self.completion.finish() {
                    let _ = self.events.unbounded_send(Event::NativeDockGone);
                }
            }
        }
        let done = Done { completion: host.completion.clone(), events: supervisor.events.clone() };
        std::thread::Builder::new()
            .name("helios-pixelperch".into())
            .spawn(move || {
                let _done = done;
                supervisor.supervise();
            })
            .ok()?;
        Some(host)
    }

    /// What is remembered of this island once it is switched off.
    fn ending(&self) -> Ending {
        if self.native_dock && !self.stop.load(Ordering::Acquire) {
            let pid = self.pid.load(Ordering::Acquire);
            // Do not suppress a GPUI dock that never ceded presentation when
            // the child has no native surfaces (e.g. failed startup).
            if pid != 0 && (self.dock_hwnd.load(Ordering::Acquire) != 0 || self.platform.native_surface_up(pid)) {
                self.completion.mark_native_stopping();
            }
        }
        Ending { job: self.job.clone(), completion: self.completion.clone(), native_dock: self.native_dock }
    }

    /// The guard has been released or a native surface is unsafe; do not
    /// leave a presentation backend running during Explorer recovery.
    fn end_now(&self) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        self.pid.store(0, Ordering::SeqCst);
        self.dock_hwnd.store(0, Ordering::Release);
        self.job.terminate();
        self.completion.clear_native_stopping()
    }

    /// Asks process `pid` to quit, waits up to `wait` for it, then ends whatever is left in the job.
    fn end(platform: &dyn Platform, job: &Job, pid: u32, wait: Duration) {
        if job.request_quit(platform, pid) {
            job.wait_empty(wait);
        }
        job.terminate();
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // Set before the process ends, so the supervisor sees a stop and not a crash.
        self.stop.store(true, Ordering::SeqCst);
        let pid = self.pid.swap(0, Ordering::SeqCst);
        self.dock_hwnd.store(0, Ordering::Release);
        if pid == 0 {
            self.job.terminate();
            return;
        }
        // Off the UI thread, bounded more tightly for the native presentation.
        let (job, platform, wait) =
            (self.job.clone(), self.platform.clone(), stop_wait(self.native_dock, self.quit_wait));
        let quit = std::thread::Builder::new()
            .name("helios-pixelperch-quit".into())
            .spawn(move || Host::end(&*platform, &job, pid, wait));
        if quit.is_err() {
            self.job.terminate();
        }
    }
}

// Windows can push an existing top-edge overlay below a newly registered app bar.
// PixelPerch lays out its contents relative to the monitor, including any floating gap.
fn displaced_island(left: i32, right: i32, top: i32, width: i32, bar: i32) -> bool {
    left >= 0
        && right <= width
        && right > left
        && (width - right - left).abs() <= 1
        && bar > 0
        && (1..=bar * 2).contains(&top)
}

pub fn align_with_bar(bar: i32) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, GetWindowRect, SM_CXSCREEN, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
        SetWindowPos,
    };
    // Only our child computes its hover target from the physical monitor.
    // Moving a standalone copy can leave its hover zone at the work-area origin.
    let pid = ACTION_PID.load(Ordering::Acquire);
    if pid == 0 {
        return;
    }
    let Some(hwnd) = overlay_of(pid) else { return };
    // SAFETY: the owned overlay keeps its size, activation and stacking order.
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok()
            && displaced_island(rect.left, rect.right, rect.top, GetSystemMetrics(SM_CXSCREEN), bar)
        {
            let _ = SetWindowPos(
                hwnd,
                None,
                rect.left,
                0,
                0,
                0,
                SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
            );
        }
    }
}

/// PixelPerch's window in process `pid`. A PixelPerch installed on its own has the same class: only this process's.
fn overlay_of(pid: u32) -> Option<windows::Win32::Foundation::HWND> {
    owned_window_of(pid, OVERLAY_CLASS)
}

fn owned_window_of(pid: u32, class: windows::core::PCWSTR) -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId};
    let mut after = None;
    // SAFETY: plain window queries; a window that closes meanwhile only makes a call fail.
    unsafe {
        while let Ok(hwnd) = FindWindowExW(None, after, class, None) {
            let mut owner = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut owner));
            if owner == pid {
                return Some(hwnd);
            }
            after = Some(hwnd);
        }
    }
    None
}

/// Posts PixelPerch's quit to its window in process `pid`; false when it has none (yet).
fn post_quit(pid: u32) -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    // SAFETY: as in `overlay_of`.
    overlay_of(pid).is_some_and(|hwnd| unsafe { PostMessageW(Some(hwnd), WM_APP_QUIT, WPARAM(0), LPARAM(0)) }.is_ok())
}

/// A job object that ends its processes when it is terminated, or when its last handle closes (the shell exits or
/// crashes).
struct Job(std::sync::Mutex<isize>);

impl Job {
    fn new() -> Option<Self> {
        Some(Self(std::sync::Mutex::new(Self::create()?)))
    }

    fn create() -> Option<isize> {
        use windows::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        unsafe {
            let job = CreateJobObjectW(None, windows::core::PCWSTR::null()).ok()?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if set.is_err() {
                let _ = windows::Win32::Foundation::CloseHandle(job);
                return None;
            }
            Some(job.0 as isize)
        }
    }

    /// Runs `f` with the job's handle, which stays open meanwhile (`renew` waits for it).
    fn with<R>(&self, f: impl FnOnce(windows::Win32::Foundation::HANDLE) -> R) -> R {
        let handle = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        f(windows::Win32::Foundation::HANDLE(*handle as _))
    }

    /// Puts a fresh job in place of the old one, which is closed (ending anything left in it): each start gets a job
    /// that has never been ended, not one that `terminate` was called on. False when Windows would not make one.
    fn renew(&self) -> bool {
        let Some(fresh) = Self::create() else { return false };
        let old = std::mem::replace(&mut *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner), fresh);
        // SAFETY: the handle came from CreateJobObjectW and is closed once, here.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(windows::Win32::Foundation::HANDLE(old as _)) };
        true
    }

    /// Never ask a stale PID outside the supervised job to quit. The process
    /// handle is kept open through the nonblocking quit request.
    fn request_quit(&self, platform: &dyn Platform, pid: u32) -> bool {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::JobObjects::IsProcessInJob;
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        if pid == 0 {
            return false;
        }
        self.with(|job| unsafe {
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
            let mut inside = windows::core::BOOL(0);
            let requested =
                IsProcessInJob(process, Some(job), &mut inside).is_ok() && inside.as_bool() && platform.quit(pid);
            let _ = CloseHandle(process);
            requested
        })
    }

    /// No process is left in the job (or it cannot be asked).
    fn idle(&self) -> bool {
        use windows::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation, QueryInformationJobObject,
        };
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the handle is open while `self` lives; `info` is sized for the class asked for.
        let read = self.with(|handle| unsafe {
            QueryInformationJobObject(
                Some(handle),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                None,
            )
        });
        read.is_err() || info.ActiveProcesses == 0
    }

    /// Waits up to `wait` for the job's processes to end.
    fn wait_empty(&self, wait: Duration) {
        let until = Instant::now() + wait;
        while Instant::now() < until && !self.idle() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ends the processes in the job now.
    fn terminate(&self) {
        // SAFETY: the handle is open while `self` lives.
        self.with(|handle| {
            let _ = unsafe { windows::Win32::System::JobObjects::TerminateJobObject(handle, 1) };
        });
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateJobObjectW and is closed once, by the last owner.
        let handle = *self.0.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(windows::Win32::Foundation::HANDLE(handle as _)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey;

    const SAMPLE: &str = r##"{
        "version": 1, "theme": "ocean", "glass": true,
        "fill": "#0B253BB8", "text": "#FFFFFFFF", "subtext": "#FFFFFF99", "accent": "#66CCFFFF",
        "island": { "shape": "floating", "width": 200.0, "height": 34.0, "radius": 17.0, "top": 8.0 },
        "dock": { "shape": "island", "gap": 8.0, "zoom": true }
    }"##;

    #[test]
    fn align_only_a_displaced_primary_island() {
        assert!(super::displaced_island(860, 1700, 63, 2560, 54));
        assert!(super::displaced_island(859, 1700, 54, 2560, 54));
        for (x, y) in [(860, 0), (860, 500), (3420, 63), (0, 63)] {
            assert!(!super::displaced_island(x, x + 840, y, 2560, 54));
        }
    }

    #[test]
    fn reads_the_look_pixelperch_writes() {
        let look = parse(SAMPLE).unwrap();
        assert_eq!(look.fill, Color::rgba(0x0B253BB8));
        assert_eq!(look.accent, Color::rgb(0x66CCFF));
        assert_eq!(look.island, Island { shape: Shape::Floating, width: 200., height: 34., radius: 17., top: 8. });
        assert_eq!(look.dock, Dock { notch: false, gap: 8., zoom: true });
    }

    #[test]
    fn another_version_or_a_broken_file_is_ignored() {
        assert!(parse(&SAMPLE.replace("\"version\": 1", "\"version\": 2")).is_none());
        assert!(parse("{").is_none());
        assert!(parse(&SAMPLE.replace("#66CCFFFF", "cyan")).is_none());
    }

    #[test]
    fn the_bar_ends_where_the_island_ends() {
        let mut look = parse(SAMPLE).unwrap();
        assert_eq!(bar_height(&look.island), 42.);
        assert_eq!(island_room(&look.island), 220.);
        look.island.shape = Shape::Hanging;
        assert_eq!(bar_height(&look.island), 34.);
        assert_eq!(island_room(&look.island), 244.);
        let mut metrics = Metrics::default();
        look.dock.notch = true;
        fit(&mut metrics, &look);
        assert_eq!((metrics.top_bar_height, metrics.dock_bottom_margin), (34., Metrics::default().dock_bottom_margin));
    }

    #[test]
    fn the_bar_theme_takes_the_islands_colours_and_keeps_helios_sizes() {
        let look = parse(SAMPLE).unwrap();
        let base = Theme::default();
        let bar = tint(base.clone(), &look);
        assert_eq!((bar.color.glass_base, bar.color.accent, bar.color.text_body), (look.fill, look.accent, look.text));
        assert_eq!(bar.color.hairline, Color::rgba(0xFFFFFF1A));
        assert_eq!(bar.metrics, base.metrics);
        assert_eq!(bar.color.good, base.color.good);
    }

    fn global(run: u64) -> PerchGlobal {
        let (events, _) = futures::channel::mpsc::unbounded();
        let mut global = PerchGlobal::new(Path::new("does-not-exist"), true, String::new(), events);
        global.run = run;
        global.look = parse(SAMPLE).map(Arc::new);
        global
    }

    #[test]
    fn the_island_draws_only_when_it_is_ready_in_the_full_screen_desktop() {
        let mut global = global(1);
        assert!(global.active().is_none());
        // A process that is started is not a ready island: the bar keeps its clock until the island is up.
        global.phase = Phase::Starting;
        assert!(global.active().is_none());
        global.phase = Phase::Ready;
        assert!(global.active().is_some());
        global.presented = false;
        assert!(global.active().is_none());
        global.presented = true;
        global.phase = Phase::Fallback(Reason::NotReady);
        assert!(global.active().is_none());
    }

    #[test]
    fn native_marker_must_name_current_child_and_nonzero_window() {
        assert_eq!(ready_dock_marker(r#"{"version":1,"pid":42,"hwnd":77}"#, 42), Some(77));
        assert_eq!(ready_dock_marker(r#"{"version":1,"pid":41,"hwnd":77}"#, 42), None);
        assert_eq!(ready_dock_marker(r#"{"version":2,"pid":42,"hwnd":77}"#, 42), None);
        assert_eq!(ready_dock_marker(r#"{"version":1,"pid":42,"hwnd":0}"#, 42), None);
        assert_eq!(ready_dock_marker(r#"{"version":1,"pid":0,"hwnd":77}"#, 0), None);
        assert_eq!(ready_dock_marker("partial", 42), None);
    }

    #[test]
    fn native_synchronous_failure_attempts_ordinary_once_and_reports_its_failure() {
        let mut global = global(0);
        global.native_requested = true;
        let mut attempts = Vec::new();
        let (_, failed) = global.enable(true, |_, _, native| {
            attempts.push(native);
            Err(Reason::Missing)
        });
        assert!(failed);
        assert_eq!(attempts, [true, false]);
        assert!(!global.native_requested);
        assert!(global.native_failed);
        assert_eq!(global.phase, Phase::Fallback(Reason::Missing));
        assert!(global.host.is_none());
        assert_eq!(global.native_fallback_notice(), NATIVE_AND_ISLAND_FALLBACK_NOTICE);
    }

    #[test]
    fn native_completion_keeps_presentation_until_observed_exit() {
        let completion = Completion::new();
        assert!(!completion.native_stopping());
        assert!(!completion.done());
        completion.mark_native_stopping();
        assert!(completion.native_stopping());
        assert!(completion.finish(), "completion must wake presentation consumers");
        assert!(completion.done());
        assert!(!completion.native_stopping());
        completion.mark_native_stopping();
        assert!(!completion.native_stopping(), "an already-ended host must not suppress the fallback");
        assert!(!completion.finish(), "a repeated completion cannot notify as a stopping host");
    }

    #[test]
    fn native_completion_mark_racing_exit_cannot_resurrect_stopping() {
        for _ in 0..64 {
            let completion = Completion::new();
            std::thread::scope(|scope| {
                scope.spawn(|| completion.mark_native_stopping());
                scope.spawn(|| completion.finish());
            });
            assert!(completion.done());
            assert!(!completion.native_stopping());
        }
    }

    #[test]
    fn native_completion_guard_loss_releases_presentation_immediately() {
        let completion = Completion::new();
        completion.mark_native_stopping();
        assert!(completion.clear_native_stopping());
        assert!(!completion.native_stopping());
        assert!(!completion.done());
        assert!(!completion.clear_native_stopping());
        assert!(!completion.finish(), "guard loss already notified presentation consumers");
        assert!(completion.done());
    }

    #[test]
    fn native_coexistence_rejection_is_latched_and_notice_is_current_only() {
        let mut global = global(4);
        assert!(global.coexistence_notice(4).is_none());
        let event = global.reject_standalone();
        assert_eq!(event, Event::NativeBlockedByStandalone { run: 4 });
        assert!(global.native_failed);
        assert!(!global.native_requested);
        assert_eq!(global.coexistence_notice(4), Some(NATIVE_COEXISTENCE_NOTICE));
        assert!(global.coexistence_notice(3).is_none());
        global.native_failed = false;
        assert!(global.coexistence_notice(4).is_none());
    }

    #[test]
    fn native_stop_wait_is_short_without_changing_ordinary_wait() {
        assert_eq!(stop_wait(false, QUIT_WAIT), QUIT_WAIT);
        assert_eq!(stop_wait(true, QUIT_WAIT), NATIVE_QUIT_WAIT);
        assert_eq!(stop_wait(true, EXIT_WAIT), NATIVE_QUIT_WAIT);
        assert_eq!(stop_wait(true, Duration::from_millis(50)), Duration::from_millis(50));
    }

    #[test]
    fn a_surface_free_native_process_gets_only_bounded_exit_grace() {
        let start = Instant::now();
        let mut missing_since = None;
        assert_eq!(
            native_health(start, None, &mut missing_since, || panic!("too early to inspect surfaces")),
            NativeHealth::Waiting
        );
        let at = start + NATIVE_RECONFIGURE_GRACE;
        assert_eq!(native_health(at, None, &mut missing_since, || true), NativeHealth::Lost);
        assert_eq!(native_health(at, None, &mut missing_since, || false), NativeHealth::Exiting);
        assert_eq!(native_health(at + NATIVE_EXIT_GRACE, None, &mut missing_since, || false), NativeHealth::Lost);
        // A newly visible unvalidated native surface cannot use the extra process-exit grace.
        assert_eq!(
            native_health(at + Duration::from_millis(100), None, &mut missing_since, || true),
            NativeHealth::Lost
        );
    }

    #[test]
    fn native_health_accepts_a_replacement_after_a_brief_marker_gap() {
        let start = Instant::now();
        let mut missing_since = None;
        assert_eq!(native_health(start, Some(77), &mut missing_since, || true), NativeHealth::Ready(77, false));
        assert_eq!(native_health(start, None, &mut missing_since, || true), NativeHealth::Waiting);
        assert_eq!(
            native_health(start + Duration::from_millis(200), Some(88), &mut missing_since, || true),
            NativeHealth::Ready(88, true)
        );
        assert_eq!(missing_since, None);
    }

    #[test]
    fn native_health_fails_closed_after_a_bounded_marker_gap() {
        let start = Instant::now();
        let mut missing_since = None;
        assert_eq!(native_health(start, None, &mut missing_since, || true), NativeHealth::Waiting);
        assert_eq!(
            native_health(
                start + NATIVE_RECONFIGURE_GRACE - Duration::from_millis(1),
                None,
                &mut missing_since,
                || true
            ),
            NativeHealth::Waiting
        );
        assert_eq!(
            native_health(start + NATIVE_RECONFIGURE_GRACE, None, &mut missing_since, || true),
            NativeHealth::Lost
        );
    }

    #[test]
    fn native_quit_is_not_a_failure_or_restart_and_stale_quit_is_ignored() {
        let mut global = global(3);
        global.native_requested = true;
        assert!(!global.native_report(2, Report::Quit));
        assert!(global.native_requested);
        assert!(!global.native_quit);
        assert!(!global.native_report(3, Report::Down));
        assert!(global.native_requested);
        assert!(!global.native_report(3, Report::Quit));
        assert!(!global.native_requested);
        assert!(global.native_quit);
        assert!(!global.native_failed);
        global.native_requested = true;
        assert!(global.native_report(3, Report::GaveUp(Reason::NotReady)));
        assert!(global.native_failed);
    }

    #[test]
    fn an_earlier_runs_report_is_ignored() {
        let mut global = global(2);
        global.phase = Phase::Starting;
        // Switched off and on again: run 1's process ends after run 2's has begun, and run 1's late Ready (or
        // give-up) must not change what run 2 shows.
        assert_eq!(global.note(2, Report::Ready), (true, None));
        assert_eq!(global.note(1, Report::Down), (false, None));
        assert_eq!(global.note(1, Report::GaveUp(Reason::NotReady)), (false, None));
        assert_eq!(global.phase, Phase::Ready);
        assert_eq!(global.note(2, Report::Down), (true, None));
        assert_eq!(global.phase, Phase::Starting);
    }

    #[test]
    fn the_phases_follow_the_reports() {
        let mut global = global(3);
        global.phase = Phase::Starting;
        // Up, gone (the clock is back), up again after the restart.
        assert_eq!(global.note(3, Report::Ready), (true, None));
        assert_eq!(global.note(3, Report::Down), (true, None));
        assert_eq!(global.note(3, Report::Ready), (true, None));
        // Another Ready changes nothing on screen.
        assert_eq!(global.note(3, Report::Ready), (false, None));
        // Given up: the reason comes out once, and the island does not draw.
        assert_eq!(global.note(3, Report::GaveUp(Reason::KeepsEnding)), (true, Some(Reason::KeepsEnding)));
        assert_eq!(global.phase, Phase::Fallback(Reason::KeepsEnding));
        assert!(global.active().is_none());
        // The user's Quit is respected: no island, no fallback notice.
        global.run = 4;
        global.phase = Phase::Ready;
        assert_eq!(global.note(4, Report::Quit), (true, None));
        assert_eq!(global.phase, Phase::Off);
    }

    #[test]
    fn a_look_left_by_an_earlier_instance_is_not_this_ones() {
        let start = SystemTime::now();
        assert!(!look_is_new(None, start));
        assert!(!look_is_new(Some(start - Duration::from_secs(60)), start));
        assert!(look_is_new(Some(start), start));
        assert!(look_is_new(Some(start + Duration::from_millis(300)), start));
    }

    fn crashed(ran: u64, became_ready: bool, stuck: bool, clean_exit: bool) -> Outcome {
        Outcome { ran: Duration::from_secs(ran), became_ready, stuck, clean_exit }
    }

    #[test]
    fn a_start_that_sticks_gets_two_more_tries_then_the_clock() {
        let mut tally = Tally::default();
        let stuck = crashed(10, false, true, false);
        assert_eq!(tally.after(&stuck), Next::Retry(1));
        assert_eq!(tally.after(&stuck), Next::Retry(2));
        assert_eq!(tally.after(&stuck), Next::GiveUp(Reason::NotReady));
    }

    #[test]
    fn a_crash_while_it_starts_gets_two_more_tries_then_the_clock() {
        let mut tally = Tally::default();
        let crash = crashed(1, false, false, false);
        assert_eq!(tally.after(&crash), Next::Retry(1));
        // Exit code 0 before it was up is another copy holding the single instance, not a Quit.
        assert_eq!(tally.after(&crashed(20, false, false, true)), Next::Retry(2));
        assert_eq!(tally.after(&crash), Next::GiveUp(Reason::KeepsEnding));
    }

    #[test]
    fn a_crash_after_it_was_up_is_restarted_with_backoff_five_times() {
        let mut tally = Tally::default();
        let crash = crashed(30, true, false, false);
        let waits: Vec<Next> = (0..5).map(|_| tally.after(&crash)).collect();
        assert_eq!(waits, [Next::Retry(1), Next::Retry(2), Next::Retry(4), Next::Retry(8), Next::Retry(16)]);
        assert_eq!(tally.after(&crash), Next::GiveUp(Reason::KeepsEnding));
    }

    #[test]
    fn a_long_run_starts_the_count_again_and_a_start_that_works_forgives_the_stuck_ones() {
        let mut tally = Tally::default();
        for _ in 0..4 {
            tally.after(&crashed(30, true, false, false));
        }
        assert_eq!(tally.after(&crashed(300, true, false, false)), Next::Retry(1));
        let mut tally = Tally::default();
        tally.after(&crashed(10, false, true, false));
        tally.after(&crashed(10, false, true, false));
        assert_eq!(tally.after(&crashed(30, true, false, false)), Next::Retry(1));
        assert_eq!(tally.unready, 0);
    }

    #[test]
    fn exit_code_zero_after_a_while_is_the_users_quit() {
        let mut tally = Tally::default();
        assert_eq!(tally.after(&crashed(11, true, false, true)), Next::Quit);
        // Earlier than that it was ready but short-lived: restarted.
        assert_eq!(Tally::default().after(&crashed(3, true, false, true)), Next::Retry(1));
    }

    #[test]
    fn native_supervisor_classifies_a_clean_quit_before_fallback() {
        assert_eq!(crashed(11, true, false, true).native_report(), Report::Quit);
        for outcome in [
            crashed(3, true, false, true),
            crashed(11, false, false, true),
            crashed(11, true, true, true),
            crashed(11, true, false, false),
        ] {
            assert_eq!(outcome.native_report(), Report::GaveUp(Reason::NotReady));
        }
    }

    #[test]
    fn only_a_pixelperch_helios_did_not_start_counts_as_a_separate_copy() {
        assert!(is_separate_copy("pixelperch.exe", 4, 100));
        assert!(is_separate_copy("PixelPerch.EXE", 4, 100));
        // The island's own process has the shell as its parent.
        assert!(!is_separate_copy("pixelperch.exe", 100, 100));
        assert!(!is_separate_copy("explorer.exe", 4, 100));
    }

    #[test]
    fn helios_reserves_alt_space_and_its_own_shortcuts() {
        let keys = reserved_keys("alt-space");
        let listed = |modifiers: u32, vk: u32| keys.split(',').any(|pair| pair == format!("{modifiers:x}:{vk:x}"));
        assert!(listed(0, 0x5b) && listed(0, 0x5c) && listed(3, 0x4f));
        assert!(listed(8, 0x56) && listed(12, 0x53));
        assert!((0x31..=0x39).all(|vk| listed(8, vk)));
        assert!(listed(hotkey::MOD_ALT, 0x20), "Quick Access: {keys}");
        assert!(listed(hotkey::MOD_CONTROL, 0x20), "the apps drawer: {keys}");
        assert!(
            listed(hotkey::MOD_CONTROL | hotkey::MOD_ALT | hotkey::MOD_SHIFT, u32::from(b'W')),
            "Return to Windows"
        );
        // The tiler's chords, e.g. Ctrl+Alt+Win+C.
        assert!(listed(hotkey::MOD_CONTROL | hotkey::MOD_ALT | hotkey::MOD_WIN, u32::from(b'C')));
        // Each chord once.
        let all: Vec<&str> = keys.split(',').collect();
        assert_eq!(all.len(), all.iter().collect::<std::collections::HashSet<_>>().len());
    }

    #[test]
    fn a_quick_access_key_the_user_chose_is_reserved_instead_of_alt_space() {
        let keys = reserved_keys("ctrl-alt-j");
        let listed = |modifiers: u32, vk: u32| keys.split(',').any(|pair| pair == format!("{modifiers:x}:{vk:x}"));
        assert!(listed(hotkey::MOD_CONTROL | hotkey::MOD_ALT, u32::from(b'J')));
        assert!(!listed(hotkey::MOD_ALT, 0x20), "Alt+Space is not Helios's any more: {keys}");
        // A shortcut that is off or invalid reserves nothing of its own.
        assert_eq!(reserved_keys(""), reserved_keys("not-a-key"));
    }

    #[test]
    fn the_default_look_is_pixelperchs_glass() {
        let look = parse(DEFAULT_LOOK).unwrap();
        assert_eq!((look.accent, bar_height(&look.island)), (Color::rgb(0x2BE4EA), 42.));
    }

    #[test]
    fn the_command_line_quotes_as_the_c_runtime_splits() {
        let args = ["plain", "a b", "", "say \"hi\"", r"dir\ x\"].map(String::from).to_vec();
        let launch = Launch {
            exe: r"C:\Program Files\Helios\pixelperch.exe".into(),
            args,
            dir: PathBuf::new(),
            reserved: String::new(),
            native_dock: false,
        };
        let line = String::from_utf16(&command_line(&launch)).unwrap();
        assert_eq!(
            line,
            r#""C:\Program Files\Helios\pixelperch.exe" plain "a b" "" "say \"hi\"" "dir\ x\\""#.to_owned() + "\0"
        );
    }

    #[test]
    fn only_a_program_that_would_not_start_is_not_a_job_refusal() {
        let os = std::io::Error::from_raw_os_error;
        assert!([2, 3, 193, 216, 1260, 4551].into_iter().all(|code| is_launch_failure(&os(code))));
        // Invalid parameter or handle, access denied: what a job Windows will not use looks like.
        assert!(![87, 6, 5].into_iter().any(|code| is_launch_failure(&os(code))));
    }

    #[test]
    fn the_first_config_is_one_pixelperch_reads() {
        assert!(FIRST_CONFIG.contains("enabled = false") && FIRST_CONFIG.contains("start_with_windows = false"));
    }

    // The supervisor with real processes (`ping` and `cmd` stand in for the island) and a stand-in for the parts
    // that need the real PixelPerch: its window and its look file.
    use std::sync::Mutex;

    const FAST: Timing = Timing {
        ready_within: Duration::from_millis(400),
        ready_step: Duration::from_millis(20),
        health_every: Duration::from_millis(60),
        unit: Duration::from_millis(5),
        quit_wait: Duration::from_millis(400),
        previous_wait: Duration::from_secs(3),
    };

    /// An island that takes its time to quit when switched off: only its job ends it, after 800 ms.
    const SLOW_QUIT: Timing = Timing { quit_wait: Duration::from_millis(800), ..FAST };

    #[derive(Default)]
    struct Fake {
        /// Started outside a job Windows accepts: Windows refuses the start.
        refused: bool,
        ready: AtomicBool,
        window: AtomicBool,
        native_hwnd: AtomicIsize,
        native_misses: AtomicU32,
        /// Asked to quit, it says yes and then takes its time.
        slow_quit: bool,
        quit_requests: AtomicU32,
        /// Starts, including refused ones.
        tries: AtomicU32,
        pids: Mutex<Vec<u32>>,
        /// Whether each process was in its job as soon as it existed.
        in_job_at_start: Mutex<Vec<bool>>,
        /// Processes that must have ended before this one starts, and whether they had when it did.
        previous: Vec<u32>,
        previous_gone_at_start: Mutex<Option<bool>>,
        /// The stand-in shell crashes right after the start, writing the process's id here first.
        crash_after_start: Option<PathBuf>,
    }

    impl Fake {
        fn new(tied: bool, ready: bool) -> Arc<Self> {
            Arc::new(Self {
                refused: !tied,
                ready: AtomicBool::new(ready),
                window: AtomicBool::new(ready),
                ..Self::default()
            })
        }

        /// A ready island, slow to quit, that must start only once `previous` have ended.
        fn after(previous: Vec<u32>) -> Arc<Self> {
            Arc::new(Self {
                ready: AtomicBool::new(true),
                window: AtomicBool::new(true),
                slow_quit: true,
                previous,
                ..Self::default()
            })
        }

        fn pids(&self) -> Vec<u32> {
            self.pids.lock().unwrap().clone()
        }
    }

    impl Platform for Fake {
        fn start(&self, launch: &Launch, job: &Job) -> std::io::Result<Proc> {
            self.tries.fetch_add(1, Ordering::SeqCst);
            if !self.previous.is_empty() {
                let mut seen = self.previous_gone_at_start.lock().unwrap();
                seen.get_or_insert(self.previous.iter().all(|pid| gone(*pid)));
            }
            // Not a job: Windows refuses to create the process in it.
            let not_a_job = Job(std::sync::Mutex::new(0));
            let child = spawn_in_job(launch, if self.refused { &not_a_job } else { job })?;
            if let Some(file) = &self.crash_after_start {
                std::fs::write(file, child.id().to_string()).unwrap();
                std::process::abort();
            }
            self.in_job_at_start.lock().unwrap().push(in_job(&child, job));
            self.pids.lock().unwrap().push(child.id());
            Ok(child)
        }

        fn quit(&self, _: u32) -> bool {
            self.quit_requests.fetch_add(1, Ordering::SeqCst);
            self.slow_quit
        }

        fn ready(&self, _: u32, _: &Path, _: SystemTime) -> bool {
            self.ready.load(Ordering::SeqCst) && self.window.load(Ordering::SeqCst)
        }

        fn window_up(&self, _: u32) -> bool {
            self.window.load(Ordering::SeqCst)
        }

        fn dock_ready(&self, _: u32, _: &Path, _: SystemTime) -> Option<isize> {
            let hwnd = self.native_hwnd.load(Ordering::Acquire);
            if hwnd == 0 {
                self.native_misses.fetch_add(1, Ordering::Release);
            }
            (hwnd != 0).then_some(hwnd)
        }
    }

    fn sleeper() -> Launch {
        let args = ["-n", "60", "127.0.0.1"].map(String::from).to_vec();
        Launch { exe: "ping.exe".into(), args, dir: std::env::temp_dir(), reserved: String::new(), native_dock: false }
    }

    fn crasher() -> Launch {
        let args = ["/d", "/c", "exit", "1"].map(String::from).to_vec();
        Launch { exe: "cmd.exe".into(), args, dir: std::env::temp_dir(), reserved: String::new(), native_dock: false }
    }

    /// Whether process `pid` has ended (or never was).
    fn gone(pid: u32) -> bool {
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
        // SAFETY: a query on a process id, with the handle closed again.
        unsafe {
            match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                Err(_) => true,
                Ok(handle) => {
                    let ended = WaitForSingleObject(handle, 0) == WAIT_OBJECT_0;
                    let _ = CloseHandle(handle);
                    ended
                }
            }
        }
    }

    /// Whether `child` is in `job`.
    fn in_job(child: &Proc, job: &Job) -> bool {
        let mut inside = windows::core::BOOL(0);
        // SAFETY: both handles are open while their owners live.
        let asked = job.with(|handle| unsafe {
            windows::Win32::System::JobObjects::IsProcessInJob(child.handle(), Some(handle), &mut inside)
        });
        asked.is_ok() && inside.as_bool()
    }

    /// The running processes named `exe` that this test process started.
    fn children(exe: &str) -> usize {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
        };
        let me = std::process::id();
        let mut count = 0;
        // SAFETY: as in `separate_copy_running`.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap();
            let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
            while more {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                count += usize::from(entry.th32ParentProcessID == me && name.eq_ignore_ascii_case(exe));
                more = Process32NextW(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
        }
        count
    }

    /// Calls `check` until it holds, for at most 30 s (spawning processes is slow on a loaded or cold machine).
    fn until(mut check: impl FnMut() -> bool) -> bool {
        let limit = Instant::now() + Duration::from_secs(30);
        while Instant::now() < limit {
            if check() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// The reports of a supervisor, as they arrive.
    struct Reports(futures::channel::mpsc::UnboundedReceiver<Event>, Vec<(u64, Report)>);

    impl Reports {
        fn drain(&mut self) -> &[(u64, Report)] {
            loop {
                match self.0.try_recv() {
                    Ok(Event::Island { run, report }) => self.1.push((run, report)),
                    Ok(
                        Event::Look
                        | Event::NativeStartFailed { .. }
                        | Event::NativeBlockedByStandalone { .. }
                        | Event::NativeDockGone,
                    ) => {}
                    Err(_) => return &self.1,
                }
            }
        }

        fn seen(&mut self, wanted: Report) -> bool {
            self.drain().iter().any(|(_, report)| *report == wanted)
        }
    }

    fn bridge() -> (UnboundedSender<Event>, Reports) {
        let (events, inbox) = futures::channel::mpsc::unbounded();
        (events, Reports(inbox, Vec::new()))
    }

    #[test]
    fn a_start_that_never_shows_its_island_is_tried_three_times_then_closed_and_left_to_the_clock() {
        let fake = Fake::new(true, false);
        let (events, mut reports) = bridge();
        let host = Host::spawn(sleeper(), fake.clone(), FAST, 7, events, Vec::new()).unwrap();
        assert!(until(|| reports.seen(Report::GaveUp(Reason::NotReady))), "{:?}", reports.drain());
        let all: Vec<Report> = reports.drain().iter().map(|(_, report)| *report).collect();
        // The clock all the time: never Ready, and every ended try said so.
        assert!(!all.contains(&Report::Ready), "{all:?}");
        assert_eq!(all.iter().filter(|r| **r == Report::Down).count(), 3, "{all:?}");
        assert_eq!(fake.pids().len(), 3);
        assert!(until(|| fake.pids().iter().all(|pid| gone(*pid))), "a stuck process was left running");
        drop(host);
    }

    #[test]
    fn transient_synchronous_native_failure_starts_ordinary_without_an_extra_sync() {
        let fake = Fake::new(true, true);
        let (events, mut reports) = bridge();
        let mut global = global(0);
        global.native_requested = true;
        let mut attempts = Vec::new();
        let (_, failed) = global.enable(true, |run, after, native| {
            attempts.push(native);
            if native {
                Err(Reason::Missing)
            } else {
                Host::spawn(sleeper(), fake.clone(), FAST, run, events.clone(), after).ok_or(Reason::Missing)
            }
        });
        assert!(failed);
        assert_eq!(attempts, [true, false]);
        assert!(!global.native_requested);
        assert!(global.native_failed);
        assert_eq!(global.phase, Phase::Starting);
        assert_eq!(global.native_fallback_notice(), NATIVE_FALLBACK_NOTICE);
        assert!(global.host.as_ref().is_some_and(|host| !host.native_dock));
        assert!(until(|| reports.seen(Report::Ready)));
    }

    #[test]
    fn native_dock_does_not_replace_gpui_when_only_the_island_is_ready() {
        let fake = Fake::new(true, true);
        let (events, mut reports) = bridge();
        let launch = Launch { native_dock: true, ..sleeper() };
        let host = Host::spawn(launch, fake.clone(), FAST, 7, events, Vec::new()).unwrap();
        assert!(until(|| reports.seen(Report::GaveUp(Reason::NotReady))));
        assert!(!reports.seen(Report::Ready));
        assert_eq!(host.dock_hwnd.load(Ordering::Acquire), 0);
        assert_eq!(fake.tries.load(Ordering::Acquire), 1);
    }

    #[test]
    fn native_dock_survives_a_marker_gap_and_adopts_a_replacement() {
        let fake = Fake::new(true, true);
        fake.native_hwnd.store(77, Ordering::Release);
        let (events, mut reports) = bridge();
        let launch = Launch { native_dock: true, ..sleeper() };
        let host = Host::spawn(
            launch,
            fake.clone(),
            Timing { ready_within: Timing::LIVE.ready_within, ..FAST },
            7,
            events,
            Vec::new(),
        )
        .unwrap();
        assert!(until(|| reports.seen(Report::Ready)));
        fake.native_hwnd.store(0, Ordering::Release);
        // Wait until the supervisor actually sees a missing marker; do not rely on a guessed sleep.
        assert!(until(|| fake.native_misses.load(Ordering::Acquire) > 0));
        fake.native_hwnd.store(88, Ordering::Release);
        assert!(until(|| host.dock_hwnd.load(Ordering::Acquire) == 88));
        assert!(until(|| reports.drain().iter().filter(|(_, report)| *report == Report::Ready).count() == 2));
        assert!(!reports.seen(Report::Down));
        assert!(!reports.seen(Report::GaveUp(Reason::NotReady)));
        assert_eq!(fake.tries.load(Ordering::Acquire), 1);
    }

    #[test]
    fn graceful_quit_never_posts_to_a_pid_outside_the_supervised_job() {
        let fake = Fake::new(true, true);
        let empty = Job::new().unwrap();
        assert!(!empty.request_quit(&*fake, std::process::id()));
        assert_eq!(fake.quit_requests.load(Ordering::Acquire), 0);
    }

    #[test]
    fn normal_native_stop_requests_quit_without_blocking_ui_and_ends_the_job() {
        let fake = Arc::new(Fake {
            ready: true.into(),
            window: true.into(),
            native_hwnd: 77.into(),
            slow_quit: true,
            ..Fake::default()
        });
        let (events, mut reports) = bridge();
        let host = Host::spawn(
            Launch { native_dock: true, ..sleeper() },
            fake.clone(),
            Timing { ready_within: Timing::LIVE.ready_within, ..SLOW_QUIT },
            7,
            events,
            Vec::new(),
        )
        .unwrap();
        assert!(until(|| reports.seen(Report::Ready)));
        let pid = fake.pids()[0];
        let held = Instant::now();
        drop(host);
        assert!(held.elapsed() < HELD, "normal stop blocked the UI");
        assert!(until(|| fake.quit_requests.load(Ordering::Acquire) == 1));
        assert!(until(|| gone(pid)), "bounded quit left its native process running");
        assert!(!reports.seen(Report::GaveUp(Reason::NotReady)));
    }

    #[test]
    fn stopping_native_host_notifies_dock_consumers_without_a_replacement_host() {
        let fake = Arc::new(Fake {
            ready: true.into(),
            window: true.into(),
            native_hwnd: 77.into(),
            slow_quit: true,
            ..Fake::default()
        });
        let (events, mut inbox) = futures::channel::mpsc::unbounded();
        let host = Host::spawn(
            Launch { native_dock: true, ..sleeper() },
            fake.clone(),
            Timing { ready_within: Timing::LIVE.ready_within, ..SLOW_QUIT },
            7,
            events,
            Vec::new(),
        )
        .unwrap();
        assert!(until(|| matches!(inbox.try_recv(), Ok(Event::Island { run: 7, report: Report::Ready }))));
        let ending = host.ending();
        assert!(ending.completion.native_stopping());
        let pid = fake.pids()[0];
        let held = Instant::now();
        drop(host);
        assert!(held.elapsed() < HELD, "waiting for native exit must not block presentation");
        assert!(until(|| matches!(inbox.try_recv(), Ok(Event::NativeDockGone))));
        assert!(!ending.completion.native_stopping());
        assert!(ending.completion.done());
        assert!(gone(pid), "presentation must wait for the supervised process to exit");
    }

    #[test]
    fn guard_loss_ends_native_job_without_waiting_for_graceful_quit() {
        let fake = Arc::new(Fake {
            ready: true.into(),
            window: true.into(),
            native_hwnd: 77.into(),
            slow_quit: true,
            ..Fake::default()
        });
        let (events, mut reports) = bridge();
        let host = Host::spawn(
            Launch { native_dock: true, ..sleeper() },
            fake.clone(),
            Timing { ready_within: Timing::LIVE.ready_within, ..SLOW_QUIT },
            7,
            events,
            Vec::new(),
        )
        .unwrap();
        assert!(until(|| reports.seen(Report::Ready)));
        let pid = fake.pids()[0];
        host.end_now();
        let ending = host.ending();
        assert!(!ending.completion.native_stopping(), "forced Guard loss must not re-latch suppression");
        drop(host);
        assert!(until(|| gone(pid)));
        assert_eq!(fake.quit_requests.load(Ordering::Acquire), 0);
    }

    #[test]
    fn native_dock_is_revoked_when_its_ready_window_is_gone() {
        let fake = Fake::new(true, true);
        fake.native_hwnd.store(77, Ordering::Release);
        let (events, mut reports) = bridge();
        let launch = Launch { native_dock: true, ..sleeper() };
        let host = Host::spawn(
            launch,
            fake.clone(),
            Timing { ready_within: Timing::LIVE.ready_within, ..FAST },
            7,
            events,
            Vec::new(),
        )
        .unwrap();
        assert!(until(|| reports.seen(Report::Ready)));
        assert_eq!(host.dock_hwnd.load(Ordering::Acquire), 77);
        fake.native_hwnd.store(0, Ordering::Release);
        assert!(until(|| reports.seen(Report::GaveUp(Reason::NotReady))));
        assert!(!reports.seen(Report::Down));
        assert_eq!(host.dock_hwnd.load(Ordering::Acquire), 0);
        assert_eq!(fake.tries.load(Ordering::Acquire), 1);
        assert!(until(|| fake.pids().iter().all(|pid| gone(*pid))));
    }

    #[test]
    fn a_crash_while_it_starts_is_tried_three_times_then_left_to_the_clock() {
        let fake = Fake::new(true, false);
        let (events, mut reports) = bridge();
        // `cmd /c exit 1` ends at once, before any island.
        // A busy runner can take longer than the stuck-window fixture's 400 ms to start cmd.
        // Keep the live readiness deadline here so the process exits on its own.
        let timing = Timing { ready_within: Timing::LIVE.ready_within, ..FAST };
        let host = Host::spawn(crasher(), fake.clone(), timing, 7, events, Vec::new()).unwrap();
        assert!(until(|| reports.seen(Report::GaveUp(Reason::KeepsEnding))));
        assert_eq!(fake.pids().len(), 3);
        assert!(!reports.seen(Report::Ready));
        drop(host);
    }

    #[test]
    fn a_start_windows_refuses_in_the_job_leaves_no_process_and_the_clock_stays() {
        let fake = Fake::new(false, true);
        let (events, mut reports) = bridge();
        // A launch no other test uses, so its processes can be counted.
        let args = ["/T", "60", "/D", "Y"].map(String::from).to_vec();
        let launch = Launch {
            exe: "choice.exe".into(),
            args,
            dir: std::env::temp_dir(),
            reserved: String::new(),
            native_dock: false,
        };
        let host = Host::spawn(launch, fake.clone(), FAST, 7, events, Vec::new()).unwrap();
        assert!(until(|| reports.seen(Report::GaveUp(Reason::NotTied))));
        // Refused at creation: no process ever existed, it was not retried, and it was never Ready.
        assert_eq!(fake.tries.load(Ordering::SeqCst), 1);
        assert!(fake.pids().is_empty());
        assert_eq!(children("choice.exe"), 0, "a process outside the job was left running");
        assert!(!reports.seen(Report::Ready));
        drop(host);
    }

    #[test]
    fn every_try_gets_a_job_that_was_not_ended_and_what_is_left_in_the_old_one_ends() {
        let job = Job::new().unwrap();
        let first = spawn_in_job(&sleeper(), &job).unwrap();
        job.terminate();
        assert!(first.wait(Duration::from_secs(10)).is_some());
        // The try after an ended one: a fresh job that takes a process and has it in it.
        assert!(job.renew());
        let second = spawn_in_job(&sleeper(), &job).unwrap();
        assert!(in_job(&second, &job));
        // A job renewed with a process still in it closes the old one, which ends that process.
        assert!(job.renew());
        assert!(second.wait(Duration::from_secs(10)).is_some(), "a process was left in the replaced job");
        let third = spawn_in_job(&sleeper(), &job).unwrap();
        assert!(in_job(&third, &job));
    }

    #[test]
    fn a_process_is_in_its_job_from_the_start_and_ends_when_the_job_closes() {
        let job = Job::new().unwrap();
        let child = spawn_in_job(&sleeper(), &job).unwrap();
        assert!(in_job(&child, &job));
        assert!(child.wait(Duration::ZERO).is_none());
        // What a shell crash does to the job: its last handle closes.
        drop(job);
        assert!(child.wait(Duration::from_secs(10)).is_some(), "the island outlived the shell's job");
    }

    #[test]
    fn a_shell_crash_while_the_island_starts_leaves_no_island() {
        let file = std::env::temp_dir().join(format!("helios-pixelperch-crash-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&file);
        // This test binary again, as a stand-in shell that crashes right after the island's process is created.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "pixelperch::tests::crashing_shell", "--ignored", "--test-threads=1", "--nocapture"])
            .env("HELIOS_TEST_CRASH_PID_FILE", &file)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(!status.success(), "the stand-in shell did not crash: {status:?}");
        let pid: u32 = std::fs::read_to_string(&file).unwrap().trim().parse().unwrap();
        let _ = std::fs::remove_file(&file);
        assert!(until(|| gone(pid)), "the island's process {pid} outlived the crashed shell");
    }

    #[test]
    #[ignore = "a stand-in shell that crashes; run by a_shell_crash_while_the_island_starts_leaves_no_island"]
    fn crashing_shell() {
        let Some(file) = std::env::var_os("HELIOS_TEST_CRASH_PID_FILE") else { return };
        let fake = Arc::new(Fake { crash_after_start: Some(file.into()), ..Fake::default() });
        let (events, _reports) = bridge();
        let _host = Host::spawn(sleeper(), fake, FAST, 1, events, Vec::new()).unwrap();
        std::thread::sleep(Duration::from_secs(10));
    }

    #[test]
    fn a_ready_island_is_reported_and_normal_stop_ends_its_process_without_a_give_up() {
        let fake = Fake::new(true, true);
        let (events, mut reports) = bridge();
        let host = Host::spawn(sleeper(), fake.clone(), FAST, 7, events, Vec::new()).unwrap();
        assert!(until(|| reports.seen(Report::Ready)));
        let pid = fake.pids()[0];
        assert!(!gone(pid));
        assert_eq!(*fake.in_job_at_start.lock().unwrap(), [true], "the process was not in the job from the start");
        drop(host);
        assert!(until(|| gone(pid)), "the process outlived its host");
        assert!(until(|| reports.seen(Report::Down)));
        let all: Vec<Report> = reports.drain().iter().map(|(_, report)| *report).collect();
        assert!(!all.iter().any(|r| matches!(r, Report::GaveUp(_) | Report::Quit)), "{all:?}");
        // One process, never restarted after the stop.
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(fake.pids().len(), 1);
    }

    /// The menu's switch as `set_enabled` works it (`PerchGlobal::toggle`), with stand-in islands that are slow to
    /// quit: the n-th start gets `fakes[n]`. Reports reach the UI as `apply` hands them over.
    struct Switch {
        ui: PerchGlobal,
        events: UnboundedSender<Event>,
        reports: Reports,
        fed: usize,
        fakes: Vec<Arc<Fake>>,
        starts: usize,
    }

    impl Switch {
        fn new(first: Arc<Fake>) -> Self {
            let (events, reports) = bridge();
            let mut ui = global(0);
            ui.phase = Phase::Off;
            Self { ui, events, reports, fed: 0, fakes: vec![first], starts: 0 }
        }

        /// Flips the switch: whether the bar went back to its clock, and how long the UI thread was held.
        fn flip(&mut self, on: bool) -> (bool, Duration) {
            let (fake, events) = (self.fakes.get(self.starts).cloned(), self.events.clone());
            let mut started = false;
            let held = Instant::now();
            let back = self.ui.toggle(on, |run, after| {
                started = true;
                Host::spawn(sleeper(), fake.expect("a fake per start"), SLOW_QUIT, run, events, after)
                    .ok_or(Reason::Missing)
            });
            let held = held.elapsed();
            self.starts += usize::from(started);
            (back, held)
        }

        /// Hands the reports so far to the UI; those of earlier runs must change nothing.
        fn settle(&mut self) -> Phase {
            let all = self.reports.drain().to_vec();
            for &(run, report) in &all[self.fed..] {
                let current = run == self.ui.run;
                let before = self.ui.phase;
                let changed = self.ui.note(run, report);
                if !current {
                    assert_eq!((changed, self.ui.phase), ((false, None), before), "run {run}'s late {report:?}");
                }
            }
            self.fed = all.len();
            self.ui.phase
        }

        fn seen(&mut self, wanted: (u64, Report)) -> bool {
            self.reports.drain().contains(&wanted)
        }
    }

    const HELD: Duration = Duration::from_millis(100);

    #[test]
    fn off_and_on_at_once_waits_for_the_old_island_without_holding_the_ui_and_ignores_its_late_reports() {
        let first = Arc::new(Fake { ready: true.into(), window: true.into(), slow_quit: true, ..Fake::default() });
        let mut switch = Switch::new(first.clone());
        switch.flip(true);
        assert!(until(|| switch.settle() == Phase::Ready));
        let old = first.pids()[0];
        // Off: the clock is back at once, while the old island is still quitting.
        let (back, held) = switch.flip(false);
        assert!(back && switch.ui.phase == Phase::Off, "the clock did not come back at once");
        assert!(held < HELD, "switching off held the UI thread for {held:?}");
        assert!(!gone(old), "the old island must still be ending for this test");
        // On again at once, through the same switch: nothing handed over by hand.
        let second = Fake::after(vec![old]);
        switch.fakes.push(second.clone());
        let (_, held) = switch.flip(true);
        assert!(held < HELD, "switching on held the UI thread for {held:?}");
        assert_eq!(switch.ui.phase, Phase::Starting);
        assert!(until(|| switch.settle() == Phase::Ready));
        assert_eq!(*second.previous_gone_at_start.lock().unwrap(), Some(true), "two islands ran side by side");
        // Run 1's Down came after run 3 had begun, and changed nothing (`settle` checks every late report).
        assert!(switch.seen((1, Report::Down)));
        assert_eq!(switch.settle(), Phase::Ready);
        assert!(gone(old));
        let new = second.pids();
        assert_eq!(new.len(), 1);
        assert!(!gone(new[0]));
        switch.flip(false);
        assert!(until(|| gone(new[0])));
    }

    #[test]
    fn off_on_off_on_never_runs_two_islands_and_leaves_none_when_switched_off() {
        let first = Arc::new(Fake { ready: true.into(), window: true.into(), slow_quit: true, ..Fake::default() });
        let mut switch = Switch::new(first.clone());
        switch.flip(true);
        assert!(until(|| switch.settle() == Phase::Ready));
        let old = first.pids()[0];
        switch.flip(false);
        // On and off again while the first is still quitting: the second never starts a process.
        let second = Fake::after(vec![old]);
        switch.fakes.push(second.clone());
        switch.flip(true);
        let (back, held) = switch.flip(false);
        assert!(!back && held < HELD && switch.ui.phase == Phase::Off);
        assert!(!gone(old), "the first island must still be ending for this test");
        // And on once more: it waits for the first, which the second no longer stands for.
        let third = Fake::after(vec![old]);
        switch.fakes.push(third.clone());
        switch.flip(true);
        assert!(until(|| switch.settle() == Phase::Ready));
        assert_eq!(second.tries.load(Ordering::SeqCst), 0, "the island switched off while it waited still started");
        assert_eq!(*third.previous_gone_at_start.lock().unwrap(), Some(true), "two islands ran side by side");
        assert_eq!(switch.ui.run, 5);
        // Off for good: the clock, and no island left.
        let (back, _) = switch.flip(false);
        assert!(back && switch.ui.phase == Phase::Off);
        let all: Vec<u32> = [&first, &second, &third].iter().flat_map(|fake| fake.pids()).collect();
        assert_eq!(all.len(), 2);
        assert!(until(|| all.iter().all(|pid| gone(*pid))), "an island was left running");
        // Late reports of every earlier run changed nothing.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(switch.settle(), Phase::Off);
    }

    #[test]
    fn an_island_that_vanishes_while_its_process_lives_is_closed_and_started_again() {
        let fake = Fake::new(true, true);
        let (events, mut reports) = bridge();
        let host = Host::spawn(sleeper(), fake.clone(), FAST, 7, events, Vec::new()).unwrap();
        assert!(until(|| reports.seen(Report::Ready)));
        let first = fake.pids()[0];
        // Its window goes and does not come back: the clock at once, then the process is ended and restarted.
        fake.window.store(false, Ordering::SeqCst);
        assert!(until(|| reports.drain().iter().filter(|(_, r)| *r == Report::Down).count() >= 1));
        assert!(until(|| fake.pids().len() >= 2), "no second start");
        assert!(until(|| gone(first)), "the island's old process was left running");
        // The new one shows its island: Ready again.
        let ready_before = reports.drain().iter().filter(|(_, r)| *r == Report::Ready).count();
        fake.window.store(true, Ordering::SeqCst);
        assert!(until(|| reports.drain().iter().filter(|(_, r)| *r == Report::Ready).count() > ready_before));
        drop(host);
        assert!(until(|| fake.pids().iter().all(|pid| gone(*pid))));
    }
}
