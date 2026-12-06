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

use crate::ipc::ShellIpc;
use crate::state::{self, CodingApp, Project, SharedProjects, ShellState};
use crate::win32::{self, AppEntry, TaskWindow};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreEvent {
    Mode,
    Windowed,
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
    /// The widget layout or the Edit widgets mode changed.
    Widgets,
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

    pub fn preview_window(&self) -> Option<&TaskWindow> {
        self.windows.iter().find(|window| !window.minimized)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Drawer {
    pub query: String,
}

pub struct Store {
    pub state: ShellState,
    state_path: PathBuf,
    pub apps: Vec<AppEntry>,
    pub apps_loaded: bool,
    pub icons: HashMap<String, Option<Arc<RenderImage>>>,
    icon_requests: UnboundedSender<(String, String)>,
    pub projects: Vec<Project>,
    project_read: u64,
    shared_projects_loaded: bool,
    pub coding_app: Option<CodingApp>,
    pending_projects: VecDeque<(u64, String, bool)>,
    next_project_edit: u64,
    project_edit_session: Option<u64>,
    pub dock: Rc<[DockApp]>,
    windows: Vec<TaskWindow>,
    pub drawer: Option<Drawer>,
    pub hub: Option<String>,
    hub_sessions: BTreeMap<u64, String>,
    pub ipc: Option<ShellIpc>,
    pub hwnd: Option<HWND>,
    pending_present: Option<Option<bool>>,
    pub notice: Option<String>,
    /// Edit widgets mode: widgets can be dragged, and hidden ones added.
    pub editing_widgets: bool,
    /// The widget canvas's size in cells, as last laid out. Layout edits are checked against it.
    pub widget_canvas: (u8, u8),
}

impl EventEmitter<StoreEvent> for Store {}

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

impl Store {
    pub fn new(data_dir: &Path, ipc: Option<ShellIpc>, cx: &mut Context<Self>) -> Self {
        let state_path = data_dir.join(state::FILE_NAME);
        let state = ShellState::load(&state_path);
        let (icon_requests, icon_jobs) = unbounded::<(String, String)>();
        let (icon_results, mut icon_done) = unbounded::<(String, Option<win32::IconPixels>)>();
        std::thread::Builder::new()
            .name("helios-shell-icons".into())
            .spawn(move || {
                win32::with_sta(|| {
                    let jobs = futures::executor::block_on_stream(icon_jobs);
                    for (key, source) in jobs {
                        let _ = icon_results.unbounded_send((key, win32::shell_icon(&source, 64)));
                    }
                })
            })
            .expect("icon thread starts");
        cx.spawn(async move |this, cx| {
            while let Some((key, pixels)) = icon_done.next().await {
                let image = pixels.and_then(|p| {
                    let buffer = image::RgbaImage::from_raw(p.width, p.height, p.bgra)?;
                    Some(Arc::new(RenderImage::new(smallvec![image::Frame::new(buffer)])))
                });
                if this
                    .update(cx, |store, cx| {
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

        let mut store = Self {
            projects: Vec::new(),
            project_read: 0,
            shared_projects_loaded: false,
            coding_app: None,
            pending_projects: VecDeque::new(),
            next_project_edit: 0,
            project_edit_session: None,
            state,
            state_path,
            apps: Vec::new(),
            apps_loaded: false,
            icons: HashMap::new(),
            icon_requests,
            dock: Rc::default(),
            windows: Vec::new(),
            drawer: None,
            hub: None,
            hub_sessions: BTreeMap::new(),
            ipc,
            hwnd: None,
            pending_present: None,
            notice: None,
            editing_widgets: false,
            widget_canvas: (3, 5),
        };
        store.read_projects(cx);
        store.load_apps(cx);
        store
    }

    fn save(&mut self) {
        if let Err(error) = self.state.save(&self.state_path) {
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

    pub fn desktop_apps(&self) -> Vec<AppEntry> {
        self.state.pinned_apps.as_deref().unwrap_or_default().iter().filter_map(|id| self.app(id)).cloned().collect()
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

    /// The icon for `key`, asking the icon thread for it the first time.
    pub fn icon(&mut self, key: &str, source: &str) -> Option<Arc<RenderImage>> {
        match self.icons.get(key) {
            Some(icon) => icon.clone(),
            None => {
                self.icons.insert(key.to_string(), None);
                let _ = self.icon_requests.unbounded_send((key.to_string(), source.to_string()));
                None
            }
        }
    }

    pub fn set_mode(&mut self, mode: ShellMode, cx: &mut Context<Self>) {
        if self.state.mode == mode {
            return;
        }
        self.state.mode = mode;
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
        self.state.windowed = windowed;
        self.save();
        window.toggle_fullscreen();
        if let Some(hwnd) = self.hwnd {
            win32::style_shell_window(hwnd, !self.state.windowed);
        }
        cx.emit(StoreEvent::Windowed);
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

    /// Settings live in the WinUI 3 hub. With a hub connected the request goes over the pipe; otherwise protocol
    /// activation starts it (and it exits again when closed).
    pub fn open_settings(&mut self, page: Option<&str>, cx: &mut Context<Self>) {
        if self.hub.is_some() {
            self.send(ShellMessage::OpenSettings { page: page.map(str::to_string) });
        } else if let Err(error) = win32::open_hub_settings(page) {
            self.notice = Some(format!("Could not open Helios settings: {error}"));
            cx.emit(StoreEvent::Hub);
        }
    }

    pub fn hub_connected(&mut self, session: u64, client: String, cx: &mut Context<Self>) {
        self.hub_sessions.insert(session, client.clone());
        self.hub = Some(client);
        self.send(ShellMessage::Mode { mode: self.state.mode });
        self.send(ShellMessage::RunningApps { apps: self.running_apps() });
        if self.hub.as_deref() == Some("helios-hub") {
            self.send_pending_project(session);
        }
        cx.emit(StoreEvent::Hub);
    }

    pub fn hub_disconnected(&mut self, session: u64, cx: &mut Context<Self>) {
        self.hub_sessions.remove(&session);
        if self.project_edit_session == Some(session) {
            self.project_edit_session = None;
            if let Some(session) = self.project_hub_session() {
                self.send_pending_project(session);
            }
        }
        let hub = self.hub_sessions.last_key_value().map(|(_, client)| client.clone());
        if self.hub != hub {
            self.hub = hub;
            cx.emit(StoreEvent::Hub);
        }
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
                (true, projects, snapshot.coding_app)
            } else {
                let projects = folders.iter().map(|f| Project::read(f, home.as_deref())).collect();
                (false, projects, None)
            }
        });
        cx.spawn(async move |this, cx| {
            let (shared, projects, coding_app) = read.await;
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
            });
        })
        .detach();
    }

    fn project_hub_session(&self) -> Option<u64> {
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
        let delivered = self.project_hub_session().is_some_and(|session| self.send_pending_project(session));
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
            _ => win32::shell_open(&app.launch_uri(), None, None, None),
        };
        if let Err(error) = result {
            self.notice = Some(format!("Could not open {}: {error}", app.name));
            cx.emit(StoreEvent::Hub);
        }
    }

    pub fn open_location(&self, app: &AppEntry) {
        if let Some(target) = &app.target {
            let _ = win32::shell_open("explorer.exe", None, Some(&format!("/select,\"{target}\"")), None);
        }
    }

    pub fn toggle_desktop_app(&mut self, id: &str, cx: &mut Context<Self>) {
        self.state.toggle_app(id);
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

    pub fn set_drawer(&mut self, drawer: Option<Drawer>, cx: &mut Context<Self>) {
        if self.drawer != drawer {
            self.drawer = drawer;
            cx.emit(StoreEvent::Drawer);
        }
    }

    // Desktop widgets ---------------------------------------------------------------------------------------------

    pub fn set_editing_widgets(&mut self, editing: bool, cx: &mut Context<Self>) {
        if self.editing_widgets != editing {
            self.editing_widgets = editing;
            cx.emit(StoreEvent::Widgets);
        }
    }

    /// Applies one layout edit against the canvas as it is laid out now; saves and repaints only when it changed.
    pub fn edit_widgets(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut crate::widget_grid::WidgetLayout, u8, u8) -> bool,
    ) -> bool {
        let (columns, rows) = self.widget_canvas;
        if !edit(&mut self.state.widgets, columns, rows) {
            return false;
        }
        self.save();
        cx.emit(StoreEvent::Widgets);
        true
    }

    pub fn reset_view(&mut self, cx: &mut Context<Self>) {
        self.set_editing_widgets(false, cx);
        self.set_drawer(None, cx);
        self.set_mode(ShellMode::Work, cx);
        cx.emit(StoreEvent::ResetView);
    }

    // Running windows ---------------------------------------------------------------------------------------

    /// Rescans windows only while the dock can be seen. Foreground or restore changes wake the scan on return.
    pub fn refresh_windows(&mut self, cx: &mut Context<Self>) {
        let occluded = self.hwnd.is_none_or(win32::desktop_occluded);
        win32::set_window_scan_skipped(occluded);
        if occluded {
            return;
        }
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
                icon_source: app.as_ref().map_or_else(|| window.exe.clone(), AppEntry::launch_uri),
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

    pub fn activate_dock(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.dock.iter().find(|d| d.id() == id) else { return };
        if let Some(window) = entry.windows.first() {
            win32::focus_task_window(window);
        } else if let Some(app) = entry.app.clone() {
            self.launch(&app, false, cx);
        }
    }
}

/// Creates the store and wires window events into it.
pub fn create(data_dir: &Path, ipc: Option<ShellIpc>, cx: &mut App) -> (Entity<Store>, win32::WindowEvents) {
    let store = cx.new(|cx| Store::new(data_dir, ipc, cx));
    let (poke, mut pokes) = unbounded::<()>();
    let events = win32::WindowEvents::install(poke);
    let weak = store.downgrade();
    cx.spawn(async move |cx| {
        // Coalesce bursts (an app opening fires a dozen events) into one rescan per 150 ms.
        while pokes.next().await.is_some() {
            cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
            while pokes.try_recv().is_ok() {}
            if weak.update(cx, |store, cx| store.refresh_windows(cx)).is_err() {
                break;
            }
        }
    })
    .detach();
    (store, events)
}
