//! The shell's shared model. Views hold an `Entity<Store>` and subscribe to the [`StoreEvent`]s they draw, so a
//! change repaints only the views that show it (the projects list never repaints the clock, and so on).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{App, AppContext, Context, Entity, EventEmitter, RenderImage, Window};
use helios_ipc::shell::{RunningApp, ShellMessage, ShellMode};
use smallvec::smallvec;
use windows::Win32::Foundation::HWND;

const STOPPING_TILING: &str = "Stopping tiling; waiting for window release.";
const TILING_STOP_UNCONFIRMED: &str = "Helios could not confirm tiling stopped.";

fn apply_tiling_waiting_report(enabled: bool, waiting: bool, current: &mut bool, notice: &mut Option<String>) -> bool {
    // The worker may have queued this report before the store disabled tiling.
    // It must not replace the current stop notice or an unrelated error.
    if waiting && !enabled {
        return false;
    }
    *current = waiting;
    if waiting {
        *notice =
            Some("The hub is tiling windows in Helios mode. Helios Desktop takes over tiling when it stops.".into());
    }
    true
}

/// Guard exit codes that leave no journal behind: restored (0), the user changed the setting (9) or recovery ran (12).
/// Any other exit may have left its journal for cleanup.
const NO_JOURNAL_EXIT_CODES: [i32; 3] = [0, 9, 12];
/// Exit codes after which cleaning up right away is pointless: the above, and a restore that could not finish because
/// Explorer is missing (10), which keeps its journal for the next start or Return to Windows.
const NO_RETRY_EXIT_CODES: [i32; 4] = [0, 9, 10, 12];

use crate::ipc::ShellIpc;
use crate::media::{MediaCommand, MediaHandle, NowPlaying};
use crate::quick::{AudioWatcher, VolumeChange};
use crate::state::{self, CodingApp, Project, SafeStart, SharedItem, SharedProjects, SharedWorkspace, ShellState};
use crate::wallpaper::{LoadOutcome, Picture, WallpaperSource};
use crate::win32::{self, AppEntry, TaskWindow};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreEvent {
    WorkspaceDrag,
    Mode,
    Windowed,
    Switcher,
    Telemetry,
    Apps,
    Icons,
    Projects,
    Running,
    Drawer,
    /// Home: close overlays and scroll back to the top.
    ResetView,
    Hub,
    /// Bring the shell window forward and optionally switch windowed/desktop mode.
    Present,
    /// Return to Windows: leave the desktop for a minimized window (the takeover is already released).
    ReturnToWindows,
    /// The taskbar takeover moved to another phase (see [`Store::takeover_phase`]).
    Takeover,
    /// The widget layout or the Edit widgets mode changed.
    Widgets,
    WidgetVisibility,
    ShortcutVisibility,
    /// The media session (track, playback state, timeline or art) changed.
    Media,
    /// The default speaker's volume or mute changed (see [`Store::last_volume`]).
    Volume,
    /// The wallpaper source or picture changed.
    Wallpaper,
    /// Something asked for the Control Center (the dock's quick settings button, Quick Access); see
    /// [`Store::control_center_focus`].
    OpenControlCenter,
    /// Something asked for the notification center (the dock's bell, Quick Access).
    OpenNotifications,
    /// Quick Access opened or closed.
    Palette,
    /// `Store::recent_files` was read again.
    RecentFiles,
    /// The power source or battery level changed (see [`Store::battery`] and [`Store::last_power`]).
    Power,
    /// The built-in display's brightness changed (see [`Store::last_brightness`]).
    Brightness,
    /// The input language changed (see [`Store::last_layout`]).
    Keyboard,
    /// The notification-area icons changed, or the Helios tray engaged or let go (see [`Store::tray`]).
    Tray,
    /// The desktop switched to another workspace (emitted with `Apps`); [`Store::workspace_step`] says which way.
    Workspace,
    /// The selected workspace became available or disappeared in a hub snapshot.
    WorkspaceAvailability,
}

/// Where the Control Center puts keyboard focus when something else opens it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ControlCenterFocus {
    /// The first tile.
    #[default]
    First,
    /// The volume slider (Quick Access's Sound command).
    Volume,
}

/// A dock entry: an app with open windows, or a pinned one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockApp {
    /// Stable group key: the AppUserModelID for packaged apps, or the executable path for desktop apps.
    pub key: String,
    pub icon_source: String,
    pinned_exe: Option<String>,
    pub title: String,
    pub windows: Vec<TaskWindow>,
    pub focused: bool,
    pub app: Option<AppEntry>,
}

impl DockApp {
    pub fn id(&self) -> &str {
        &self.key
    }
}

#[derive(Debug, Default)]
pub struct Drawer {
    pub query: String,
    catalog: Arc<[AppEntry]>,
    pub results: Arc<[AppEntry]>,
    pub selected: usize,
}

impl Drawer {
    fn ordered_catalog<'a>(apps: impl Iterator<Item = &'a AppEntry>) -> Arc<[AppEntry]> {
        let mut seen = HashSet::new();
        apps.filter(|app| seen.insert(&app.id)).cloned().collect()
    }

    pub fn set_open(current: &mut Option<Self>, open: bool, apps: impl FnOnce() -> Arc<[AppEntry]>) -> bool {
        if current.is_some() == open {
            return false;
        }
        *current = open.then(|| {
            let catalog = apps();
            Self { results: catalog.clone(), catalog, ..Self::default() }
        });
        true
    }

    /// Navigation, rendering and Enter share one ranked list, even between frames.
    pub fn search(&mut self, query: String) {
        let apps = &self.catalog;
        if query.is_empty() {
            self.results = apps.clone();
            self.selected = 0;
            self.query = query;
            return;
        }
        let mut found: Vec<_> =
            apps.iter().filter_map(|app| crate::palette::score(&query, &app.name).map(|score| (score, app))).collect();
        found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        self.results = found.into_iter().map(|(_, app)| app.clone()).collect();
        self.query = query;
        self.selected = 0;
    }

    pub fn selected_app(&self) -> Option<&AppEntry> {
        self.results.get(self.selected)
    }
}

pub struct Store {
    pub state: ShellState,
    state_path: PathBuf,
    takeover: Option<crate::takeover::Takeover>,
    /// The display scale the takeover was last applied at, for a retry.
    takeover_scale: f32,
    /// Where the taskbar takeover is, as Quick Access and the Helios menu show it.
    pub takeover_phase: crate::takeover::Phase,
    /// Guards this shell released on purpose (generation, process id); their exits are expected.
    takeover_released: Vec<(u64, u32)>,
    /// The process ids of this shell's guards that may have left their journal behind (one exited on its own, or died
    /// while restoring). Each stays until no journal is left, so one guard's failure never hides another's.
    unrecovered_guards: Vec<u32>,
    takeover_events: UnboundedSender<(u64, crate::takeover::GuardEvent)>,
    /// A blocked takeover (the hub's Helios mode has the taskbar) is tried again after this.
    takeover_blocked_until: Option<std::time::Instant>,
    /// Helios Desktop's tiling thread (`tiler_win32.rs`); `None` if it could not start.
    tiler: Option<crate::tiler_win32::TilerThread>,
    /// What tiling is doing, as Quick Access shows it.
    pub tiling: crate::tiler::Status,
    /// The hub's tiler holds the session; this one starts when the hub lets go.
    pub tiling_waiting: bool,
    /// Return to Windows is waiting for the tiler to confirm it stopped before it reports success.
    leaving_windows: Option<u64>,
    /// Identifies the latest tiling stop request.
    tiling_stop_generation: u64,
    /// Counts the tiling states sent to hubs (`ShellMessage::Tiling::revision`).
    tiling_revision: u64,
    pub apps: Vec<AppEntry>,
    pub apps_loaded: bool,
    /// `shell:Recent`, newest first; read again each time Quick Access opens.
    pub recent_files: Vec<crate::system_search::RecentFile>,
    /// Counts reads of `recent_files`; see `load_recent_files`.
    recent_read: u64,
    pub icons: HashMap<String, Option<Arc<RenderImage>>>,
    icon_requests: UnboundedSender<(String, String, i32)>,
    icon_edge: i32,
    pub projects: Vec<Project>,
    /// The hub's workspaces, the desktops in the dock (empty without the hub's snapshot).
    pub workspaces: Vec<SharedWorkspace>,
    /// The direction of the last workspace switch in the dock's order: -1 to the left, 1 to the right.
    pub workspace_step: i8,
    pub workspace_drag: (f32, Option<f32>),
    workspace_request: u64,
    project_read: u64,
    shared_projects_loaded: bool,
    pub coding_app: Option<CodingApp>,
    pending_projects: VecDeque<(u64, String, bool)>,
    next_project_edit: u64,
    project_edit_session: Option<u64>,
    pub dock: Rc<[DockApp]>,
    windows: Vec<TaskWindow>,
    pub drawer: Option<Drawer>,
    /// Quick Access is open.
    pub overview: bool,
    pub palette_open: bool,
    /// The window that was in front when the Quick Access shortcut brought the shell forward. Escape gives the
    /// foreground back to it; launching or switching to something else forgets it.
    pub summoned_from: Option<isize>,
    /// Incremented whenever the summon/interaction context changes, so async commands (like Mute) do not
    /// return focus after the user has reopened Quick Access or moved on inside Helios.
    pub summon_generation: u64,
    pub control_center_focus: ControlCenterFocus,
    /// The Quick Access shortcut as hints write it (`Alt+Space`), while it is registered system-wide.
    pub quick_access_hotkey: Option<String>,
    /// The in-window Quick Access shortcut (`Alt+Space` when global succeeded, or the local fallback like
    /// `Ctrl+Shift+P` when disabled, invalid, conflicting or taken by another app).
    pub quick_access_local_shortcut: Option<String>,
    theme_preset_task: Option<gpui::Task<()>>,
    pub hub: Option<String>,
    hub_sessions: BTreeMap<u64, String>,
    workspace_edit: Option<(u64, u64)>,
    workspace_edit_number: u64,
    pub ipc: Option<ShellIpc>,
    pub hwnd: Option<HWND>,
    /// The shell raised the touch keyboard for a search field (and puts it away when the field closes).
    touch_keyboard: crate::touch::Keyboard,
    pending_present: Option<Option<bool>>,
    pub notice: Option<String>,
    /// Edit widgets mode: widgets can be dragged, and hidden ones added.
    pub editing_widgets: bool,
    stage_baseline: Option<state::SavedLayout>,
    pub stage_display: String,
    pub stage_target: Option<String>,
    /// A temporary distraction-free view. The saved layout is untouched.
    pub widgets_collapsed: bool,
    /// The widget canvas's size in cells, as last laid out. Layout edits are checked against it.
    pub widget_canvas: (u8, u8),
    /// The current media session, pushed by [`crate::media`].
    pub now_playing: Option<NowPlaying>,
    media: Option<MediaHandle>,
    /// The latest volume change Core Audio reported.
    pub last_volume: Option<VolumeChange>,
    /// The battery as last read, `None` on a PC without one.
    pub battery: Option<crate::quick::Battery>,
    /// The built-in panel's brightness as Windows last reported it; the first report (at registration) is the baseline.
    pub last_brightness: Option<u8>,
    /// The input language last reported (a layout handle's language) and how the pill names it.
    pub last_layout: Option<(u16, crate::keyboard::Layout)>,
    /// What the last power change was worth saying, if anything.
    pub last_power: Option<crate::power::PowerNotice>,
    _audio_watcher: Option<AudioWatcher>,
    /// While the Control Center is open its own slider shows the volume, so the OSD stays away.
    pub control_center_open: bool,
    /// The decoded Windows wallpaper, while [`ShellState::wallpaper`] asks for it.
    pub wallpaper: Option<Picture>,
    wallpaper_read: u64,
    wallpaper_watched: Vec<PathBuf>,
    wallpaper_poke: Option<UnboundedSender<()>>,
    _wallpaper_watcher: Option<notify::RecommendedWatcher>,
    /// The apps' notification-area icons, while the Helios tray is engaged (`tray.rs`); empty otherwise.
    pub tray: Rc<[crate::tray::TrayItem]>,
    /// Helios is the tray: Explorer's taskbar is hidden and the bar shows the icons.
    pub tray_engaged: bool,
    /// Decoded tray icons, kept while the same pixels are in use.
    tray_images: HashMap<crate::tray::TrayKey, (Arc<crate::tray::TrayIcon>, Arc<RenderImage>)>,
    pub tray_thread: Option<crate::tray::TrayThread>,
}

impl EventEmitter<StoreEvent> for Store {}

/// How many recent files Quick Access searches.
const RECENT_FILES: usize = 40;
/// What a failed Ink / Blue Space switch says first, so a later success can take that notice (and only that one) down.
const SWITCH_FAILED: &str = "Could not switch to ";

/// Apps that go on a fresh desktop, in this order, when they are installed.
const STARTER_APPS: &[&str] = &[
    "T3 Code",
    "ChatGPT",
    "Claude",
    "Cursor",
    "Visual Studio Code",
    "Terminal",
    "File Explorer",
    "Spotify",
    "Steam",
    "Xbox",
    "Discord",
    "Microsoft Edge",
    "Google Chrome",
    "Firefox",
    "Obsidian",
    "Notion",
];
fn skip_app(name: &str) -> bool {
    let lower = name.to_lowercase();
    ["uninstall", "readme", "documentation", "help and support", "release notes", "website", "license"]
        .iter()
        .any(|word| lower.contains(word))
}

// The dock can render before AppsFolder enumeration completes. The first
// request is cached by app ID, so use the packaged logo from the first frame.
fn task_icon_source(app: Option<&AppEntry>, app_id: Option<&str>, exe: &str) -> String {
    if let Some(app) = app {
        return app.launch_uri();
    }
    match app_id {
        Some(id) if !id.is_empty() => format!(r"shell:AppsFolder\{id}"),
        _ => exe.to_owned(),
    }
}

// Cover the lifted dock artwork and custom grid icon sizes without asking
// for a 256 px shell bitmap on every low-density display.
fn icon_edge(scale: f32, plate: f32) -> i32 {
    let physical = (plate - 8.).max(41.) * scale;
    if physical <= 64. {
        64
    } else if physical <= 96. {
        96
    } else {
        128
    }
}

impl Store {
    /// `restarted`: Windows restarted the shell after a crash, so it starts safe (see [`ShellState::safe_start`]).
    pub fn new(data_dir: &Path, ipc: Option<ShellIpc>, restarted: bool, cx: &mut Context<Self>) -> Self {
        let state_path = data_dir.join(state::FILE_NAME);
        let (mut state, quarantined) = ShellState::load_checked(&state_path);
        let file_name = |path: &Path| path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let notice = if let Some(aside) = quarantined {
            Some(format!(
                "shell-state.json could not be read, so the desktop starts fresh. The old file is kept as {}.",
                file_name(&aside)
            ))
        } else if restarted {
            // Before anything reads the wallpaper or the widgets.
            let log = crate::crash::LOG_FILE_NAME;
            Some(match state.safe_start(&state_path) {
                SafeStart::Kept(kept) => format!(
                    "Helios Desktop restarted after a problem, with the default wallpaper and widgets. Details are in \
                     {log}. Your previous settings are kept in {}.",
                    file_name(&kept)
                ),
                SafeStart::Reset => format!(
                    "Helios Desktop restarted after a problem, with the default wallpaper and widgets. Details are in \
                     {log}."
                ),
                SafeStart::NotKept(error) => {
                    eprintln!("helios-gpui-shell: could not copy the settings aside ({error}); keeping them unchanged");
                    format!(
                        "Helios Desktop restarted after a problem. Your settings could not be backed up, so they are \
                         unchanged. Details are in {log}."
                    )
                }
            })
        } else {
            None
        };
        let (icon_requests, icon_jobs) = unbounded::<(String, String, i32)>();
        let (icon_results, mut icon_done) = unbounded::<(String, i32, Option<win32::IconPixels>)>();
        std::thread::Builder::new()
            .name("helios-shell-icons".into())
            .spawn(move || {
                win32::with_sta(|| {
                    let jobs = futures::executor::block_on_stream(icon_jobs);
                    for (key, source, edge) in jobs {
                        let _ = icon_results.unbounded_send((key, edge, win32::shell_icon(&source, edge)));
                    }
                })
            })
            .expect("icon thread starts");
        cx.spawn(async move |this, cx| {
            while let Some((key, edge, pixels)) = icon_done.next().await {
                let image = pixels.and_then(|p| {
                    let buffer = image::RgbaImage::from_raw(p.width, p.height, p.bgra)?;
                    Some(Arc::new(RenderImage::new(smallvec![image::Frame::new(buffer)])))
                });
                if this
                    .update(cx, |store, cx| {
                        if edge != store.icon_edge {
                            return;
                        }
                        store.icons.insert(key, image);
                        cx.emit(StoreEvent::Icons);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let (takeover_events, mut guard_events) = unbounded::<(u64, crate::takeover::GuardEvent)>();
        cx.spawn(async move |this, cx| {
            while let Some((generation, event)) = guard_events.next().await {
                if this.update(cx, |store, cx| store.takeover_event(generation, event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // Helios Recovery ran: the takeover stays off until the user turns it on again (which clears the marker).
        let mut notice = notice;
        if state.replace_taskbar && data_dir.join(crate::takeover::RECOVERED_FILE_NAME).exists() {
            state.replace_taskbar = false;
            let saved = state.save(&state_path);
            notice = Some(
                "Helios Recovery brought back the Windows taskbar, so Replace the Windows taskbar is off. Turn it on \
                 again from Quick Access when you want it."
                    .into(),
            );
            if let Err(error) = saved {
                notice =
                    Some(format!("Recovery disabled taskbar replacement but could not save shell-state.json: {error}"));
            }
        }
        // A shell and guard that both died leave their record behind; with the takeover off nobody would adopt it.
        if !state.replace_taskbar {
            crate::takeover::recover_in_background(data_dir, vec![vec!["--only-stale".into()]]);
        }

        // Tiling: one thread for the session, off until the setting is on. It waits for the hub's tiler to let go.
        let (tiling_reports, mut tiling_events) = unbounded::<crate::tiler_win32::Report>();
        let tiler = match crate::tiler_win32::start(
            data_dir.to_path_buf(),
            state.tiling_gaps.clone(),
            state.workspace.clone(),
            tiling_reports,
        ) {
            Ok(tiler) => Some(tiler),
            Err(error) => {
                eprintln!("helios-gpui-shell: window tiling could not start: {error}");
                None
            }
        };
        if state.tiling
            && let Some(tiler) = &tiler
        {
            tiler.send(crate::tiler_win32::Request::Enable);
        }
        cx.spawn(async move |this, cx| {
            while let Some(report) = tiling_events.next().await {
                if this.update(cx, |store, cx| store.tiling_report(report, cx)).is_err() {
                    return;
                }
            }
            // The worker can exit after accepting a stop but before processing it.
            let _ = this.update(cx, |store, cx| {
                if store.notice.as_deref() == Some(STOPPING_TILING) {
                    store.notice = Some(TILING_STOP_UNCONFIRMED.into());
                    cx.emit(StoreEvent::Hub);
                }
            });
        })
        .detach();

        let mut store = Self {
            tiler,
            tiling: crate::tiler::Status::default(),
            tiling_waiting: false,
            leaving_windows: None,
            tiling_stop_generation: 0,
            tiling_revision: 0,
            projects: Vec::new(),
            workspaces: Vec::new(),
            workspace_step: 0,
            workspace_drag: (0., None),
            workspace_request: 0,
            project_read: 0,
            shared_projects_loaded: false,
            coding_app: None,
            pending_projects: VecDeque::new(),
            next_project_edit: 0,
            project_edit_session: None,
            state,
            state_path,
            takeover: None,
            takeover_scale: 1.0,
            takeover_phase: crate::takeover::Phase::Off,
            takeover_released: Vec::new(),
            unrecovered_guards: Vec::new(),
            takeover_events,
            takeover_blocked_until: None,
            apps: Vec::new(),
            apps_loaded: false,
            recent_files: Vec::new(),
            recent_read: 0,
            icons: HashMap::new(),
            icon_requests,
            icon_edge: 64,
            dock: Rc::default(),
            windows: Vec::new(),
            drawer: None,
            overview: false,
            palette_open: false,
            summoned_from: None,
            summon_generation: 0,
            control_center_focus: ControlCenterFocus::First,
            quick_access_hotkey: None,
            quick_access_local_shortcut: None,
            theme_preset_task: None,
            hub: None,
            hub_sessions: BTreeMap::new(),
            workspace_edit: None,
            workspace_edit_number: 0,
            ipc,
            hwnd: None,
            touch_keyboard: crate::touch::Keyboard::default(),
            pending_present: None,
            notice,
            editing_widgets: false,
            stage_baseline: None,
            stage_display: String::new(),
            stage_target: None,
            widgets_collapsed: false,
            widget_canvas: (3, 5),
            now_playing: None,
            media: None,
            last_volume: None,
            battery: crate::quick::battery(),
            last_power: None,
            _audio_watcher: None,
            control_center_open: false,
            wallpaper: None,
            wallpaper_read: 0,
            wallpaper_watched: Vec::new(),
            wallpaper_poke: None,
            _wallpaper_watcher: None,
            last_brightness: None,
            last_layout: None,
            tray: Rc::from(Vec::new()),
            tray_engaged: false,
            tray_images: HashMap::new(),
            tray_thread: None,
        };
        store.read_projects(cx);
        store.load_apps(cx);
        store.watch_media(cx);
        store.watch_volume(cx);
        store.watch_wallpaper(cx);
        store.read_wallpaper(cx);
        store
    }

    fn save(&mut self) {
        if let Err(error) = self.state.save_committed(&self.state_path, self.stage_baseline.as_ref()) {
            self.notice = Some(format!("Could not save shell-state.json: {error}"));
        }
    }

    fn load_apps(&mut self, cx: &mut Context<Self>) {
        let (sender, receiver) = futures::channel::oneshot::channel();
        std::thread::Builder::new()
            .name("helios-shell-apps".into())
            .spawn(move || {
                let _ = sender.send(win32::with_sta(win32::list_apps));
            })
            .expect("app scan thread starts");
        cx.spawn(async move |this, cx| {
            let Ok(mut apps) = receiver.await else { return };
            apps.retain(|app| !skip_app(&app.name));
            apps.sort_by_key(|app| app.name.to_lowercase());
            let mut ids = HashSet::new();
            apps.retain(|app| ids.insert(app.id.clone()));
            let _ = this.update(cx, |store, cx| {
                if store.state.pinned_apps.is_none() {
                    let mut pins: Vec<_> = STARTER_APPS
                        .iter()
                        .filter_map(|name| apps.iter().find(|a| a.name.eq_ignore_ascii_case(name)))
                        .map(|a| a.id.clone())
                        .collect();
                    if pins.len() < 8 {
                        for app in apps.iter().take(16) {
                            if !pins.contains(&app.id) {
                                pins.push(app.id.clone());
                            }
                        }
                    }
                    store.state.pinned_apps = Some(pins);
                    if store.state.dock_apps.is_empty() {
                        store.state.dock_apps = ["File Explorer", "Terminal"]
                            .iter()
                            .filter_map(|name| apps.iter().find(|a| a.name.eq_ignore_ascii_case(name)))
                            .map(|a| a.id.clone())
                            .collect();
                    }
                    store.save();
                }
                store.apps = apps;
                store.refresh_drawer();
                store.apps_loaded = true;
                store.update_dock(cx);
                cx.emit(StoreEvent::Apps);
            });
        })
        .detach();
    }

    pub fn app(&self, id: &str) -> Option<&AppEntry> {
        self.apps.iter().find(|a| a.id == id)
    }

    /// The desktop's tiles: the active workspace's items, or the apps pinned to the desktop.
    pub fn desktop_apps(&self) -> Vec<AppEntry> {
        if let Some(workspace) = self.active_workspace() {
            return workspace_entries(&workspace.items, &self.apps);
        }
        self.state.pinned_apps.as_deref().unwrap_or_default().iter().filter_map(|id| self.app(id)).cloned().collect()
    }

    /// The workspace the desktop shows, while the hub still has it.
    pub fn active_workspace(&self) -> Option<&SharedWorkspace> {
        self.state.active_workspace(&self.workspaces)
    }

    pub fn show_grid(&self) -> bool {
        self.state.show_grid()
    }

    /// Selects the workspace for windows, the app catalog and optional shortcuts (`None`: the apps pinned to the desktop).
    pub fn set_workspace(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if !workspace_exists(&self.workspaces, id.as_deref()) {
            self.notice = Some("Workspace unavailable. Open the workspace list and try again.".into());
            cx.emit(StoreEvent::Hub);
            return;
        }
        if self.state.workspace != id {
            let from = self.workspace_index(self.active_workspace().map(|w| w.id.as_str()));
            let to = self.workspace_index(id.as_deref());
            self.workspace_step = if to >= from { 1 } else { -1 };
            if !self.state.windowed
                && let Some(tiler) = &self.tiler
            {
                self.workspace_request = self.workspace_request.wrapping_add(1);
                tiler.send(crate::tiler_win32::Request::Switch(self.workspace_request, id.clone()));
            }
            self.state.workspace = id;
            self.refresh_drawer();
            self.save();
            // The content changes now; the views only animate the change.
            cx.emit(StoreEvent::Apps);
            cx.emit(StoreEvent::Workspace);
        }
    }

    /// Where a desktop sits in the dock's row: Desktop (`None`) first, then the hub's workspaces in order.
    pub fn workspace_index(&self, id: Option<&str>) -> usize {
        id.and_then(|id| self.workspaces.iter().position(|w| w.id == id)).map_or(0, |index| index + 1)
    }

    /// Apps for the Quick launch widget: the dock's pins first, then the desktop's, without repeats.
    pub fn quick_launch_apps(&self, count: usize) -> Vec<AppEntry> {
        let mut ids: Vec<&String> = Vec::new();
        for id in self.state.dock_apps.iter().chain(self.state.pinned_apps.as_deref().unwrap_or_default()) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids.into_iter().filter_map(|id| self.app(id)).take(count).cloned().collect()
    }

    /// Upgrade only when needed. Moving back to a smaller display can reuse the sharper cache.
    pub fn fit_icons(&mut self, scale: f32, plate: f32, window: &mut Window, cx: &mut Context<Self>) {
        let edge = icon_edge(scale, plate);
        if edge > self.icon_edge {
            self.icon_edge = edge;
            for image in self.icons.drain().filter_map(|(_, image)| image) {
                let _ = window.drop_image(image);
            }
            cx.emit(StoreEvent::Icons);
        }
    }

    /// The icon for `key`, asking the icon thread for it the first time.
    pub fn icon(&mut self, key: &str, source: &str) -> Option<Arc<RenderImage>> {
        match self.icons.get(key) {
            Some(icon) => icon.clone(),
            None => {
                self.icons.insert(key.to_string(), None);
                let _ = self.icon_requests.unbounded_send((key.to_string(), source.to_string(), self.icon_edge));
                None
            }
        }
    }

    pub fn set_mode(&mut self, mode: ShellMode, cx: &mut Context<Self>) {
        if self.state.mode == mode {
            return;
        }
        if mode != ShellMode::Work {
            crate::switcher::suspend(cx);
        }
        self.state.mode = mode;
        self.sync_native_dock(cx);
        self.save();
        self.send(ShellMessage::Mode { mode });
        cx.emit(StoreEvent::Mode);
    }

    pub fn select_mode(&mut self, mode: ShellMode, cx: &mut Context<Self>) {
        let destination = match mode {
            ShellMode::Work => None,
            ShellMode::Play => Some("helios-launcher://play"),
            ShellMode::Games => Some("helios-launcher://library"),
        };
        // Protocol activation also redirects to the running hub. A stale pipe session cannot swallow a click.
        if let Some(uri) = destination
            && let Err(error) = win32::shell_open(uri, None, None, None)
        {
            self.notice = Some(format!("Could not open Helios Launcher: {error}"));
            cx.emit(StoreEvent::Hub);
            return;
        }
        if self.notice.take().is_some() {
            cx.emit(StoreEvent::Hub);
        }
        self.set_mode(mode, cx);
    }

    /// Turns PixelPerch's island on or off; off, the bar shows its own clock again.
    pub fn toggle_island(&mut self, cx: &mut Context<Self>) {
        self.state.island = !self.state.island;
        self.save();
        if !self.state.island {
            crate::pixelperch::set_enabled(false, cx);
        }
        self.sync_native_dock(cx);
        if self.state.island {
            crate::pixelperch::set_enabled(true, cx);
        }
        cx.emit(StoreEvent::Telemetry);
    }

    pub fn toggle_native_dock(&mut self, cx: &mut Context<Self>) {
        if !self.state.native_dock && crate::pixelperch::separate_copy_running() {
            self.notice =
                Some("Close the separately running PixelPerch before using Helios's native dock preview.".into());
            cx.emit(StoreEvent::Hub);
            return;
        }
        self.state.native_dock = !self.state.native_dock;
        crate::pixelperch::retry_native_dock(cx);
        self.save();
        self.sync_native_dock(cx);
        if self.state.native_dock && !self.native_dock_allowed() {
            self.notice = Some("PixelPerch dock preview needs the full-screen Work desktop, top bar above (not Kairos), Islands bottom dock with zero stage margin, island and confirmed taskbar takeover.".into());
            cx.emit(StoreEvent::Hub);
        }
        cx.emit(StoreEvent::Telemetry);
    }

    fn native_dock_allowed(&self) -> bool {
        let layout = self.state.stage.layout(&self.stage_display);
        native_dock_allowed(
            &self.state,
            layout,
            self.editing_widgets,
            self.takeover.is_some() && self.takeover_phase == crate::takeover::Phase::Active,
        )
    }

    fn sync_native_dock(&self, cx: &mut Context<Self>) {
        if self.takeover.is_none() || self.takeover_phase != crate::takeover::Phase::Active {
            crate::pixelperch::guard_released(cx);
        }
        crate::pixelperch::set_native_dock(self.native_dock_allowed(), cx);
    }

    pub fn toggle_desktop_alt_tab(&mut self, cx: &mut Context<Self>) {
        self.state.desktop_alt_tab = !self.state.desktop_alt_tab;
        if !self.state.desktop_alt_tab {
            crate::switcher::suspend(cx);
        }
        self.save();
        cx.emit(StoreEvent::Switcher);
    }

    pub fn configure_dock(&mut self, edit: impl FnOnce(&mut state::DockPreferences), cx: &mut Context<Self>) {
        edit(&mut self.state.dock);
        self.save();
        let preferences = self.state.dock;
        cx.defer(move |cx| {
            cx.global_mut::<crate::theme::ThemeGlobal>().dock_preferences = preferences;
            crate::views::recompose_theme(cx);
        });
    }

    pub fn toggle_telemetry(&mut self, cx: &mut Context<Self>) {
        self.state.telemetry_visible = !self.state.telemetry_visible;
        self.save();
        cx.emit(StoreEvent::Telemetry);
    }

    /// Switches between the desktop (frameless, the whole monitor, out of Alt+Tab) and a preview window.
    pub fn toggle_windowed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_windowed(!self.state.windowed, window, cx);
    }

    pub fn set_windowed(&mut self, windowed: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.windowed == windowed {
            return;
        }
        if windowed {
            crate::switcher::suspend(cx);
            if let Some(tiler) = &self.tiler {
                tiler.send(crate::tiler_win32::Request::ReleaseWindows);
            }
        }
        if !windowed && let Some(tiler) = &self.tiler {
            // Preview changes selection only. Adopt it before the next real switch.
            self.workspace_request = self.workspace_request.wrapping_add(1);
            tiler.send(crate::tiler_win32::Request::AdoptPreview(self.state.workspace.clone()));
        }
        self.state.windowed = windowed;
        self.save();
        crate::crash::set_presentation(windowed);
        // Leave the desktop z-order rules before GPUI resizes the window, so the preview does not open behind apps.
        if let Some(hwnd) = self.hwnd.filter(|_| windowed) {
            crate::zorder::set_desktop(hwnd, false);
        }
        window.toggle_fullscreen();
        if let Some(hwnd) = self.hwnd {
            win32::style_shell_window(hwnd, !self.state.windowed);
        }
        self.apply_takeover(window.scale_factor(), cx);
        cx.emit(StoreEvent::Windowed);
    }

    pub(crate) fn data_dir(&self) -> PathBuf {
        self.state_path.parent().map(Path::to_path_buf).unwrap_or_default()
    }

    fn set_takeover_phase(&mut self, phase: crate::takeover::Phase, cx: &mut Context<Self>) {
        if self.takeover_phase != phase {
            if self.takeover_phase == crate::takeover::Phase::Active
                && let Some(tiler) = &self.tiler
            {
                tiler.send(crate::tiler_win32::Request::ReleaseWindows);
            }
            if let Some(tiler) = &self.tiler {
                tiler.send(crate::tiler_win32::Request::TaskbarGuard(phase == crate::takeover::Phase::Active));
            }
            self.takeover_phase = phase;
            self.sync_native_dock(cx);
            cx.emit(StoreEvent::Takeover);
        }
    }

    /// Restores Windows from the record a dead guard left, in the background. Only that guard's record: by the time
    /// the cleanup runs, a newer takeover may own the journal, and it is not this cleanup's to release. With no guard
    /// of this shell's on record, only a stale record (owner and guard both gone) is touched.
    fn recover_abandoned(&mut self) {
        // No journal left: every guard on record has been dealt with.
        if !self.data_dir().join(crate::takeover::RECORD_FILE_NAME).exists() {
            self.unrecovered_guards.clear();
        }
        // The restore's outcome is not read here, so each guard stays on record until its journal is gone: a restore
        // that came back incomplete (Explorer not answering) is retried by the next call. The guard restores only a
        // record that names the pid it is given, so a newer takeover's journal is never touched.
        let runs = if self.unrecovered_guards.is_empty() {
            vec![vec!["--only-stale".into()]]
        } else {
            self.unrecovered_guards
                .iter()
                .map(|pid| vec!["--guard".into(), pid.to_string(), "--no-marker".into()])
                .collect()
        };
        crate::takeover::recover_in_background(&self.data_dir(), runs);
    }

    fn remember_unrecovered(&mut self, pid: u32) {
        if !self.unrecovered_guards.contains(&pid) {
            self.unrecovered_guards.push(pid);
        }
    }

    /// Releases the running guard (it restores Windows and exits; its exit is expected).
    fn release_takeover(&mut self, cx: &mut Context<Self>) {
        if let Some(takeover) = self.takeover.take() {
            self.sync_native_dock(cx);
            self.takeover_released.push((takeover.generation, takeover.guard_pid));
            if let Some(tiler) = &self.tiler {
                tiler.send(crate::tiler_win32::Request::GuardDraining(true));
            }
            drop(takeover);
            self.set_takeover_phase(crate::takeover::Phase::Restoring, cx);
        }
    }

    /// Starts or stops replacing Explorer's taskbar to match the setting and the presentation.
    pub fn apply_takeover(&mut self, scale: f32, cx: &mut Context<Self>) {
        use crate::takeover::Phase;
        self.takeover_scale = scale;
        self.sync_native_dock(cx);
        let wanted = self.state.replace_taskbar && !self.state.windowed;
        let reserve = crate::takeover::reserve(
            &crate::theme::theme(cx).metrics,
            scale,
            self.state.stage.layout(&self.stage_display),
        );
        if self.takeover.as_ref().is_some_and(|current| !wanted || current.reserve() != reserve) {
            self.release_takeover(cx);
        }
        if !wanted {
            self.takeover_blocked_until = None;
            if self.takeover.is_none() && matches!(self.takeover_phase, Phase::Blocked(_) | Phase::Preparing) {
                self.set_takeover_phase(Phase::Off, cx);
            }
            return;
        }
        if self.takeover.is_some() || self.takeover_blocked_until.is_some_and(|until| std::time::Instant::now() < until)
        {
            return;
        }
        match crate::takeover::Takeover::start(&self.data_dir(), reserve, self.takeover_events.clone()) {
            Ok(takeover) => {
                self.takeover = Some(takeover);
                self.set_takeover_phase(Phase::Preparing, cx);
            }
            Err(error) => {
                self.notice = Some(format!("Could not replace the Windows taskbar: {error}"));
                self.set_takeover_phase(Phase::Blocked(error.to_string()), cx);
                cx.emit(StoreEvent::Hub);
            }
        }
    }

    /// What the guard reported. Stale generations (a guard released long ago) only finish their restore.
    fn takeover_event(&mut self, generation: u64, event: crate::takeover::GuardEvent, cx: &mut Context<Self>) {
        use crate::takeover::{FailureBudget, GuardEvent, Phase, Reaction};
        let current = self.takeover.as_ref().is_some_and(|t| t.generation == generation);
        let asked = match self.takeover_released.iter().position(|&(g, _)| g == generation) {
            Some(index) => {
                if let GuardEvent::Exited(code) = event {
                    let (_, pid) = self.takeover_released.remove(index);
                    if self.takeover_released.is_empty()
                        && let Some(tiler) = &self.tiler
                    {
                        tiler.send(crate::tiler_win32::Request::GuardDraining(false));
                    }
                    // Released, but it died before finishing the restore: its journal is still there. Keep its
                    // process id for scoped cleanup (the shell is alive, so its record is not "stale"), and clean up now.
                    if !NO_JOURNAL_EXIT_CODES.contains(&code) {
                        self.remember_unrecovered(pid);
                        if !NO_RETRY_EXIT_CODES.contains(&code) {
                            self.recover_abandoned();
                        }
                    }
                }
                true
            }
            None => false,
        };
        // A released guard only finishes its restore: its late ack or timeout says nothing about the current one.
        if !current && (!asked || !matches!(event, GuardEvent::Exited(_))) {
            return;
        }
        let mut budget = FailureBudget { failures: self.state.takeover_failures };
        let reaction = crate::takeover::react(event, asked, &mut budget);
        if budget.failures != self.state.takeover_failures {
            self.state.takeover_failures = budget.failures;
            self.save();
        }
        if current && matches!(event, GuardEvent::Exited(_)) {
            // Gone on its own: nothing left to release, but its record may be left for cleanup.
            // An earlier unrecovered guard stays on record beside this one.
            if let Some(takeover) = self.takeover.take() {
                self.remember_unrecovered(takeover.guard_pid);
                self.sync_native_dock(cx);
            }
        }
        match reaction {
            Reaction::Confirmed => {
                self.takeover_blocked_until = None;
                self.set_takeover_phase(Phase::Active, cx);
                if self.state.island
                    && let Some(takeover) = &self.takeover
                {
                    crate::pixelperch::align_with_bar(takeover.reserve()[0]);
                }
            }
            Reaction::Retry => {
                self.release_takeover(cx);
                self.set_takeover_phase(Phase::Preparing, cx);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                    let _ = this.update(cx, |store, cx| store.apply_takeover(store.takeover_scale, cx));
                })
                .detach();
            }
            Reaction::Blocked(why) => {
                self.release_takeover(cx);
                self.takeover_blocked_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(30));
                self.notice = Some(why.clone());
                self.set_takeover_phase(Phase::Blocked(why), cx);
                cx.emit(StoreEvent::Hub);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(31)).await;
                    let _ = this.update(cx, |store, cx| store.apply_takeover(store.takeover_scale, cx));
                })
                .detach();
            }
            Reaction::TurnOff { why, windowed } => {
                self.state.replace_taskbar = false;
                self.save();
                self.release_takeover(cx);
                // A guard that died without restoring (killed) left its record: put Windows back from it now.
                if matches!(event, GuardEvent::Exited(code) if !NO_RETRY_EXIT_CODES.contains(&code)) {
                    self.recover_abandoned();
                }
                eprintln!("helios-gpui-shell: {why}");
                self.notice = Some(why);
                self.set_takeover_phase(Phase::Off, cx);
                cx.emit(StoreEvent::Hub);
                if windowed && !self.state.windowed {
                    cx.emit(StoreEvent::ReturnToWindows);
                }
            }
            Reaction::Nothing => {
                if self.takeover.is_none() {
                    self.set_takeover_phase(Phase::Off, cx);
                }
            }
        }
    }

    pub fn toggle_replace_taskbar(&mut self, scale: f32, cx: &mut Context<Self>) {
        self.state.replace_taskbar = !self.state.replace_taskbar;
        if self.state.replace_taskbar {
            // Turned on by the user: a fresh start, whatever Recovery or a failure budget decided before.
            if let Err(error) = std::fs::remove_file(self.data_dir().join(crate::takeover::RECOVERED_FILE_NAME))
                && error.kind() != std::io::ErrorKind::NotFound
            {
                self.state.replace_taskbar = false;
                self.notice = Some(format!("Taskbar replacement is off. Could not clear the recovery marker: {error}"));
                cx.emit(StoreEvent::Hub);
                return;
            }
            self.state.takeover_failures = 0;
            self.takeover_blocked_until = None;
        }
        self.save();
        self.apply_takeover(scale, cx);
    }

    fn tiling_report(&mut self, report: crate::tiler_win32::Report, cx: &mut Context<Self>) {
        use crate::tiler_win32::Report;
        match report {
            Report::SwitchRejected { sequence, requested, active } => {
                if sequence == self.workspace_request && !self.state.windowed && self.state.workspace == requested {
                    self.state.workspace = active.filter(|id| self.workspaces.iter().any(|w| w.id == *id));
                    self.refresh_drawer();
                    self.save();
                    cx.emit(StoreEvent::Apps);
                    cx.emit(StoreEvent::Workspace);
                }
                return;
            }
            Report::WorkspaceChanged => {
                self.refresh_windows_now(cx);
                return;
            }
            Report::Status(status) => {
                self.tiling = status;
                let message = self.tiling_message();
                self.send(message);
            }
            Report::Notice(text) => self.notice = Some(text),
            Report::Stopped(generation) => {
                if generation != self.tiling_stop_generation {
                    return;
                }
                if self.leaving_windows == Some(generation) {
                    self.finish_return_to_windows(true, cx);
                    return;
                }
                if !self.state.tiling && self.notice.as_deref() == Some(STOPPING_TILING) {
                    self.notice = Some("Tiling stopped.".into());
                }
            }
            Report::WaitingForHub(waiting) => {
                if !apply_tiling_waiting_report(self.state.tiling, waiting, &mut self.tiling_waiting, &mut self.notice)
                {
                    return;
                }
            }
            Report::Requested(command) => {
                self.tiling_command(command, cx);
                return;
            }
            Report::ShortcutsTaken(taken) => {
                self.notice = Some(format!(
                    "Another app already uses {}, so that tiling shortcut stays with it.",
                    taken.join(" and ")
                ));
            }
        }
        cx.emit(StoreEvent::Hub);
    }

    fn tiling_message(&mut self) -> ShellMessage {
        self.tiling_revision += 1;
        ShellMessage::Tiling {
            revision: self.tiling_revision,
            active: self.tiling.active,
            paused: self.tiling.paused,
            windows: u32::try_from(self.tiling.windows).unwrap_or(u32::MAX),
            workspace: self.tiling.workspace.clone(),
        }
    }

    fn next_tiling_stop(&mut self) -> u64 {
        self.tiling_stop_generation = self.tiling_stop_generation.wrapping_add(1);
        self.tiling_stop_generation
    }

    /// Turns Helios Desktop's tiling on or off. Off hands every window back where it was, unless it moved since.
    pub fn toggle_tiling(&mut self, cx: &mut Context<Self>) {
        self.state.tiling = !self.state.tiling;
        self.save();
        use crate::tiler_win32::Request;
        let request = if self.state.tiling {
            Request::Enable
        } else {
            self.tiling = crate::tiler::Status::default();
            self.tiling_waiting = false;
            Request::Stop(self.next_tiling_stop())
        };
        self.notice = Some(match &self.tiler {
            Some(tiler) if tiler.try_send(request).is_ok() => {
                if self.state.tiling {
                    format!("Tiling app windows. {}", crate::tiler_win32::SHORTCUTS_HELP)
                } else {
                    STOPPING_TILING.into()
                }
            }
            Some(_) if !self.state.tiling => TILING_STOP_UNCONFIRMED.into(),
            _ => "Window tiling is not available in this session.".into(),
        });
        cx.emit(StoreEvent::Hub);
    }

    /// Steps the space between tiles: none, small, medium, large.
    pub fn cycle_tiling_gaps(&mut self, cx: &mut Context<Self>) {
        const STEPS: [&str; 4] = ["none", "small", "medium", "large"];
        let index = STEPS.iter().position(|s| *s == self.state.tiling_gaps).map_or(1, |i| (i + 1) % STEPS.len());
        self.state.tiling_gaps = STEPS[index].into();
        self.save();
        if let Some(tiler) = &self.tiler {
            tiler.send(crate::tiler_win32::Request::Gaps(self.state.tiling_gaps.clone()));
        }
        self.notice = Some(format!("Tile gaps: {}", self.state.tiling_gaps));
        cx.emit(StoreEvent::Hub);
    }

    /// Turns the Helios tray on or off (`trayIcons` in `shell-state.json`).
    pub fn toggle_tray_icons(&mut self, cx: &mut Context<Self>) {
        use crate::tray::TrayMode;
        self.state.tray_icons =
            if self.state.tray_icons == TrayMode::Off { TrayMode::WhenTaskbarHidden } else { TrayMode::Off };
        self.save();
        crate::tray::set_mode(self.state.tray_icons);
        self.notice = Some(match self.state.tray_icons {
            TrayMode::Off => "Tray icons stay with the Windows taskbar.".into(),
            TrayMode::WhenTaskbarHidden => "Tray icons show in the Helios bar while the taskbar is hidden.".into(),
        });
        cx.emit(StoreEvent::Hub);
    }

    /// Runs a tiling command. The Code workspace first gets its apps resolved here, where the app list lives.
    pub fn tiling_command(&mut self, command: crate::tiler::Command, cx: &mut Context<Self>) {
        if self.tiler.is_none() {
            return;
        }
        let workspace = matches!(command, crate::tiler::Command::Workspace(_));
        let enable = (workspace || matches!(command, crate::tiler::Command::Mosaic)) && !self.state.tiling;
        if enable {
            // Asking for a workspace is asking for tiling.
            self.state.tiling = true;
            self.save();
        }
        let roles = workspace.then(|| self.code_roles());
        let tiler = self.tiler.as_ref().expect("checked above");
        if enable {
            tiler.send(crate::tiler_win32::Request::Enable);
        }
        if let Some(roles) = roles {
            tiler.send(crate::tiler_win32::Request::Roles(roles));
        }
        tiler.send(crate::tiler_win32::Request::Command(command));
        cx.emit(StoreEvent::Hub);
    }

    fn start_apps(&self) -> Vec<crate::tiler::StartApp<'_>> {
        self.apps
            .iter()
            // Workspace folders and sites are not apps a role can be.
            .filter(|app| {
                app.launch.is_none() || app.target.as_deref().is_some_and(|t| t.to_lowercase().ends_with(".exe"))
            })
            .map(|app| crate::tiler::StartApp { name: &app.name, id: &app.id, target: app.target.as_deref() })
            .collect()
    }

    /// The saved Code workspace choices: editor, browser, AI app (empty: the default).
    pub fn code_apps(&self) -> [String; 3] {
        [self.state.code_editor.clone(), self.state.code_browser.clone(), self.state.code_ai.clone()]
    }

    /// The app each role gets when nothing is chosen, with its readable name.
    pub fn code_defaults(&self) -> [Option<(String, String)>; 3] {
        let apps = self.start_apps();
        let roles = crate::tiler::resolve_roles(
            ["", "", ""],
            self.coding_app.as_ref().map(|app| app.target.as_str()),
            crate::tiler_win32::default_browser().as_deref(),
            &apps,
        );
        let named = |value: Option<String>| {
            value.map(|value| {
                let name = crate::tiler::find_app(&value, &apps)
                    .map_or_else(|| crate::tiler::display_name(&value), |i| apps[i].name.to_owned());
                (value, name)
            })
        };
        let mut roles = roles.into_iter().map(|(_, value)| named(value));
        [roles.next().flatten(), roles.next().flatten(), roles.next().flatten()]
    }

    /// What a saved or drafted value is now: the default, an installed app, or one that is gone.
    pub fn code_choice(&self, value: &str) -> crate::tiler::Choice {
        crate::tiler::choice(value, &self.start_apps(), self.apps_loaded, |path| std::path::Path::new(path).is_file())
    }

    /// The installed apps a role can be, with the value saved for each (what the tiler matches windows by).
    pub fn code_candidates(&self) -> Vec<(crate::win32::AppEntry, String)> {
        let apps = self.start_apps();
        apps.iter()
            .map(|app| {
                let entry = self.apps.iter().find(|a| a.id == app.id).expect("from self.apps").clone();
                (entry, crate::tiler::role_app(app))
            })
            .collect()
    }

    /// Saves the Code workspace's apps (`codeEditor`, `codeBrowser`, `codeAi`) and nothing else; starts nothing.
    pub fn save_code_apps(&mut self, apps: [String; 3], cx: &mut Context<Self>) -> std::io::Result<()> {
        let [editor, browser, ai] = apps.map(|value| value.trim().to_owned());
        if [&editor, &browser, &ai] == [&self.state.code_editor, &self.state.code_browser, &self.state.code_ai] {
            return Ok(());
        }
        let editor = std::mem::replace(&mut self.state.code_editor, editor);
        let browser = std::mem::replace(&mut self.state.code_browser, browser);
        let ai = std::mem::replace(&mut self.state.code_ai, ai);
        let result = self.state.save_committed(&self.state_path, self.stage_baseline.as_ref());
        if let Err(error) = &result {
            self.state.code_editor = editor;
            self.state.code_browser = browser;
            self.state.code_ai = ai;
            self.notice = Some(format!("Could not save shell-state.json: {error}"));
        }
        cx.emit(StoreEvent::Hub);
        result
    }

    fn code_roles(&self) -> Vec<(helios_tiling::template::Role, Option<String>)> {
        let apps = self.start_apps();
        let chosen = [&self.state.code_editor, &self.state.code_browser, &self.state.code_ai];
        let mut roles = crate::tiler::resolve_roles(
            chosen.map(String::as_str),
            self.coding_app.as_ref().map(|app| app.target.as_str()),
            crate::tiler_win32::default_browser().as_deref(),
            &apps,
        );
        // A chosen app that is gone leaves its role empty (and the workspace says so); it is never swapped for
        // another app.
        for ((_, app), value) in roles.iter_mut().zip(chosen) {
            if !value.trim().is_empty() {
                *app = crate::tiler::resolve_choice(value, &apps, self.apps_loaded, |path| {
                    std::path::Path::new(path).is_file()
                });
            }
        }
        roles
    }

    /// Return to Windows: tiling stops, the taskbar comes back, the setting is off, and Helios becomes a minimized
    /// window. The same as Helios Recovery, from inside the shell. Success is reported once the tiler confirms it
    /// handed every window back and let go of its shortcuts, so no app opened afterwards is moved.
    pub fn return_to_windows(&mut self, cx: &mut Context<Self>) {
        crate::switcher::suspend(cx);
        self.state.replace_taskbar = false;
        self.state.tiling = false;
        self.save();
        let guarded = self.takeover.is_some();
        self.release_takeover(cx);
        // No guard to ask (it died and its retry has not run): restore from its journal directly, as Helios Recovery
        // would. Without a journal there is nothing to undo.
        if !guarded {
            self.recover_abandoned();
        }
        self.clear_summoner();
        let generation = self.next_tiling_stop();
        let Some(tiler) = &self.tiler else {
            self.finish_return_to_windows(true, cx);
            return;
        };
        tiler.send(crate::tiler_win32::Request::ReleaseWindows);
        if tiler.try_send(crate::tiler_win32::Request::Stop(generation)).is_err() {
            self.finish_return_to_windows(false, cx);
            return;
        }
        self.leaving_windows = Some(generation);
        // The tiler normally answers within its restore settle time. If it never does, leaving must still work.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
            let _ = this.update(cx, |store, cx| {
                if store.leaving_windows == Some(generation) {
                    store.finish_return_to_windows(false, cx);
                }
            });
        })
        .detach();
    }

    /// The tail of Return to Windows. `stopped` is false when the tiler never confirmed (the notice says so).
    fn finish_return_to_windows(&mut self, stopped: bool, cx: &mut Context<Self>) {
        self.leaving_windows = None;
        self.tiling = crate::tiler::Status::default();
        self.tiling_waiting = false;
        let message = self.tiling_message();
        self.send(message);
        self.notice = Some(if stopped {
            "Back to Windows. Helios is a window now: F11 brings the desktop back, and Quick Access can replace the \
             taskbar and turn tiling on again."
                .into()
        } else {
            "Back to Windows, but Helios could not confirm tiling stopped. Turn tiling off in Quick Access if windows \
             still move."
                .into()
        });
        cx.emit(StoreEvent::Hub);
        cx.emit(StoreEvent::ReturnToWindows);
    }

    /// Shows Windows' own taskbar for a moment (tray icons, the clock and notification flyouts) while Helios replaces
    /// it. Without a takeover the taskbar is already there.
    pub fn peek_taskbar(&mut self) -> bool {
        match &self.takeover {
            Some(takeover) if self.takeover_phase == crate::takeover::Phase::Active => {
                takeover.peek();
                true
            }
            _ => false,
        }
    }

    pub fn request_present(&mut self, windowed: Option<bool>, cx: &mut Context<Self>) {
        self.pending_present = Some(windowed);
        cx.emit(StoreEvent::Present);
    }

    pub fn take_pending_present(&mut self) -> Option<Option<bool>> {
        self.pending_present.take()
    }

    pub fn send(&self, message: ShellMessage) {
        if let Some(ipc) = &self.ipc {
            ipc.send(message);
        }
    }

    /// The registered protocol also redirects to the running Launcher.
    pub fn open_settings(&mut self, page: Option<&str>, cx: &mut Context<Self>) {
        match win32::open_hub_settings(page) {
            Ok(()) => self.summoned_from = None,
            Err(_) if self.launcher_session().is_some() && self.ipc.is_some() => {
                self.send(ShellMessage::OpenSettings { page: page.map(str::to_string) });
                self.summoned_from = None;
            }
            Err(error) => {
                self.notice = Some(format!("Could not open Helios settings: {error}"));
                cx.emit(StoreEvent::Hub);
            }
        }
    }

    fn quick_access_status(&self) -> &'static str {
        let spec = self.state.quick_access_shortcut.trim();
        if spec.is_empty() {
            "disabled"
        } else if crate::hotkey::parse(spec).is_err() {
            "invalid"
        } else if crate::hotkey::shell_conflict(spec).is_some() {
            "shell conflict"
        } else if self.quick_access_hotkey.is_none() {
            "registration failed"
        } else {
            "registered"
        }
    }

    fn operator_reply(&self, session: u64, result: serde_json::Value, error: Option<String>) {
        if let Some(ipc) = &self.ipc {
            ipc.send_to(session, ShellMessage::OperatorResult { result, error });
        }
    }

    /// Shell-originated edits use the upper half of the ID space. CLI requests
    /// use their (monotonically increasing) local pipe session IDs.
    pub fn edit_workspace(
        &mut self,
        operation: &str,
        id: Option<String>,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.workspace_edit.is_some() {
            self.notice = Some("A workspace change is still being saved.".into());
        } else if let (Some(hub), Some(ipc)) = (self.launcher_session(), &self.ipc) {
            self.workspace_edit_number = self.workspace_edit_number.wrapping_add(1);
            let request_id = self.workspace_edit_number | (1 << 63);
            if ipc.send_to(hub, ShellMessage::WorkspaceEdit { request_id, operation: operation.into(), id, name }) {
                self.workspace_edit = Some((hub, request_id));
                self.notice = Some("Saving workspace…".into());
                cx.spawn(async move |store, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(8)).await;
                    let _ = store.update(cx, |store, cx| {
                        if store.workspace_edit == Some((hub, request_id)) {
                            store.workspace_edit = None;
                            store.notice =
                                Some("Launcher did not confirm the change. Check workspaces before retrying.".into());
                            cx.emit(StoreEvent::Hub);
                        }
                    });
                })
                .detach();
            } else {
                self.notice = Some("Launcher disconnected. Reopen it and try again.".into());
            }
        } else {
            self.notice = Some("Open Helios Launcher to edit its workspaces.".into());
        }
        cx.emit(StoreEvent::Hub);
    }

    pub fn workspace_result(
        &mut self,
        hub: u64,
        session: u64,
        id: Option<String>,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.hub_sessions.get(&hub).is_some_and(|client| client == "helios-hub") {
            if error.is_none() {
                self.read_projects(cx);
            }
            if self.workspace_edit == Some((hub, session)) {
                self.workspace_edit = None;
                self.notice = Some(error.unwrap_or_else(|| "Workspace saved.".into()));
                cx.emit(StoreEvent::Hub);
            } else if session < 1 << 63 {
                self.operator_reply(session, serde_json::json!({"id": id, "saved": error.is_none()}), error);
            }
        }
    }

    pub fn operator(&mut self, session: u64, action: helios_ipc::shell::OperatorAction, cx: &mut Context<Self>) {
        use helios_ipc::shell::OperatorAction as Op;
        use serde_json::json;
        let reply = match action {
            Op::Status => Ok(json!({
                "pid": std::process::id(), "uptimeSeconds": crate::crash::uptime_seconds(),
                "workspace": self.active_workspace().map(|w| &w.id),
                "theme": cx.global::<crate::theme::ThemeGlobal>().base.name,
                "windowed": self.state.windowed, "takeover": format!("{:?}", self.takeover_phase),
                "guardPid": self.takeover.as_ref().map(|g| g.guard_pid),
                "pixelperch": {"enabled": self.state.island, "active": crate::pixelperch::active(cx).is_some()},
                "quickAccessHotkey": self.quick_access_hotkey,
                "quickAccessStatus": self.quick_access_status(),
                "workAreaMatchesReserve": self.takeover.as_ref()
                    .filter(|_| self.takeover_phase == crate::takeover::Phase::Active)
                    .and_then(|guard| win32::primary_work_area_matches(guard.reserve())),
                "launcherConnected": self.launcher_session().is_some(),
                "tiling": {"enabled": self.state.tiling, "active": self.tiling.active,
                    "paused": self.tiling.paused, "windows": self.tiling.windows, "template": self.tiling.workspace}
            })),
            Op::Workspaces => Ok(json!({"active": self.state.workspace,
                "workspaces": self.workspaces.iter().map(|w| json!({"id":w.id,"name":w.name})).collect::<Vec<_>>()})),
            Op::Switch { id } => {
                if !workspace_exists(&self.workspaces, id.as_deref()) {
                    Err("Unknown workspace. Use workspace list.")
                } else {
                    let before = self.workspace_request;
                    self.set_workspace(id, cx);
                    if self.workspace_request != before {
                        Ok(json!({"queued":self.state.workspace}))
                    } else {
                        Ok(json!({"selected":self.state.workspace}))
                    }
                }
            }
            Op::Create { .. } | Op::Rename { .. } | Op::Delete { .. } => {
                let (operation, id, name) = match action {
                    Op::Create { name } => ("create", None, Some(name)),
                    Op::Rename { id, name } => ("rename", Some(id), Some(name)),
                    Op::Delete { id } => ("delete", Some(id), None),
                    _ => unreachable!(),
                };
                if let (Some(hub), Some(ipc)) = (self.launcher_session(), &self.ipc)
                    && ipc.send_to(
                        hub,
                        ShellMessage::WorkspaceEdit { request_id: session, operation: operation.into(), id, name },
                    )
                {
                    return;
                }
                Err("Open Helios Launcher to edit its workspaces.")
            }
            _ if self.state.windowed || self.tiler.is_none() => Err("Tiling requires Helios Desktop."),
            Op::Toggle => {
                self.toggle_tiling(cx);
                Ok(json!({"requested":self.state.tiling}))
            }
            Op::Retile if !self.state.tiling => Err("Enable tiling first."),
            Op::Retile => {
                self.tiling_command(crate::tiler::Command::Retile, cx);
                Ok(json!({"queued":"retile"}))
            }
            Op::Layout { name } => {
                let command = match name.as_str() {
                    "mosaic" => Some(crate::tiler::Command::Mosaic),
                    "code" => Some(crate::tiler::Command::Workspace("code".into())),
                    _ => None,
                };
                if let Some(command) = command {
                    self.tiling_command(command, cx);
                    Ok(json!({"queued": name}))
                } else {
                    Err("Select mosaic or code.")
                }
            }
        };
        match reply {
            Ok(value) => self.operator_reply(session, value, None),
            Err(error) => self.operator_reply(session, serde_json::Value::Null, Some(error.into())),
        }
    }

    pub fn hub_connected(&mut self, session: u64, client: String, cx: &mut Context<Self>) {
        self.hub_sessions.insert(session, client.clone());
        self.hub = Some(client);
        self.send(ShellMessage::Mode { mode: self.state.mode });
        self.send(ShellMessage::RunningApps { apps: self.running_apps() });
        let tiling = self.tiling_message();
        self.send(tiling);
        if self.hub.as_deref() == Some("helios-hub") {
            self.send_pending_project(session);
        }
        cx.emit(StoreEvent::Hub);
    }

    pub fn hub_disconnected(&mut self, session: u64, cx: &mut Context<Self>) {
        self.hub_sessions.remove(&session);
        if self.project_edit_session == Some(session) {
            self.project_edit_session = None;
        }
        if let Some(session) = self.launcher_session() {
            self.send_pending_project(session);
        }
        let hub = self.hub_sessions.last_key_value().map(|(_, client)| client.clone());
        if self.hub != hub {
            self.hub = hub;
            cx.emit(StoreEvent::Hub);
        }
    }

    // Media, volume and wallpaper ----------------------------------------------------------------------------------

    /// Starts the media thread and applies its snapshots. Only real changes repaint the media views.
    fn watch_media(&mut self, cx: &mut Context<Self>) {
        let (updates, mut snapshots) = unbounded::<Option<NowPlaying>>();
        self.media = crate::media::start(updates);
        cx.spawn(async move |this, cx| {
            while let Some(snapshot) = snapshots.next().await {
                let alive = this.update(cx, |store, cx| {
                    if store.now_playing != snapshot {
                        store.now_playing = snapshot;
                        cx.emit(StoreEvent::Media);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn media_command(&mut self, command: MediaCommand, cx: &mut Context<Self>) {
        if !self.media.as_ref().is_some_and(|media| media.send(command)) {
            self.now_playing = None;
            self.notice = Some("Media controls are unavailable. Restart Helios to reconnect.".into());
            cx.emit(StoreEvent::Media);
            cx.emit(StoreEvent::Hub);
        }
    }

    /// The player's name: the app list's name for its GSMTC app ID when there is one.
    pub fn player_name(&self, app_id: &str) -> String {
        find_player_app(&self.apps, app_id)
            .map(|app| app.name.clone())
            .unwrap_or_else(|| crate::media::player_name(app_id))
    }

    /// Brings the player forward: one of its windows when it has any, otherwise it is started.
    pub fn show_player(&mut self, cx: &mut Context<Self>) {
        let Some(app_id) = self.now_playing.as_ref().map(|playing| playing.app_id.clone()) else { return };
        let exe_name = |path: &str| Path::new(path).file_name().map(|n| n.to_string_lossy().to_lowercase());
        let wanted = app_id.rsplit(['\\', '/']).next().unwrap_or(&app_id).to_lowercase();
        let wanted_exe = if wanted.ends_with(".exe") { wanted.clone() } else { format!("{wanted}.exe") };
        let window = self.windows.iter().find(|window| {
            window.app_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(&app_id))
                || exe_name(&window.exe).is_some_and(|name| name == wanted || name == wanted_exe)
        });
        if let Some(window) = window.cloned() {
            win32::focus_task_window(&window);
        } else if let Some(app) = find_player_app(&self.apps, &app_id).cloned() {
            self.launch(&app, false, cx);
        }
    }

    /// Follows the default speaker's volume. The OSD decides whether to show each change.
    fn watch_volume(&mut self, cx: &mut Context<Self>) {
        let (changes, mut received) = unbounded();
        self._audio_watcher = crate::quick::watch_audio(changes);
        cx.spawn(async move |this, cx| {
            while let Some(update) = received.next().await {
                let Some(change) = update.current() else { continue };
                let alive = this.update(cx, |store, cx| {
                    store.last_volume = Some(change);
                    cx.emit(StoreEvent::Volume);
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn set_control_center_open(&mut self, open: bool) {
        self.control_center_open = open;
    }

    pub fn open_control_center(&mut self, cx: &mut Context<Self>) {
        self.open_control_center_at(ControlCenterFocus::First, cx);
    }

    pub fn open_control_center_at(&mut self, focus: ControlCenterFocus, cx: &mut Context<Self>) {
        self.control_center_focus = focus;
        cx.emit(StoreEvent::OpenControlCenter);
    }

    pub fn open_notifications(&mut self, cx: &mut Context<Self>) {
        cx.emit(StoreEvent::OpenNotifications);
    }

    /// Writes the preset on a worker, then reloads and reports the result on the UI thread.
    pub fn set_theme_preset(&mut self, name: &str, cx: &mut Context<Self>) {
        let path = cx.global::<crate::theme::ThemeGlobal>().path.clone();
        let name = name.to_owned();
        let previous = self.theme_preset_task.take();
        self.theme_preset_task = Some(cx.spawn(async move |this, cx| {
            // Keep presets in selection order even if a write waits on the file lock.
            if let Some(previous) = previous {
                previous.await;
            }
            let result = cx
                .background_spawn({
                    let name = name.clone();
                    async move { helios_theme::Theme::write_preset(&path, &name) }
                })
                .await;
            let _ = this.update(cx, |store, cx| match result {
                Ok(_) => {
                    crate::views::reload_theme(cx);
                    // Only clear a notice from an earlier preset write.
                    if store.notice.as_deref().is_some_and(|notice| notice.starts_with(SWITCH_FAILED)) {
                        store.notice = None;
                        cx.emit(StoreEvent::Hub);
                    }
                }
                Err(error) => {
                    store.notice = Some(format!("{SWITCH_FAILED}{name}: {error}"));
                    cx.emit(StoreEvent::Hub);
                }
            });
        }));
    }

    pub fn set_wallpaper_source(&mut self, source: WallpaperSource, cx: &mut Context<Self>) {
        if self.state.wallpaper == source {
            return;
        }
        self.state.wallpaper = source;
        self.save();
        self.read_wallpaper(cx);
        cx.emit(StoreEvent::Wallpaper);
    }

    /// Decodes the Windows wallpaper on a worker when it is the chosen source; drops it otherwise.
    fn read_wallpaper(&mut self, cx: &mut Context<Self>) {
        self.read_wallpaper_attempt(0, cx);
    }

    fn read_wallpaper_attempt(&mut self, attempt: u8, cx: &mut Context<Self>) {
        const MAX_RETRIES: u8 = 2;
        self.wallpaper_read += 1;
        if self.state.wallpaper != WallpaperSource::Windows {
            if self.wallpaper.take().is_some() {
                cx.emit(StoreEvent::Wallpaper);
            }
            return;
        }
        self.sync_wallpaper_watcher();
        let generation = self.wallpaper_read;
        let target = win32::primary_screen_pixels();
        let decode = cx.background_spawn(async move { crate::wallpaper::load_windows_wallpaper(target) });
        cx.spawn(async move |this, cx| {
            let outcome = decode.await;
            let retry = this
                .update(cx, |store, cx| {
                    if store.wallpaper_read != generation {
                        return false;
                    }
                    match outcome {
                        LoadOutcome::Loaded(picture) => {
                            store.wallpaper = Some(picture);
                            store.sync_wallpaper_watcher();
                            cx.emit(StoreEvent::Wallpaper);
                            false
                        }
                        LoadOutcome::NoneConfigured => {
                            store.wallpaper = None;
                            store.notice =
                                Some("Windows has no wallpaper picture to show; keeping the Helios sky.".into());
                            cx.emit(StoreEvent::Hub);
                            cx.emit(StoreEvent::Wallpaper);
                            false
                        }
                        LoadOutcome::Failed => {
                            if attempt < MAX_RETRIES {
                                // Windows may still be replacing TranscodedWallpaper; keep the current picture and retry.
                                return true;
                            }
                            if store.wallpaper.is_none() {
                                store.notice =
                                    Some("Could not load the Windows wallpaper; keeping the Helios sky.".into());
                                cx.emit(StoreEvent::Hub);
                            } else {
                                eprintln!("helios-gpui-shell: wallpaper refresh failed; keeping previous wallpaper");
                            }
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if retry {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let _ = this.update(cx, |store, cx| {
                    if store.wallpaper_read == generation {
                        store.read_wallpaper_attempt(attempt + 1, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn sync_wallpaper_watcher(&mut self) {
        let Some(poke) = self.wallpaper_poke.clone() else {
            return;
        };
        let targets = crate::wallpaper::watch_targets();
        if targets == self.wallpaper_watched && self._wallpaper_watcher.is_some() {
            return;
        }
        self._wallpaper_watcher = crate::wallpaper::watch_paths(&targets, poke).ok();
        self.wallpaper_watched = targets;
    }

    /// Re-reads the wallpaper when Windows writes a new one (Personalization, a slideshow, or the fallback path),
    /// debounced.
    fn watch_wallpaper(&mut self, cx: &mut Context<Self>) {
        let (poke, mut pokes) = unbounded::<()>();
        self.wallpaper_poke = Some(poke);
        self.sync_wallpaper_watcher();
        cx.spawn(async move |this, cx| {
            while pokes.next().await.is_some() {
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                while pokes.try_recv().is_ok() {}
                if this.update(cx, |store, cx| store.read_wallpaper(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    // Projects ----------------------------------------------------------------------------------------------

    pub fn read_projects(&mut self, cx: &mut Context<Self>) {
        self.project_read += 1;
        let generation = self.project_read;
        let folders = self.state.pinned_folders.clone();
        let shared = self.state_path.with_file_name(state::PROJECTS_FILE_NAME);
        let read = cx.background_spawn(async move {
            let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
            if let Some(snapshot) = SharedProjects::load(&shared) {
                let projects = snapshot
                    .projects
                    .into_iter()
                    .map(|entry| {
                        let mut project = Project::read(&entry.path, home.as_deref());
                        project.name = entry.name;
                        project
                    })
                    .collect();
                (true, projects, snapshot.coding_app, snapshot.workspaces)
            } else {
                let projects = folders.iter().map(|f| Project::read(f, home.as_deref())).collect();
                (false, projects, None, Vec::new())
            }
        });
        cx.spawn(async move |this, cx| {
            let (shared, projects, coding_app, mut workspaces) = read.await;
            // Keep the hub snapshot authoritative. The base desktop is Work.
            if workspaces.is_empty() {
                for name in ["Research", "Gaming"] {
                    workspaces.push(SharedWorkspace {
                        id: format!("desktop:{name}"),
                        name: name.into(),
                        items: Vec::new(),
                        plugins: Vec::new(),
                    });
                }
            }
            let _ = this.update(cx, |store, cx| {
                if store.project_read != generation || (store.shared_projects_loaded && !shared) {
                    return;
                }
                store.shared_projects_loaded = shared;
                if store.projects != projects || store.coding_app != coding_app {
                    store.projects = projects;
                    store.coding_app = coding_app;
                    cx.emit(StoreEvent::Projects);
                }
                if store.workspaces != workspaces {
                    let was_available = store.active_workspace().is_some();
                    if !store.state.windowed
                        && let Some(tiler) = &store.tiler
                    {
                        use crate::tiler_win32::Request;
                        let removed =
                            removed_workspaces(&store.workspaces, &workspaces, store.state.workspace.as_deref());
                        // At startup there is no previous live workspace to park. RemoveWorkspaces
                        // resets the tiler's saved destination directly, leaving open windows in place.
                        if was_available && store.state.workspace.as_ref().is_some_and(|id| removed.contains(id)) {
                            store.workspace_request = store.workspace_request.wrapping_add(1);
                            tiler.send(Request::Switch(store.workspace_request, None));
                        }
                        if !removed.is_empty() {
                            tiler.send(Request::RemoveWorkspaces(removed));
                        }
                    }
                    store.workspaces = workspaces;
                    store.refresh_drawer();
                    if store.active_workspace().is_none() && store.state.workspace.take().is_some() {
                        store.save();
                        cx.emit(StoreEvent::Workspace);
                    }
                    // The desktop shows the active workspace's items, and the dock its desktops.
                    cx.emit(StoreEvent::Apps);
                    if was_available != store.active_workspace().is_some() {
                        cx.emit(StoreEvent::WorkspaceAvailability);
                    }
                }
            });
        })
        .detach();
    }

    fn launcher_session(&self) -> Option<u64> {
        self.hub_sessions.iter().rev().find_map(|(&id, client)| (client == "helios-hub").then_some(id))
    }

    fn send_pending_project(&mut self, session: u64) -> bool {
        if self.project_edit_session.is_some() {
            return true;
        }
        let Some((id, path, pin)) = self.pending_projects.front() else { return true };
        // Broadcast is only a handoff to the pipe task. Keep the oldest edit until the hub replies,
        // and send one at a time so reconnect cannot reorder pin/unpin pairs.
        let request_id = Some(*id);
        let path = path.clone();
        let Some(ipc) = &self.ipc else { return false };
        let edit = if *pin {
            ShellMessage::PinFolder { path, request_id }
        } else {
            ShellMessage::UnpinFolder { path, request_id }
        };
        if ipc.send_to(session, edit) {
            self.project_edit_session = Some(session);
            true
        } else {
            false
        }
    }

    pub fn project_edit_result(
        &mut self,
        session: u64,
        id: u64,
        error: Option<String>,
        retryable: bool,
        cx: &mut Context<Self>,
    ) {
        if self.project_edit_session != Some(session) || self.pending_projects.front().map(|edit| edit.0) != Some(id) {
            return;
        }
        self.project_edit_session = None;
        let retry = error.is_some() && retryable;
        if error.is_some() {
            self.notice = error;
            cx.emit(StoreEvent::Hub);
        }
        if !retry {
            self.pending_projects.pop_front();
            self.send_pending_project(session);
        }
    }

    pub fn edit_project(&mut self, folder: &str, pin: bool, cx: &mut Context<Self>) {
        if self.ipc.is_none() {
            self.notice = Some("The Helios Launcher connection is unavailable.".into());
            cx.emit(StoreEvent::Hub);
            return;
        }
        if folder.encode_utf16().count() > 1024 {
            self.notice = Some("Choose a project folder on a Windows drive with a shorter path.".into());
            cx.emit(StoreEvent::Hub);
            return;
        }
        if self.notice.take().is_some() {
            cx.emit(StoreEvent::Hub);
        }
        let duplicate =
            self.pending_projects.back().is_some_and(|(_, path, queued_pin)| path == folder && *queued_pin == pin);
        if !duplicate {
            if self.pending_projects.len() >= 32 {
                self.notice = Some("Waiting for Helios Launcher to apply the project changes.".into());
                cx.emit(StoreEvent::Hub);
            } else {
                self.next_project_edit += 1;
                self.pending_projects.push_back((self.next_project_edit, folder.into(), pin));
            }
        }
        let delivered = self.launcher_session().is_some_and(|session| self.send_pending_project(session));
        if !delivered
            && self.project_edit_session.is_none()
            && let Err(error) = win32::shell_open("helios-launcher://home", None, None, None)
        {
            self.notice = Some(format!("Could not open Helios Launcher: {error}"));
            cx.emit(StoreEvent::Hub);
        }
    }

    pub fn edit_legacy_project(&mut self, path: &str, pin: bool, cx: &mut Context<Self>) {
        if !self.shared_projects_loaded && if pin { self.state.pin_folder(path) } else { self.state.unpin_folder(path) }
        {
            self.save();
            self.read_projects(cx);
        }
    }

    // Apps --------------------------------------------------------------------------------------------------

    pub fn launch(&mut self, app: &AppEntry, elevated: bool, cx: &mut Context<Self>) {
        let result = match (&app.target, elevated) {
            (Some(target), true) => win32::shell_open(target, Some("runas"), None, None),
            _ => win32::shell_open(app.launch_uri(), None, None, None),
        };
        match result {
            Ok(()) => self.summoned_from = None,
            Err(error) => {
                self.notice = Some(format!("Could not open {}: {error}", app.name));
                cx.emit(StoreEvent::Hub);
            }
        }
    }

    pub fn open_location(&mut self, app: &AppEntry, cx: &mut Context<Self>) {
        if let Some(target) = &app.target
            && let Err(error) = win32::shell_open("explorer.exe", None, Some(&format!("/select,\"{target}\"")), None)
        {
            self.notice = Some(format!("Could not show file location: {error}"));
            cx.emit(StoreEvent::Hub);
        }
    }

    pub fn toggle_places(&mut self, cx: &mut Context<Self>) {
        self.state.hide_places = !self.state.hide_places;
        self.save();
        cx.emit(StoreEvent::ShortcutVisibility);
    }

    pub fn toggle_work_shortcuts(&mut self, cx: &mut Context<Self>) {
        if self.state.mode == ShellMode::Work {
            self.state.hide_work_shortcuts = !self.state.hide_work_shortcuts;
            self.save();
            cx.emit(StoreEvent::ShortcutVisibility);
        }
    }

    pub fn toggle_desktop_app(&mut self, id: &str, cx: &mut Context<Self>) {
        self.state.toggle_app(id);
        self.refresh_drawer();
        self.save();
        cx.emit(StoreEvent::Apps);
    }

    pub fn toggle_dock_app(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.state.dock_apps.iter().position(|a| a == id) {
            self.state.dock_apps.remove(index);
        } else {
            self.state.dock_apps.push(id.to_string());
        }
        self.save();
        self.update_dock(cx);
    }

    pub fn move_dock_pin(&mut self, dragged: &str, target: &str, cx: &mut Context<Self>) {
        if self.state.move_dock_pin(dragged, target) {
            self.save();
            self.update_dock(cx);
        }
    }

    fn drawer_catalog(&self) -> Arc<[AppEntry]> {
        let workspace =
            self.active_workspace().map(|space| workspace_entries(&space.items, &self.apps)).unwrap_or_default();
        let pins = self.state.pinned_apps.iter().flatten().filter_map(|id| self.app(id));
        Drawer::ordered_catalog(workspace.iter().chain(pins).chain(&self.apps))
    }

    fn refresh_drawer(&mut self) {
        if let Some(mut drawer) = self.drawer.take() {
            let selected = drawer.selected_app().map(|app| app.id.clone());
            drawer.catalog = self.drawer_catalog();
            let query = std::mem::take(&mut drawer.query);
            drawer.search(query);
            if let Some(id) = selected {
                drawer.selected = drawer.results.iter().position(|app| app.id == id).unwrap_or(0);
            }
            self.drawer = Some(drawer);
        }
    }

    pub fn set_drawer(&mut self, open: bool, cx: &mut Context<Self>) {
        if open {
            self.set_palette(false, cx);
        }
        let mut current = self.drawer.take();
        let changed = Drawer::set_open(&mut current, open, || self.drawer_catalog());
        self.drawer = current;
        if changed {
            self.follow_touch_keyboard(open);
            cx.emit(StoreEvent::Drawer);
        }
    }

    /// Raises the touch keyboard when a search field opens by touch or pen (or in tablet posture), and puts it away
    /// when the last one closes, if the shell raised it. Called as the field opens, while the input is handled.
    fn follow_touch_keyboard(&mut self, opening: bool) {
        if opening {
            self.touch_keyboard.set_desired(crate::touch::from_touch() || crate::touch::tablet_posture());
        } else if !self.palette_open && self.drawer.is_none() {
            self.touch_keyboard.set_desired(false);
        }
    }

    // Quick Access ------------------------------------------------------------------------------------------------

    pub fn clear_summoner(&mut self) {
        self.clear_summoner_if_current(self.summon_generation);
    }

    pub fn clear_summoner_if_current(&mut self, generation: u64) {
        crate::focus::clear_summon_if_current(&mut self.summoned_from, &mut self.summon_generation, generation);
    }

    pub fn tiler_available(&self) -> bool {
        self.tiler.as_ref().is_some_and(|thread| thread.running())
    }

    pub fn overview_drop(&self, source: &TaskWindow, other: Option<&TaskWindow>, workspace: Option<String>) {
        use crate::tiler_win32::Request;
        let Some(thread) = &self.tiler else { return };
        if let Some(target) = other {
            thread.send(Request::SwapWindows(source.hwnd as _, source.pid, target.hwnd as _, target.pid));
        } else if !self.state.windowed
            && self.state.workspace != workspace
            && workspace_exists(&self.workspaces, workspace.as_deref())
        {
            thread.send(Request::MoveWindow {
                window: source.hwnd as _,
                pid: source.pid,
                from: self.state.workspace.clone(),
                to: workspace,
            });
        }
    }

    pub fn summon_overview(&mut self, foreground: isize, cx: &mut Context<Self>) {
        if self.palette_open && !self.overview {
            self.set_palette(false, cx);
        }
        self.overview = true;
        self.summon_overlay(foreground, false, cx);
    }

    pub fn set_palette(&mut self, open: bool, cx: &mut Context<Self>) {
        if !open {
            self.overview = false;
        }
        if open {
            self.set_drawer(false, cx);
            self.refresh_windows_now(cx);
            if !self.palette_open {
                self.load_recent_files(cx);
            }
        }
        if self.palette_open != open {
            self.palette_open = open;
            if open {
                self.summon_generation = self.summon_generation.wrapping_add(1);
            }
            self.follow_touch_keyboard(open);
            cx.emit(StoreEvent::Palette);
        }
    }

    /// Windows said the power status changed: read the battery again and keep what is worth announcing.
    pub fn power_changed(&mut self, cx: &mut Context<Self>) {
        let battery = crate::quick::battery();
        self.last_power = crate::power::notice(self.battery, battery);
        self.battery = battery;
        cx.emit(StoreEvent::Power);
    }

    /// The input language may have changed (Windows also reports a new layout being loaded, and switching to a window
    /// with its own layout). Only a different language is announced; the first report is the baseline.
    pub fn layout_changed(&mut self, layout: isize, announce: bool, cx: &mut Context<Self>) {
        let language = crate::keyboard::language_of(layout);
        if self.last_layout.as_ref().is_some_and(|(known, _)| *known == language) {
            return;
        }
        let Some(described) = crate::keyboard::describe(layout) else { return };
        let first = self.last_layout.is_none();
        self.last_layout = Some((language, described));
        if announce && !first {
            cx.emit(StoreEvent::Keyboard);
        }
    }

    /// Windows reported the panel's brightness. Only a change from the last level is announced.
    pub fn brightness_changed(&mut self, level: u8, cx: &mut Context<Self>) {
        let previous = self.last_brightness.replace(level);
        if previous.is_none() {
            eprintln!("helios-gpui-shell: display brightness {level}%");
        }
        if previous.is_some_and(|previous| previous != level) {
            cx.emit(StoreEvent::Brightness);
        }
    }

    /// The tray thread sent the current icons. Pixels that did not change keep their decoded image.
    pub fn tray_changed(&mut self, snapshot: crate::tray::TraySnapshot, cx: &mut Context<Self>) {
        let mut images = HashMap::with_capacity(snapshot.items.len());
        for item in &snapshot.items {
            let Some(icon) = &item.icon else { continue };
            let image = match self.tray_images.remove(&item.key) {
                Some((pixels, image)) if Arc::ptr_eq(&pixels, icon) => image,
                _ => match image::RgbaImage::from_raw(icon.width, icon.height, icon.bgra.clone()) {
                    Some(buffer) => Arc::new(RenderImage::new(smallvec![image::Frame::new(buffer)])),
                    None => continue,
                },
            };
            images.insert(item.key, (icon.clone(), image));
        }
        self.tray_images = images;
        self.tray_engaged = snapshot.engaged;
        self.tray = Rc::from(snapshot.items);
        cx.emit(StoreEvent::Tray);
    }

    pub fn tray_image(&self, key: &crate::tray::TrayKey) -> Option<Arc<RenderImage>> {
        self.tray_images.get(key).map(|(_, image)| image.clone())
    }

    /// Reads `shell:Recent` off the UI thread; Quick Access re-ranks when it arrives. Only the newest read lands, so a
    /// slow earlier one cannot replace a fresher list.
    fn load_recent_files(&mut self, cx: &mut Context<Self>) {
        self.recent_read += 1;
        let generation = self.recent_read;
        let read = cx.background_spawn(async {
            crate::system_search::recent_dir()
                .map(|dir| crate::system_search::recent_files(&dir, RECENT_FILES))
                .unwrap_or_default()
        });
        cx.spawn(async move |this, cx| {
            let files = read.await;
            let _ = this.update(cx, |store, cx| {
                if store.recent_read == generation && store.recent_files != files {
                    crate::system_search::forget_icons_of_gone_files(&mut store.icons, &files);
                    store.recent_files = files;
                    cx.emit(StoreEvent::RecentFiles);
                }
            });
        })
        .detach();
    }

    /// The Quick Access shortcut, pressed while `foreground` was in front. From another app it brings the shell
    /// forward with the palette open; pressed again over the open palette it closes it and goes back.
    pub fn summon(&mut self, foreground: isize, cx: &mut Context<Self>) {
        self.summon_overlay(foreground, false, cx)
    }

    pub fn summon_overlay(&mut self, foreground: isize, apps: bool, cx: &mut Context<Self>) {
        let own = self.hwnd.map(|hwnd| hwnd.0 as isize);
        if Some(foreground) == own && (if apps { self.drawer.is_some() } else { self.palette_open }) {
            self.set_drawer(false, cx);
            self.set_palette(false, cx);
            self.return_to_summoner();
            return;
        }
        self.summon_generation = self.summon_generation.wrapping_add(1);
        self.summoned_from = (foreground != 0 && Some(foreground) != own).then_some(foreground);
        if let Some(hwnd) = self.hwnd {
            win32::bring_forward(hwnd);
        }
        if apps {
            self.set_drawer(true, cx);
        } else {
            self.set_palette(true, cx);
        }
    }

    /// Escape out of the shell's last overlay: give the foreground back to the app Quick Access was summoned from.
    pub fn return_to_summoner(&mut self) {
        if let Some(hwnd) = self.summoned_from.take() {
            self.summon_generation = self.summon_generation.wrapping_add(1);
            win32::restore_foreground(hwnd);
        } else if !self.editing_widgets
            && let Some(hwnd) = self.hwnd
        {
            // Search can start while the desktop itself still owns focus.
            crate::zorder::settle(hwnd);
        }
    }

    /// Switches to an open window (Quick Access, the dock). Returns `false` if the window closed or refused focus.
    pub fn focus_window(&mut self, window: &TaskWindow) -> bool {
        if win32::focus_task_window(window) {
            self.clear_summoner();
            true
        } else {
            false
        }
    }

    /// Open windows in Z order, frontmost first.
    pub fn windows(&self) -> &[TaskWindow] {
        &self.windows
    }

    // Desktop widgets ---------------------------------------------------------------------------------------------

    pub fn collapse_widgets(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if self.widgets_collapsed != collapsed {
            if collapsed {
                self.set_editing_widgets(false, cx);
            }
            self.widgets_collapsed = collapsed;
            cx.emit(StoreEvent::WidgetVisibility);
        }
    }

    pub fn save_stage(&mut self, cx: &mut Context<Self>) {
        if !self.editing_widgets {
            return;
        }
        if let Err(error) = self.state.save(&self.state_path) {
            self.notice = Some(format!("Could not save layout: {error}"));
            cx.emit(StoreEvent::Hub);
            return;
        }
        self.stage_baseline = None;
        self.set_editing_widgets(false, cx);
    }

    pub fn reset_stage(&mut self, cx: &mut Context<Self>) {
        if !self.editing_widgets {
            return;
        }
        self.state.stage = Default::default();
        self.state.widgets = crate::widget_grid::WidgetLayout::calm();
        self.apply_takeover(self.takeover_scale, cx);
        cx.emit(StoreEvent::Widgets);
    }

    pub fn set_editing_widgets(&mut self, editing: bool, cx: &mut Context<Self>) {
        if editing {
            self.collapse_widgets(false, cx);
        }
        if self.editing_widgets != editing {
            if editing {
                self.stage_baseline = Some(state::SavedLayout::capture(&self.state));
            } else if let Some(layout) = self.stage_baseline.take() {
                layout.restore(&mut self.state);
                self.apply_takeover(self.takeover_scale, cx);
            }
            if !editing
                && !self.palette_open
                && self.drawer.is_none()
                && let Some(hwnd) = self.hwnd
            {
                crate::zorder::settle(hwnd);
            }
            self.stage_target = None;
            self.editing_widgets = editing;
            self.sync_native_dock(cx);
            cx.emit(StoreEvent::Widgets);
        }
    }

    pub fn desktop_widgets(&self, cx: &gpui::App) -> crate::widget_grid::WidgetLayout {
        self.widgets().visible_desktop(
            crate::pixelperch::active(cx).is_some(),
            self.state.mode == ShellMode::Work,
            self.editing_widgets,
        )
    }

    pub fn widgets(&self) -> &crate::widget_grid::WidgetLayout {
        self.state.stage.widgets(&self.stage_display).unwrap_or(&self.state.widgets)
    }

    pub fn change_stage(&mut self, change: crate::stage::Change, cx: &mut Context<Self>) {
        let target = self.stage_target.as_deref().unwrap_or(&self.stage_display);
        self.state.stage.apply(target, change, &self.state.widgets);
        self.apply_takeover(self.takeover_scale, cx);
        if !self.editing_widgets {
            self.save();
        }
        cx.emit(StoreEvent::Widgets);
    }

    /// Applies one layout edit against the canvas as it is laid out now; saves and repaints only when it changed.
    pub fn edit_widgets(
        &mut self,
        cx: &mut Context<Self>,
        moving: Option<crate::widget_grid::WidgetKind>,
        edit: impl FnOnce(&mut crate::widget_grid::WidgetLayout, u8, u8) -> bool,
    ) -> bool {
        let island = crate::pixelperch::active(cx).is_some();
        let work = self.state.mode == ShellMode::Work;
        let layout = self.state.stage.widgets_mut(&self.stage_display).unwrap_or(&mut self.state.widgets);
        if !layout.edit_desktop(island, work, self.widget_canvas, moving, edit) {
            return false;
        }
        if !self.editing_widgets {
            self.save();
        }
        cx.emit(StoreEvent::Widgets);
        true
    }

    pub fn reset_view(&mut self, cx: &mut Context<Self>) {
        self.collapse_widgets(false, cx);
        self.set_editing_widgets(false, cx);
        self.set_drawer(false, cx);
        self.set_palette(false, cx);
        self.summoned_from = None;
        self.set_mode(ShellMode::Work, cx);
        cx.emit(StoreEvent::ResetView);
    }

    // Running windows ---------------------------------------------------------------------------------------

    /// Rescans windows only while the dock can be seen. Foreground or restore changes wake the scan on return.
    pub fn refresh_windows(&mut self, cx: &mut Context<Self>) {
        let occluded = self.hwnd.is_none_or(win32::desktop_occluded);
        win32::set_window_scan_skipped(occluded);
        if !occluded {
            self.scan_windows(cx);
        }
    }

    /// Unconditionally scans open task windows (used when Quick Access opens or recovers from a stale window).
    pub fn refresh_windows_now(&mut self, cx: &mut Context<Self>) {
        win32::set_window_scan_skipped(self.hwnd.is_none_or(win32::desktop_occluded));
        self.scan_windows(cx);
    }

    fn scan_windows(&mut self, cx: &mut Context<Self>) {
        let windows = win32::task_windows();
        if windows != self.windows {
            self.windows = windows;
            self.update_dock(cx);
        }
    }

    fn update_dock(&mut self, cx: &mut Context<Self>) {
        let previous = self.running_apps();
        if self.rebuild_dock() {
            let apps = self.running_apps();
            if apps != previous {
                self.send(ShellMessage::RunningApps { apps });
            }
            cx.emit(StoreEvent::Running);
        }
    }

    fn running_apps(&self) -> Vec<RunningApp> {
        let mut indices = HashMap::<String, usize>::new();
        let mut apps: Vec<RunningApp> = Vec::new();
        for group in self.dock.iter() {
            let Some(window) = group.windows.first() else { continue };
            let index = *indices.entry(window.exe.to_lowercase()).or_insert(apps.len());
            if let Some(app) = apps.get_mut(index) {
                app.windows += group.windows.len() as u32;
                app.focused |= group.focused;
            } else {
                apps.push(RunningApp {
                    path: window.exe.clone(),
                    title: group.title.clone(),
                    windows: group.windows.len() as u32,
                    focused: group.focused,
                });
            }
        }
        apps
    }

    fn app_for_window(&self, window: &TaskWindow) -> Option<&AppEntry> {
        if let Some(id) = &window.app_id {
            return self.apps.iter().find(|app| app.id.eq_ignore_ascii_case(id));
        }
        self.apps
            .iter()
            .find(|app| app.target.as_deref().is_some_and(|target| target.eq_ignore_ascii_case(&window.exe)))
    }

    pub fn switcher_icon(&mut self, window: &TaskWindow) -> Option<Arc<RenderImage>> {
        let key = window.app_id.as_deref().unwrap_or(&window.exe);
        let source = task_icon_source(self.app_for_window(window), window.app_id.as_deref(), &window.exe);
        self.icon(key, &source)
    }

    /// Pinned dock apps first (with their windows counted), then other running apps by first appearance.
    fn rebuild_dock(&mut self) -> bool {
        let mut dock: Vec<DockApp> = Vec::new();
        for id in &self.state.dock_apps {
            if let Some(app) = self.app(id) {
                dock.push(DockApp {
                    key: app.id.clone(),
                    pinned_exe: app.target.clone(),
                    icon_source: app.launch_uri(),
                    title: app.name.clone(),
                    windows: Vec::new(),
                    focused: false,
                    app: Some(app.clone()),
                });
            }
        }
        let pinned = dock.len();
        for window in &self.windows {
            let key = window.app_id.as_deref().unwrap_or(&window.exe);
            if let Some(entry) = dock.iter_mut().find(|entry| {
                entry.key.eq_ignore_ascii_case(key)
                    || (window.app_id.is_none()
                        && entry.pinned_exe.as_ref().is_some_and(|exe| exe.eq_ignore_ascii_case(&window.exe)))
            }) {
                entry.windows.push(window.clone());
                entry.focused |= window.focused;
                continue;
            }
            let app = self.app_for_window(window).cloned();
            dock.push(DockApp {
                key: key.to_string(),
                pinned_exe: None,
                icon_source: task_icon_source(app.as_ref(), window.app_id.as_deref(), &window.exe),
                title: app.as_ref().map_or_else(|| window.title.clone(), |a| a.name.clone()),
                windows: vec![window.clone()],
                focused: window.focused,
                app,
            });
        }
        // Foreground changes reorder HWNDs, but existing dock buttons should stay under the pointer.
        dock[pinned..].sort_by_key(|entry| {
            self.dock.iter().position(|previous| previous.key.eq_ignore_ascii_case(&entry.key)).unwrap_or(usize::MAX)
        });
        if dock.as_slice() == self.dock.as_ref() {
            return false;
        }
        self.dock = dock.into();
        true
    }

    pub fn focus_dock_window(&mut self, task: Option<&TaskWindow>, cx: &mut Context<Self>) {
        if !task.is_some_and(|window| self.focus_window(window)) {
            self.notice = Some("Could not switch to that window. Check the open windows list.".into());
            self.refresh_windows_now(cx);
            cx.emit(StoreEvent::Hub);
        }
    }

    pub fn activate_dock(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.dock.iter().find(|d| d.id() == id) else { return };
        if let Some(window) = entry.windows.first().cloned() {
            self.focus_dock_window(Some(&window), cx);
        } else if let Some(app) = entry.app.clone() {
            self.launch(&app, false, cx);
        }
    }
}

/// Resolves a GSMTC `SourceAppUserModelId` (which can be an AUMID, an executable name like `Spotify.exe`,
/// a short stem like `MSEdge`, or a full executable path) against the installed `shell:AppsFolder` list.
pub fn find_player_app<'a>(apps: &'a [AppEntry], app_id: &str) -> Option<&'a AppEntry> {
    if app_id.is_empty() {
        return None;
    }
    if let Some(app) = apps.iter().find(|app| app.id.eq_ignore_ascii_case(app_id)) {
        return Some(app);
    }
    let file_name_lower =
        |path: &str| path.rsplit(['\\', '/']).next().filter(|name| !name.is_empty()).map(str::to_ascii_lowercase);
    let raw = app_id.rsplit(['\\', '/']).next().unwrap_or(app_id);
    if !raw.contains('!') {
        let lower = raw.to_ascii_lowercase();
        let wanted_exe = if lower.ends_with(".exe") { lower } else { format!("{lower}.exe") };
        if let Some(app) = apps.iter().find(|app| {
            app.target.as_deref().and_then(file_name_lower).is_some_and(|name| name == wanted_exe)
                || ((app.id.contains('\\') || app.id.contains('/'))
                    && file_name_lower(&app.id).is_some_and(|name| name == wanted_exe))
        }) {
            return Some(app);
        }
    }
    let stem = raw.rsplit('!').next().unwrap_or(raw);
    let stem = stem.strip_suffix(".exe").or_else(|| stem.strip_suffix(".EXE")).unwrap_or(stem);
    let readable = crate::media::player_name(app_id);
    apps.iter().find(|app| {
        (!readable.eq_ignore_ascii_case("app") && app.name.eq_ignore_ascii_case(&readable))
            || (!raw.contains('!')
                && !stem.eq_ignore_ascii_case("app")
                && app.id.rsplit_once('!').is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(stem)))
    })
}

/// Creates the store and wires window events into it.
pub fn create(
    data_dir: &Path,
    ipc: Option<ShellIpc>,
    restarted: bool,
    cx: &mut App,
) -> (Entity<Store>, win32::WindowEvents) {
    let store = cx.new(|cx| Store::new(data_dir, ipc, restarted, cx));
    let (poke, mut pokes) = unbounded::<bool>();
    let events = win32::WindowEvents::install(poke);
    let weak = store.downgrade();
    cx.spawn(async move |cx| {
        // Coalesce bursts (an app opening fires a dozen events) into one rescan per 150 ms.
        while let Some(mut destroyed) = pokes.next().await {
            cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
            while let Ok(next) = pokes.try_recv() {
                destroyed |= next;
            }
            // Delayed WM_CLOSE confirmations still need to update the edge dock over an app.
            if weak
                .update(
                    cx,
                    |store, cx| if destroyed { store.refresh_windows_now(cx) } else { store.refresh_windows(cx) },
                )
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
    (store, events)
}

fn workspace_exists(workspaces: &[SharedWorkspace], id: Option<&str>) -> bool {
    id.is_none_or(|id| workspaces.iter().any(|space| space.id == id))
}

fn removed_workspaces(before: &[SharedWorkspace], after: &[SharedWorkspace], selected: Option<&str>) -> Vec<String> {
    let mut removed: Vec<_> =
        before.iter().filter(|space| !workspace_exists(after, Some(&space.id))).map(|space| space.id.clone()).collect();
    // The tiler starts with the persisted ID before the first Launcher snapshot arrives.
    if let Some(id) = selected
        && !workspace_exists(after, selected)
        && !removed.iter().any(|old| old == id)
    {
        removed.push(id.to_owned());
    }
    removed
}

#[test]
fn workspace_snapshot_retires_stale_startup_selection_and_rejects_stale_targets() {
    let spaces = [SharedWorkspace { id: "code".into(), name: "Code".into(), items: vec![], plugins: vec![] }];
    assert_eq!(removed_workspaces(&[], &spaces, Some("gone")), ["gone"]);
    assert_eq!(removed_workspaces(&spaces, &[], Some("code")), ["code"]);
    assert!(removed_workspaces(&[], &spaces, Some("code")).is_empty());
    assert!(workspace_exists(&spaces, None));
    assert!(workspace_exists(&spaces, Some("code")));
    assert!(!workspace_exists(&spaces, Some("gone")));
}

/// The id prefix of a workspace tile that is not a Start menu app.
pub const WORKSPACE_ENTRY: &str = "workspace:";

/// A workspace's items as desktop tiles. Apps the Start menu lists are its entries (with their icons and menus);
/// other apps, folders and sites open what the hub resolved them to.
pub fn workspace_entries(items: &[SharedItem], apps: &[AppEntry]) -> Vec<AppEntry> {
    items
        .iter()
        .map(|item| {
            let installed = (item.kind == "app").then(|| {
                apps.iter().find(|app| {
                    app.id.eq_ignore_ascii_case(&item.target)
                        || app.target.as_deref().is_some_and(|target| target.eq_ignore_ascii_case(&item.target))
                })
            });
            match installed.flatten() {
                Some(app) => app.clone(),
                None => AppEntry {
                    id: format!("{WORKSPACE_ENTRY}{}", item.launch),
                    name: if item.kind == "app" { win32::app_label(&item.title) } else { item.title.clone() },
                    target: None,
                    launch: Some(item.launch.clone()),
                },
            }
        })
        .collect()
}

fn native_dock_allowed(
    state: &state::ShellState,
    layout: crate::stage::Layout,
    editing: bool,
    guard_confirmed: bool,
) -> bool {
    state.native_dock
        && state.island
        && state.replace_taskbar
        && !state.windowed
        && state.mode == ShellMode::Work
        && !editing
        && guard_confirmed
        && layout.bar_edge == crate::stage::Edge::Top
        && layout.bar != crate::stage::Bar::Kairos
        && layout.dock_edge == crate::stage::Edge::Bottom
        && layout.dock == crate::stage::Dock::Islands
        && layout.margin == 0
}

#[cfg(test)]
mod tests {
    #[test]
    fn disabled_tiling_ignores_stale_hub_wait_without_overwriting_notices() {
        let mut waiting = false;
        let mut notice = Some(super::STOPPING_TILING.into());
        assert!(!super::apply_tiling_waiting_report(false, true, &mut waiting, &mut notice));
        assert!(!waiting);
        assert_eq!(notice.as_deref(), Some(super::STOPPING_TILING));
        assert!(super::apply_tiling_waiting_report(false, false, &mut waiting, &mut notice));
        assert_eq!(notice.as_deref(), Some(super::STOPPING_TILING));

        notice = Some("Workspace save failed.".into());
        assert!(!super::apply_tiling_waiting_report(false, true, &mut waiting, &mut notice));
        assert_eq!(notice.as_deref(), Some("Workspace save failed."));
        assert!(super::apply_tiling_waiting_report(false, false, &mut waiting, &mut notice));
        assert_eq!(notice.as_deref(), Some("Workspace save failed."));

        assert!(super::apply_tiling_waiting_report(true, true, &mut waiting, &mut notice));
        assert!(waiting);
        assert!(notice.as_deref().is_some_and(|text| text.starts_with("The hub is tiling")));
        assert!(super::apply_tiling_waiting_report(true, false, &mut waiting, &mut notice));
        assert!(!waiting);
    }

    #[test]
    fn native_dock_is_opt_in_and_requires_compatible_confirmed_desktop() {
        let mut state = crate::state::ShellState::default();
        let layout = crate::stage::Layout::default();
        assert!(!super::native_dock_allowed(&state, layout, false, true));
        state.native_dock = true;
        state.replace_taskbar = true;
        assert!(super::native_dock_allowed(&state, layout, false, true));
        assert!(!super::native_dock_allowed(
            &state,
            crate::stage::Layout { bar: crate::stage::Bar::Kairos, ..layout },
            false,
            true,
        ));
        assert!(!super::native_dock_allowed(&state, layout, false, false));
        assert!(!super::native_dock_allowed(&state, layout, true, true));
        assert!(!super::native_dock_allowed(
            &state,
            crate::stage::Layout { dock_edge: crate::stage::Edge::Left, ..layout },
            false,
            true
        ));
        state.windowed = true;
        assert!(!super::native_dock_allowed(&state, layout, false, true));
        state.windowed = false;
        state.island = false;
        assert!(!super::native_dock_allowed(&state, layout, false, true));
    }
    #[test]
    fn packaged_icons_do_not_depend_on_app_enumeration() {
        let id = "Example_abc!App";
        let before = super::task_icon_source(None, Some(id), "ApplicationFrameHost.exe");
        assert_eq!(before, r"shell:AppsFolder\Example_abc!App");
        assert_eq!(before, super::task_icon_source(Some(&app(id, "Example", None)), Some(id), "Example.exe"));
        assert_eq!(super::task_icon_source(None, None, "Desktop.exe"), "Desktop.exe");
    }

    #[test]
    fn icon_resolution_covers_zoom_and_large_grid_artwork() {
        assert_eq!(super::icon_edge(1., 44.), 64);
        assert_eq!(super::icon_edge(2., 44.), 96);
        assert_eq!(super::icon_edge(1.5, 80.), 128);
        assert_eq!(super::icon_edge(4., 96.), 128);
    }

    use super::*;

    fn app(id: &str, name: &str, target: Option<&str>) -> AppEntry {
        AppEntry { id: id.into(), name: name.into(), target: target.map(Into::into), launch: None }
    }

    #[test]
    fn drawer_preserves_workspace_and_pin_priority_after_search() {
        let apps = [app("1", "Alpha", None), app("2", "Editor", None), app("3", "Xbox", None)];
        let mut current = None;
        Drawer::set_open(&mut current, true, || {
            Drawer::ordered_catalog([&apps[2], &apps[1], &apps[2]].into_iter().chain(&apps))
        });
        let mut drawer = current.unwrap();
        drawer.search("edit".into());
        assert_eq!(drawer.selected_app(), Some(&apps[1]));
        drawer.search(String::new());
        assert_eq!(drawer.results.iter().map(|app| app.id.as_str()).collect::<Vec<_>>(), ["3", "2", "1"]);
        assert!(Arc::ptr_eq(&drawer.results, &drawer.catalog));
    }

    #[test]
    fn workspace_items_become_desktop_tiles() {
        let snapshot: SharedProjects = serde_json::from_str(
            r#"{"projects":[],"workspaces":[{"id":"work","name":"Work","items":[
                {"kind":"app","title":"Editor","target":"C:\\Tools\\editor.exe","launch":"C:\\Tools\\editor.exe"},
                {"kind":"app","title":"Store","target":"Store_co!App","launch":"shell:AppsFolder\\Store_co!App"},
                {"kind":"app","title":"Game","target":"10","launch":"steam://rungameid/10"},
                {"kind":"folder","title":"Docs","target":"C:\\docs","launch":"C:\\docs"},
                {"kind":"website","title":"Mail","target":"https://mail.example.com","launch":"https://mail.example.com"}],
                "plugins":["helios.focus"]}]}"#,
        )
        .unwrap();
        let workspace = &snapshot.workspaces[0];
        let apps = [
            app("{6D809377}\\Tools\\editor.exe", "Editor (Start menu)", Some(r"c:\tools\EDITOR.exe")),
            app("Store_co!App", "Store app", None),
        ];
        let tiles = workspace_entries(&workspace.items, &apps);
        let names: Vec<&str> = tiles.iter().map(|tile| tile.name.as_str()).collect();
        assert_eq!(names, ["Editor (Start menu)", "Store app", "Game", "Docs", "Mail"]);
        // Installed apps keep their Start menu entry; the rest open what the hub resolved.
        assert_eq!(tiles[0], apps[0]);
        assert_eq!(tiles[1].launch_uri(), r"shell:AppsFolder\Store_co!App");
        assert_eq!(tiles[2].launch_uri(), "steam://rungameid/10");
        assert_eq!(tiles[3].launch_uri(), r"C:\docs");
        assert_eq!(tiles[4].launch_uri(), "https://mail.example.com");
        assert_eq!(workspace.plugins, ["helios.focus"]);
        // An older snapshot without workspaces or plugins still reads.
        let old: SharedProjects = serde_json::from_str(r#"{"projects":[]}"#).unwrap();
        assert!(old.workspaces.is_empty());
        let bare: SharedWorkspace = serde_json::from_str(r#"{"id":"a","name":"A","items":[]}"#).unwrap();
        assert!(bare.plugins.is_empty());
    }

    #[test]
    fn resolves_gsmtc_app_ids_against_installed_apps() {
        let apps = vec![
            app(
                r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\Spotify\Spotify.exe",
                "Spotify",
                Some(r"C:\Users\me\AppData\Roaming\Spotify\Spotify.exe"),
            ),
            app("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic", "Media Player", None),
            app(r"Chrome", "Google Chrome", Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe")),
            app("MSEdge", "Microsoft Edge", Some(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe")),
            app("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", "Calculator", None),
        ];

        assert_eq!(find_player_app(&apps, "Spotify.exe").map(|a| a.name.as_str()), Some("Spotify"));
        assert_eq!(
            find_player_app(&apps, "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic").map(|a| a.name.as_str()),
            Some("Media Player")
        );
        assert_eq!(
            find_player_app(&apps, r"C:\Program Files\Google\Chrome\Application\chrome.exe").map(|a| a.name.as_str()),
            Some("Google Chrome")
        );
        assert_eq!(find_player_app(&apps, "msedge").map(|a| a.name.as_str()), Some("Microsoft Edge"));
        // Generic `!App` packaged IDs must not falsely match an unrelated MSIX app ending in `!App`.
        assert_eq!(find_player_app(&apps, "Unknown.Player_abc!App"), None);

        // Store-packaged Spotify (no shortcut target, AppsFolder ID is a package AUMID) still resolves from `Spotify.exe`.
        let store_only = vec![app("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "Spotify", None)];
        assert_eq!(find_player_app(&store_only, "Spotify.exe").map(|a| a.name.as_str()), Some("Spotify"));
    }
}
