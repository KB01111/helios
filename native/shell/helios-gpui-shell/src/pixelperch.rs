//! PixelPerch, the dynamic island in the middle of the top bar (`native/vendor/pixelperch`, built with
//! `--features helios`). See docs/architecture/pixelperch.md.
//!
//! - **Its process.** `pixelperch.exe` beside the shell is started once the window is up, inside a job object that
//!   ends it with the shell, and started again after a crash (a few times, then the bar keeps its own clock). Its
//!   own Quit is respected: an exit with code 0 after it has run a while is not restarted.
//! - **Its files** live in `<Helios data>\PixelPerch` (`PIXELPERCH_DATA_DIR`). The first start writes a
//!   `config.toml` that fits Helios: a floating island on the primary screen, no Run entry, its dock off (Helios has
//!   one).
//! - **Its look.** It writes `helios-look.json` whenever its colours or shapes change (a theme, the wallpaper's
//!   colours, the music's tint). The bar and the dock are then drawn in those colours (`bar_theme`), and the bar is
//!   exactly as tall as the island so the three pills line up.
//! - **Checks.** `HELIOS_SHELL_ISLAND=preview` draws the bar and the dock as if the island ran (its look file, or
//!   PixelPerch's default glass), in a window too, without starting it: for screenshots of the shell's own window.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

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
/// Room between the island and the pills on either side of it.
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
const WM_APP_QUIT: u32 = 0x8000 + 11;
/// How long the island may take to quit when switched off, and when the shell exits (GPUI waits about 200 ms for
/// its quit observers), before the job ends it.
const QUIT_WAIT: Duration = Duration::from_secs(3);
const EXIT_WAIT: Duration = Duration::from_millis(400);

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

#[derive(Clone, Debug, PartialEq)]
pub struct Dock {
    /// Flush with the bottom edge with rounded top corners (PixelPerch's notch dock), or a floating pill.
    pub notch: bool,
    pub gap: f32,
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
        dock: Dock { notch: file.dock.shape == "notch", gap: finite(file.dock.gap, 0., 24.) },
    })
}

pub fn read_look(path: &Path) -> Option<Look> {
    parse(&std::fs::read_to_string(path).ok()?)
}

/// The bar's height with the island: down to the island's lower edge, so its pills and the island line up.
pub fn bar_height(island: &Island) -> f32 {
    let top = if island.shape == Shape::Floating { island.top } else { 0. };
    (top + island.height).max(28.)
}

/// The width the bar leaves free in its middle for the closed island.
pub fn island_room(island: &Island) -> f32 {
    let shoulders = if island.shape == Shape::Hanging { 2. * SHOULDER } else { 0. };
    island.width + shoulders + 2. * ISLAND_GAP
}

/// Bar and dock geometry with the island: the bar follows the island, the dock PixelPerch's dock shape.
pub fn fit(metrics: &mut Metrics, look: &Look) {
    metrics.top_bar_height = bar_height(&look.island);
    metrics.dock_bottom_margin = if look.dock.notch { 0. } else { look.dock.gap };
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

/// The island's state as the views see it.
pub struct PerchGlobal {
    pub look: Option<Arc<Look>>,
    pub running: bool,
    /// The shell fills the screen: the island sits in its bar. In a window it does not.
    pub presented: bool,
    look_path: PathBuf,
    data_dir: PathBuf,
    events: UnboundedSender<Event>,
    host: Option<Host>,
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
    pub fn new(data_dir: &Path, presented: bool, events: UnboundedSender<Event>) -> Self {
        let look_path = data_dir.join(FOLDER).join(LOOK_FILE);
        let preview = std::env::var("HELIOS_SHELL_ISLAND").is_ok_and(|v| v == "preview");
        let look = read_look(&look_path).or_else(|| if preview { parse(DEFAULT_LOOK) } else { None });
        Self {
            look: look.map(Arc::new),
            preview,
            running: false,
            presented,
            look_path,
            data_dir: data_dir.to_path_buf(),
            events,
            host: None,
            run: 0,
        }
    }

    pub fn look_path(&self) -> &Path {
        &self.look_path
    }

    /// The look to draw with, while the island is on screen in the bar.
    pub fn active(&self) -> Option<&Look> {
        if self.preview || (self.running && self.presented) { self.look.as_deref() } else { None }
    }

    /// A supervisor's report; true when it changed what is drawn. Only the current run's count.
    fn note_running(&mut self, run: u64, running: bool) -> bool {
        run == self.run && std::mem::replace(&mut self.running, running) != running
    }
}

pub fn active(cx: &App) -> Option<Arc<Look>> {
    cx.try_global::<PerchGlobal>().and_then(|g| g.active().is_some().then(|| g.look.clone()).flatten())
}

/// What the supervisor and the look file's watcher report to the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The process of start number `run` began or ended.
    Running {
        run: u64,
        running: bool,
    },
    Look,
}

/// Starts or stops the island. Stopping ends its process (through the job object).
pub fn set_enabled(on: bool, cx: &mut App) {
    let global = cx.global_mut::<PerchGlobal>();
    if global.preview || on == global.host.is_some() {
        return;
    }
    global.run += 1;
    global.host = if on { Host::start(&global.data_dir, global.run, global.events.clone()) } else { None };
    // Stopped (or not started): the bar has its clock back now, not when the old supervisor gets round to it.
    if global.host.is_none() && std::mem::replace(&mut global.running, false) {
        crate::views::recompose_theme(cx);
    }
}

/// The shell is quitting: the island quits too, as its own Quit does (it takes its tray icon away and keeps its
/// files), and is ended by the job if it takes longer than a moment.
pub fn shutdown(cx: &mut App) {
    if !cx.has_global::<PerchGlobal>() {
        return;
    }
    let Some(host) = cx.global_mut::<PerchGlobal>().host.take() else { return };
    host.stop.store(true, Ordering::SeqCst);
    Host::end(&host.job, host.pid.swap(0, Ordering::SeqCst), EXIT_WAIT);
}

/// Applies what the supervisor or the look file's watcher reported; the theme follows.
pub fn apply(event: Event, cx: &mut App) {
    let global = cx.global_mut::<PerchGlobal>();
    let changed = match event {
        Event::Running { run, running } => global.note_running(run, running),
        Event::Look => {
            let look = read_look(&global.look_path).map(Arc::new);
            // A broken or half-written file keeps the last good look.
            look.is_some() && std::mem::replace(&mut global.look, look.clone()) != look
        }
    };
    if changed {
        crate::views::recompose_theme(cx);
    }
}

/// The shell went to a window or back to the whole screen.
pub fn set_presented(presented: bool, cx: &mut App) {
    if std::mem::replace(&mut cx.global_mut::<PerchGlobal>().presented, presented) != presented {
        crate::views::recompose_theme(cx);
    }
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

/// The running island: the job object its process is in, shared with the supervisor so the handle stays open while
/// either uses it, and the supervisor's stop flag.
struct Host {
    stop: Arc<AtomicBool>,
    job: Arc<Job>,
    /// The running process, 0 between runs.
    pid: Arc<AtomicU32>,
}

impl Host {
    fn start(data_dir: &Path, run: u64, events: UnboundedSender<Event>) -> Option<Self> {
        let exe = exe_path()?;
        let dir = data_dir.join(FOLDER);
        std::fs::create_dir_all(&dir).ok()?;
        seed_config(&dir);
        let job = Arc::new(Job::new()?);
        let stop = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(AtomicU32::new(0));
        let (flag, shared, current) = (stop.clone(), job.clone(), pid.clone());
        std::thread::Builder::new()
            .name("helios-pixelperch".into())
            .spawn(move || supervise(&exe, &dir, &shared, &flag, &current, run, &events))
            .ok()?;
        Some(Self { stop, job, pid })
    }

    /// Asks process `pid` to quit, waits up to `wait` for it, then ends whatever is left in the job.
    fn end(job: &Job, pid: u32, wait: Duration) {
        if pid != 0 && post_quit(pid) {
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
        if pid == 0 {
            self.job.terminate();
            return;
        }
        // Off the UI thread: quitting takes PixelPerch a moment.
        let job = self.job.clone();
        let quit = std::thread::Builder::new()
            .name("helios-pixelperch-quit".into())
            .spawn(move || Host::end(&job, pid, QUIT_WAIT));
        if quit.is_err() {
            self.job.terminate();
        }
    }
}

/// Posts PixelPerch's quit to its window in process `pid`; false when it has none (yet).
fn post_quit(pid: u32) -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId, PostMessageW};
    let mut after = None;
    // SAFETY: plain window queries; a window that closes meanwhile only makes a call fail.
    unsafe {
        // A PixelPerch installed on its own has the same class: only this process's window.
        while let Ok(hwnd) = FindWindowExW(None, after, OVERLAY_CLASS, None) {
            let mut owner = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut owner));
            if owner == pid {
                return PostMessageW(Some(hwnd), WM_APP_QUIT, WPARAM(0), LPARAM(0)).is_ok();
            }
            after = Some(hwnd);
        }
    }
    false
}

fn supervise(
    exe: &Path,
    dir: &Path,
    job: &Job,
    stop: &AtomicBool,
    pid: &AtomicU32,
    run: u64,
    events: &UnboundedSender<Event>,
) {
    let report = |running| {
        let _ = events.unbounded_send(Event::Running { run, running });
    };
    let mut restarts = 0;
    while !stop.load(Ordering::SeqCst) {
        let started = Instant::now();
        let child = {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new(exe)
                .env("PIXELPERCH_DATA_DIR", dir)
                .env("HELIOS_SHELL_PID", std::process::id().to_string())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
        };
        let Ok(mut child) = child else {
            eprintln!("helios-gpui-shell: {} did not start; the bar keeps its clock.", exe.display());
            break;
        };
        job.assign(&child);
        pid.store(child.id(), Ordering::SeqCst);
        // Stopped while it started: the job may have ended before this process was in it.
        if stop.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        report(true);
        let status = child.wait();
        pid.store(0, Ordering::SeqCst);
        report(false);
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let ran = started.elapsed();
        if status.is_ok_and(|s| s.success()) && ran >= QUIT_AFTER {
            break;
        }
        restarts = if ran >= Duration::from_secs(120) { 1 } else { restarts + 1 };
        if restarts > MAX_RESTARTS {
            eprintln!("helios-gpui-shell: PixelPerch keeps ending; the bar keeps its clock.");
            break;
        }
        // 1, 2, 4, 8, 16 s, checking for a stop in between.
        let until = Instant::now() + Duration::from_secs(1 << (restarts - 1).min(4));
        while Instant::now() < until && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// A job object that ends its processes when it is terminated, or when its last handle closes (the shell exits or
/// crashes).
struct Job(isize);

impl Job {
    fn new() -> Option<Self> {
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
            Some(Self(job.0 as isize))
        }
    }

    fn handle(&self) -> windows::Win32::Foundation::HANDLE {
        windows::Win32::Foundation::HANDLE(self.0 as _)
    }

    fn assign(&self, child: &std::process::Child) {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        let process = HANDLE(child.as_raw_handle());
        // SAFETY: the job's handle is open while `self` lives, the process's while `child` does.
        if unsafe { windows::Win32::System::JobObjects::AssignProcessToJobObject(self.handle(), process) }.is_err() {
            eprintln!("helios-gpui-shell: PixelPerch is not tied to the shell; it may outlive a crash.");
        }
    }

    /// Waits up to `wait` for the job's processes to end.
    fn wait_empty(&self, wait: Duration) {
        use windows::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation, QueryInformationJobObject,
        };
        let until = Instant::now() + wait;
        while Instant::now() < until {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: the handle is open while `self` lives; `info` is sized for the class asked for.
            let read = unsafe {
                QueryInformationJobObject(
                    Some(self.handle()),
                    JobObjectBasicAccountingInformation,
                    (&raw mut info).cast(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    None,
                )
            };
            if read.is_err() || info.ActiveProcesses == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ends the processes in the job now.
    fn terminate(&self) {
        // SAFETY: the handle is open while `self` lives.
        let _ = unsafe { windows::Win32::System::JobObjects::TerminateJobObject(self.handle(), 1) };
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateJobObjectW and is closed once, by the last owner.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.handle()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"{
        "version": 1, "theme": "ocean", "glass": true,
        "fill": "#0B253BB8", "text": "#FFFFFFFF", "subtext": "#FFFFFF99", "accent": "#66CCFFFF",
        "island": { "shape": "floating", "width": 200.0, "height": 34.0, "radius": 17.0, "top": 8.0 },
        "dock": { "shape": "island", "gap": 8.0, "zoom": true }
    }"##;

    #[test]
    fn reads_the_look_pixelperch_writes() {
        let look = parse(SAMPLE).unwrap();
        assert_eq!(look.fill, Color::rgba(0x0B253BB8));
        assert_eq!(look.accent, Color::rgb(0x66CCFF));
        assert_eq!(look.island, Island { shape: Shape::Floating, width: 200., height: 34., radius: 17., top: 8. });
        assert_eq!(look.dock, Dock { notch: false, gap: 8. });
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
        assert_eq!((metrics.top_bar_height, metrics.dock_bottom_margin), (34., 0.));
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

    #[test]
    fn the_island_draws_only_while_it_runs_in_the_full_screen_desktop() {
        let (events, _) = futures::channel::mpsc::unbounded();
        let mut global = PerchGlobal::new(Path::new("does-not-exist"), true, events);
        global.look = parse(SAMPLE).map(Arc::new);
        assert!(global.active().is_none());
        global.running = true;
        assert!(global.active().is_some());
        global.presented = false;
        assert!(global.active().is_none());
    }

    #[test]
    fn an_earlier_runs_report_is_ignored() {
        let (events, _) = futures::channel::mpsc::unbounded();
        let mut global = PerchGlobal::new(Path::new("does-not-exist"), true, events);
        // Switched off and on again: run 1's process ends after run 2's has begun.
        global.run = 2;
        assert!(global.note_running(2, true));
        assert!(!global.note_running(1, false));
        assert!(global.running);
        assert!(global.note_running(2, false));
    }

    #[test]
    fn the_default_look_is_pixelperchs_glass() {
        let look = parse(DEFAULT_LOOK).unwrap();
        assert_eq!((look.accent, bar_height(&look.island)), (Color::rgb(0x2BE4EA), 42.));
    }

    #[test]
    fn the_first_config_is_one_pixelperch_reads() {
        assert!(FIRST_CONFIG.contains("enabled = false") && FIRST_CONFIG.contains("start_with_windows = false"));
    }
}
