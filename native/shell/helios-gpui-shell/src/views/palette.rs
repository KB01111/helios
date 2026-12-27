//! Quick Access: the keyboard palette for what you do all day. One field searches apps, open windows, pinned
//! project folders, recent files, Helios commands and Windows Settings pages (`crate::system_search`); Enter runs the
//! selected result. It opens from anywhere with the
//! `quickAccessShortcut` (Alt+Space by default), and Escape hands the foreground back to the app it came from.
//! Only "Helios settings" starts the WinUI hub; everything else happens here. Ranking lives in `crate::palette`.

use std::path::PathBuf;
use std::time::Instant;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, ElementId, Entity, FocusHandle, Focusable, FontWeight, ImageSource,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, img, point, px,
};
use helios_ipc::shell::ShellMode;
use helios_theme::Theme;

use crate::palette::{self, Entry, Kind};
use crate::store::{ControlCenterFocus, Store, StoreEvent};
use crate::theme::{ThemeGlobal, glyph, hsla, icon, mono, theme};
use crate::win32::{self, AppEntry, TaskWindow};

#[path = "overview.rs"]
mod overview;
const WIDTH: f32 = 640.;
const ROW_HEIGHT: f32 = 48.;
const VISIBLE_ROWS: usize = 8;

// Percentage padding resolves against width, so it can push the footer
// off-screen on wide displays. Reserve the header, footer and both borders.
fn palette_layout(height: f32) -> (f32, f32) {
    let chrome = 52. + 36. + 2.;
    let rows = ROW_HEIGHT * VISIBLE_ROWS as f32 + 2. * (VISIBLE_ROWS - 1) as f32 + 16.;
    let space = (height - chrome - 16.).max(0.);
    let top = (height * 0.14).min((space - rows).max(0.) * 0.5);
    (top, rows.min(space - top))
}

#[test]
fn quick_access_keeps_footer_and_complete_rows_in_view() {
    for height in [400., 560., 700., 960.] {
        let (top, list) = palette_layout(height);
        assert!(top >= 0. && top + list + 90. <= height - 16.);
        assert!(list >= ROW_HEIGHT + 16.);
    }
    assert_eq!(palette_layout(700.).1, 414.);
}
/// Windows Search files always shown when there are any, however many other results match.
const FILES_KEPT: usize = 3;
const LIMIT: usize = 60;
const MAX_QUERY: usize = 96;
const PLACEHOLDER: &str = "Search apps, windows, folders, files and settings";
/// Apps on the empty palette, after windows and projects: the dock's and the desktop's pins.
const FEATURED_APPS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    ControlCenter,
    Sound,
    Mute,
    AllApps,
    Mode(ShellMode),
    Home,
    EditWidgets,
    Theme(&'static str),
    Telemetry,
    Windowed,
    ReplaceTaskbar,
    ReturnToWindows,
    /// Shows Windows' own taskbar for a moment while Helios replaces it (tray icons, the clock flyout).
    TaskbarPeek,
    /// Turns Helios Desktop's window tiling on or off.
    Tiling,
    /// Editor on the left, browser top right, AI app bottom right.
    CodeWorkspace,
    /// Choose the Code workspace's editor, browser and AI app (`code_setup.rs`), without leaving Quick Access.
    ConfigureCodeWorkspace,
    Retile,
    Mosaic,
    TilingGaps,
    TrayIcons,
    /// Windows' own flyouts and dialogs, opened as they are: nothing here imitates them.
    Networks,
    Notifications,
    PowerOptions,
    HeliosSettings,
    HeliosAi,
    WindowsSettings,
    Lock,
    DisplayOff,
}

#[derive(Clone, Debug, PartialEq)]
enum Target {
    App(AppEntry),
    Window(TaskWindow),
    Project(PathBuf),
    /// A `shell:Recent` shortcut.
    File(PathBuf),
    Command(Command),
    /// An `ms-settings:` URI.
    Setting(&'static str),
    /// A calculator result; Enter copies it.
    Calculation(String),
    /// A file or folder from a typed path or from Windows Search (`true`: a folder).
    Found(PathBuf, bool),
    /// A plugin's command, run by Helios Core: plugin id, command id and title.
    Plugin(String, String, String),
    /// Open the Helios AI drawer without submitting a prompt.
    AiOpen,
    /// Open the Helios AI drawer and submit a prompt immediately.
    AiAsk(String),
    /// Launch a terminal coding CLI (`claude`, `codex`, `gemini`) rooted in a local folder.
    CodingCli {
        cli: &'static str,
        folder: PathBuf,
        project_name: String,
    },
}

/// Parsed prefix shortcut in Quick Access for Helios AI (`?`, `/ai`) or coding CLIs (`/claude`, `/codex`, `/gemini`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaletteAiAction {
    OpenAi,
    AskAi(String),
    LaunchCodingCli { cli: &'static str, filter: String },
}

pub(crate) fn parse_ai_prefix(query: &str) -> Option<PaletteAiAction> {
    let trimmed = query.trim();
    if let Some(rest) = trimmed.strip_prefix('?') {
        let prompt = rest.trim();
        return Some(if prompt.is_empty() {
            PaletteAiAction::OpenAi
        } else {
            PaletteAiAction::AskAi(prompt.to_owned())
        });
    }
    let lower = trimmed.to_ascii_lowercase();
    let split_slash = |prefix: &str| -> Option<String> {
        let rest = lower.strip_prefix(prefix)?;
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            // Slice the original string so the prompt/filter preserves user casing.
            Some(trimmed[prefix.len()..].trim().to_owned())
        } else {
            None
        }
    };
    if let Some(prompt) = split_slash("/ai") {
        return Some(if prompt.is_empty() { PaletteAiAction::OpenAi } else { PaletteAiAction::AskAi(prompt) });
    }
    for cli in ["claude", "codex", "gemini"] {
        let prefix = format!("/{cli}");
        if let Some(filter) = split_slash(&prefix) {
            return Some(PaletteAiAction::LaunchCodingCli { cli, filter });
        }
    }
    None
}

fn cli_display_name(cli: &str) -> &'static str {
    match cli {
        "claude" => "Claude",
        "codex" => "Codex",
        "gemini" => "Gemini",
        _ => "Terminal",
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Glyph {
    Static(&'static str),
    /// A shell icon, by cache key and parsing name (as the dock and the grid load them).
    Shell {
        key: String,
        source: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct Row {
    target: Target,
    glyph: Glyph,
}

fn command(title: &str, detail: &str, keywords: &str, glyph: &'static str, command: Command) -> Entry<Row> {
    Entry {
        kind: Kind::Command,
        title: title.into(),
        detail: detail.into(),
        keywords: keywords.into(),
        target: Row { target: Target::Command(command), glyph: Glyph::Static(glyph) },
    }
}

fn commands(store: &Store) -> Vec<Entry<Row>> {
    let state = &store.state;
    let mode = |m: ShellMode, name: &str, glyph: &'static str| {
        let current = state.mode == m;
        command(
            &format!("{name} mode"),
            if current { "The current mode" } else { "Switch the desktop" },
            "workspace mode desktop",
            glyph,
            Command::Mode(m),
        )
    };
    vec![
        command(
            "Control Center",
            "Wi-Fi, Bluetooth, sound and brightness",
            "quick settings wifi bluetooth brightness battery",
            glyph::CONTROLS,
            Command::ControlCenter,
        ),
        command(
            "Sound",
            "Set the volume with the arrow keys",
            "volume audio speaker loud quiet",
            glyph::VOLUME,
            Command::Sound,
        ),
        command("Mute or unmute", "The default speaker", "sound volume silence audio", glyph::MUTED, Command::Mute),
        command(
            "All apps",
            "Browse every installed app",
            "drawer start applications programs",
            glyph::ALL_APPS,
            Command::AllApps,
        ),
        mode(ShellMode::Work, "Work", glyph::CODE),
        mode(ShellMode::Play, "Play", glyph::MUSIC),
        mode(ShellMode::Games, "Games", glyph::PLAY),
        command(
            "PixelPerch theme",
            "Apply desktop theme",
            "appearance colors",
            glyph::SETTINGS,
            Command::Theme(helios_theme::PIXELPERCH),
        ),
        command(
            "Ink theme",
            "Apply desktop theme",
            "appearance colors",
            glyph::SETTINGS,
            Command::Theme(helios_theme::INK),
        ),
        command(
            "Blue Space theme",
            "Apply desktop theme",
            "appearance colors",
            glyph::SETTINGS,
            Command::Theme(helios_theme::BLUE_SPACE),
        ),
        command("Home", "Close overlays and scroll to the top", "desktop reset top", glyph::HOME, Command::Home),
        command(
            "Edit Desktop",
            "Arrange widgets, bar and dock in the Stage Editor",
            "layout customize desktop widgets stage editor",
            glyph::ADD,
            Command::EditWidgets,
        ),
        command(
            if state.telemetry_visible { "Hide performance readout" } else { "Show performance readout" },
            "Frames per second and frame time",
            "fps telemetry performance frame",
            glyph::PULSE,
            Command::Telemetry,
        ),
        command(
            if state.windowed { "Fill the screen" } else { "Show Helios in a window" },
            "Helios mode (F11)",
            "helios mode fullscreen windowed preview f11",
            if state.windowed { glyph::FULL_SCREEN } else { glyph::WINDOWED },
            Command::Windowed,
        ),
        command(
            if state.replace_taskbar { "Bring back the Windows taskbar" } else { "Replace the Windows taskbar" },
            "Helios's bar and dock take its place on the full-screen desktop",
            "taskbar explorer hide replace shell panel",
            glyph::WINDOWED,
            Command::ReplaceTaskbar,
        ),
        command(
            "Return to Windows",
            &format!(
                "The Windows taskbar comes back and Helios becomes a window ({})",
                crate::hotkey::RETURN_TO_WINDOWS_LABEL
            ),
            "exit leave quit restore taskbar explorer escape recovery back windows desktop",
            glyph::WINDOWED,
            Command::ReturnToWindows,
        ),
        command(
            "Taskbar and tray icons",
            if store.takeover_phase == crate::takeover::Phase::Active {
                "Shows the Windows taskbar until you leave it"
            } else {
                "The Windows taskbar is already showing"
            },
            "tray notification area system icons overflow clock calendar taskbar hidden icons",
            glyph::WINDOWED,
            Command::TaskbarPeek,
        ),
        command(
            if state.tray_icons == crate::tray::TrayMode::Off {
                "Show tray icons in the bar"
            } else {
                "Leave tray icons to Windows"
            },
            if state.tray_icons == crate::tray::TrayMode::Off {
                "While the Windows taskbar is hidden, the apps' notification icons sit in the Helios bar"
            } else {
                "The Helios bar stops showing the apps' notification icons"
            },
            "tray notification area system icons overflow hidden icons bar",
            glyph::TRAY,
            Command::TrayIcons,
        ),
        command(
            if state.tiling { "Stop tiling windows" } else { "Tile windows" },
            if store.tiling_waiting {
                "Waiting for the hub's Helios mode tiling to stop"
            } else if state.tiling {
                "Windows go back where they were"
            } else {
                "Open apps share the screen: a main window and a stack (Ctrl+Alt+Win+Arrow to move around)"
            },
            "tile tiling tiler layout master stack arrange snap windows grid",
            glyph::WINDOWED,
            Command::Tiling,
        ),
        command(
            "Code workspace",
            "Your editor on the left, browser top right and AI app bottom right (Ctrl+Alt+Win+C)",
            "code coding develop programming editor browser ai workspace layout",
            glyph::CODE,
            Command::CodeWorkspace,
        ),
        command(
            super::code_setup::TITLE,
            "Choose the editor, browser and AI app it opens",
            "code coding workspace configure setup settings choose change pick editor browser ai apps default",
            glyph::SETTINGS,
            Command::ConfigureCodeWorkspace,
        ),
        command(
            "Toggle Mosaic layout",
            "Keep natural sizes or return to Master",
            "tile layout",
            glyph::MONITOR,
            Command::Mosaic,
        ),
        command(
            "Retile windows",
            if state.tiling { "Put every window back in its tile" } else { "Window tiling is off" },
            "tile tiling arrange reflow fix layout",
            glyph::WINDOWED,
            Command::Retile,
        ),
        command(
            "Tile gaps",
            &format!("Now {}; steps through none, small, medium and large", state.tiling_gaps),
            "tile tiling gap gaps spacing margin padding",
            glyph::WINDOWED,
            Command::TilingGaps,
        ),
        command(
            "Helios settings",
            "Opens the Helios hub",
            "preferences theme accent library xbox hub",
            glyph::LOGO,
            Command::HeliosSettings,
        ),
        command(
            "Helios AI",
            "Open the Helios AI drawer (Alt+A)",
            "ai assistant chat mcp copilot agent",
            glyph::BOLT,
            Command::HeliosAi,
        ),
        command(
            "Windows Settings",
            "System settings",
            "ms-settings control panel preferences",
            glyph::SETTINGS,
            Command::WindowsSettings,
        ),
        command(
            "Wi-Fi networks",
            "Windows' network list: connect, disconnect, VPN",
            "wifi wireless network internet connect ssid vpn ethernet",
            glyph::WIFI,
            Command::Networks,
        ),
        command(
            "Notifications",
            "The notifications Windows is holding: open, dismiss, clear",
            "notification center toast alerts calendar action center messages",
            glyph::BELL,
            Command::Notifications,
        ),
        command(
            "Sleep, restart or shut down",
            "Windows' shut-down dialog",
            "power off shutdown restart reboot sleep hibernate sign out log off",
            glyph::POWER,
            Command::PowerOptions,
        ),
        command("Lock", "Lock the PC", "sign out away", glyph::LOCK, Command::Lock),
        command("Turn off display", "Wakes on input", "screen monitor sleep", glyph::DISPLAY, Command::DisplayOff),
    ]
}

fn app_entry(app: &AppEntry) -> Entry<Row> {
    let file = app.target.as_deref().and_then(|t| std::path::Path::new(t).file_stem()).map(|s| s.to_string_lossy());
    Entry {
        kind: Kind::App,
        title: app.name.clone(),
        detail: "App".into(),
        keywords: file.map(|f| f.into_owned()).unwrap_or_default(),
        target: Row {
            target: Target::App(app.clone()),
            glyph: Glyph::Shell { key: app.id.clone(), source: app.launch_uri() },
        },
    }
}

fn window_entries(store: &Store) -> Vec<Entry<Row>> {
    store
        .windows()
        .iter()
        .map(|window| {
            let group = store.dock.iter().find(|group| group.windows.iter().any(|w| w.hwnd == window.hwnd));
            let app_name = group.map(|g| g.title.clone()).unwrap_or_default();
            let exe = std::path::Path::new(&window.exe).file_stem().map(|s| s.to_string_lossy().into_owned());
            let glyph = match group {
                Some(group) => Glyph::Shell { key: group.key.clone(), source: group.icon_source.clone() },
                None => Glyph::Static(glyph::MONITOR),
            };
            Entry {
                kind: Kind::Window,
                title: window.title.clone(),
                detail: if app_name.is_empty() || app_name == window.title {
                    "Open window".into()
                } else {
                    format!("{app_name} · open window")
                },
                keywords: format!("{app_name} {}", exe.unwrap_or_default()),
                target: Row { target: Target::Window(window.clone()), glyph },
            }
        })
        .collect()
}

/// Local Windows drive roots only (such as `C:\dev\app`), rejecting UNC/network paths to avoid stalls and credential
/// prompts when opening or scanning project folders.
fn is_local_drive_path(path: &std::path::Path) -> bool {
    let raw = path.to_string_lossy();
    let bytes = raw.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn project_entries(store: &Store) -> Vec<Entry<Row>> {
    store
        .projects
        .iter()
        .filter(|project| is_local_drive_path(&project.path))
        .map(|project| Entry {
            kind: Kind::Project,
            title: project.name.clone(),
            detail: match &project.branch {
                Some(branch) => format!("{} · {branch}", project.short_path),
                None => project.short_path.clone(),
            },
            keywords: format!("{} project folder", project.short_path),
            target: Row { target: Target::Project(project.path.clone()), glyph: Glyph::Static(glyph::FOLDER) },
        })
        .collect()
}

fn recent_file_entries(store: &Store) -> Vec<Entry<Row>> {
    store
        .recent_files
        .iter()
        .map(|file| {
            let source = file.link.display().to_string();
            let key = file.icon_key();
            Entry {
                kind: Kind::File,
                title: file.name.clone(),
                detail: "Recent file".into(),
                keywords: "recent file document".into(),
                target: Row { target: Target::File(file.link.clone()), glyph: Glyph::Shell { key, source } },
            }
        })
        .collect()
}

fn settings_entries() -> impl Iterator<Item = Entry<Row>> {
    crate::system_search::SETTINGS_PAGES.iter().map(|page| Entry {
        kind: Kind::Setting,
        title: page.title.into(),
        detail: "Windows Settings".into(),
        keywords: format!("settings {}", page.keywords),
        target: Row { target: Target::Setting(page.uri), glyph: Glyph::Static(glyph::SETTINGS) },
    })
}

/// Everything the palette can search, and the shorter list it shows before you type. Recent files and Settings pages
/// only appear once you type, as in the Start menu's search.
fn candidates(store: &Store, query: &str) -> Vec<Entry<Row>> {
    let mut entries = window_entries(store);
    entries.extend(project_entries(store));
    if query.trim().is_empty() {
        entries.extend(store.quick_launch_apps(FEATURED_APPS).iter().map(app_entry));
        entries.extend(commands(store));
    } else {
        entries.extend(commands(store));
        entries.extend(store.apps.iter().map(app_entry));
        entries.extend(recent_file_entries(store));
        entries.extend(settings_entries());
    }
    entries
}

/// A file or folder found for the query (a typed path's folder, or Windows Search).
fn found_entry(found: &crate::file_search::Found, query: &str) -> Entry<Row> {
    let parent = found.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let detail = match parent.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => parent,
    };
    Entry {
        kind: Kind::File,
        title: found.name(),
        detail,
        // Windows Search matched it on the query; keep it matching when ranked with everything else.
        keywords: format!("{query} file"),
        target: Row {
            target: Target::Found(found.path.clone(), found.folder),
            glyph: Glyph::Static(if found.folder { glyph::FOLDER } else { glyph::FILE }),
        },
    }
}

fn plugin_entry(command: &crate::plugins::PluginCommand) -> Entry<Row> {
    Entry {
        kind: Kind::Command,
        title: command.title.clone(),
        detail: format!("Plugin · {}", command.plugin),
        keywords: format!("{} plugin", command.keywords),
        target: Row {
            target: Target::Plugin(command.plugin.clone(), command.id.clone(), command.title.clone()),
            glyph: Glyph::Static(glyph::BOLT),
        },
    }
}

fn calculation_entry(query: &str) -> Option<Entry<Row>> {
    if !crate::calc::looks_like_math(query) {
        return None;
    }
    let text = crate::calc::format(crate::calc::evaluate(query)?);
    Some(Entry {
        kind: Kind::Calculation,
        title: text.clone(),
        detail: format!("{} · Enter copies the result", query.trim().trim_start_matches('=')),
        keywords: String::new(),
        target: Row { target: Target::Calculation(text), glyph: Glyph::Static(glyph::CALCULATOR) },
    })
}

fn kind_label(entry: &Entry<Row>) -> &'static str {
    match &entry.target.target {
        Target::Found(_, true) => return "Folder",
        Target::Found(..) => return "File",
        Target::Plugin(..) => return "Plugin",
        Target::AiOpen | Target::AiAsk(_) => return "AI",
        Target::CodingCli { cli, .. } => return cli_display_name(cli),
        _ => {}
    }
    match entry.kind {
        Kind::Calculation => "Calculator",
        Kind::Window => "Window",
        Kind::App => "App",
        Kind::Project => "Folder",
        Kind::File => "Recent",
        Kind::Command => "Helios",
        Kind::Setting => "Settings",
    }
}

pub struct Palette {
    motion: super::OverlayMotion,
    highlight: crate::glide::Glide,
    store: Entity<Store>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    overview: overview::Grid,
    query: String,
    selected: usize,
    results: Vec<Entry<Row>>,
    /// Files found for the current query, never retained across edits or openings.
    found: palette::Lookup<crate::file_search::Found>,
    /// Counts openings, so each plays the entrance once.
    opened: u64,
    /// The enabled plugins' commands, read from Helios Core when Quick Access opens (none without Core).
    plugin_commands: palette::Lookup<crate::plugins::PluginCommand>,
    /// Configure Code workspace, while it is open in place of the results.
    pub(super) code: Option<super::code_setup::CodeSetup>,
    _subscriptions: Vec<Subscription>,
}

impl Palette {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |this, store, event, cx| {
                let open = store.read(cx).palette_open;
                match event {
                    StoreEvent::Palette if !open => {
                        this.code = None;
                        this.overview = Default::default();
                        this.found.reset();
                        this.plugin_commands.reset();
                        this.results.clear();
                        this.selected = 0;
                        cx.notify();
                    },
                    StoreEvent::Palette if open => {
                        this.code = None;
                        this.opened += 1;
                        this.highlight=crate::glide::Glide::at(0.,Instant::now());
                        cx.notify();
                        this.query.clear();
                        this.results.clear();
                        this.selected = 0;
                        this.found.reset();
                        let plugins = this.plugin_commands.reset();
                        this.refresh(cx);
                        this.read_plugin_commands(plugins, cx);
                        // `HELIOS_SHELL_QUERY` types a query into the first opening, for screenshots and checks.
                        if this.opened == 1
                            && let Ok(query) = std::env::var("HELIOS_SHELL_QUERY")
                        {
                            this.set_query(query, cx);
                        }
                        if this.opened == 1 && std::env::var("HELIOS_SHELL_OPEN").is_ok_and(|v| v == "code-workspace") {
                            this.open_code_setup(cx);
                        }
                    }
                    StoreEvent::Apps
                    | StoreEvent::Running
                    | StoreEvent::Projects
                    | StoreEvent::Mode
                    | StoreEvent::RecentFiles
                    // Tiling and takeover state show in command descriptions ("waiting for the hub", "Stop tiling").
                    | StoreEvent::Hub
                    | StoreEvent::Takeover
                        if open =>
                    {
                        this.refresh(cx);
                        // The app list or the hub's coding app changed: describe the choices again.
                        if matches!(event, StoreEvent::Apps | StoreEvent::Projects) && this.code.is_some() {
                            this.code_reload(cx);
                        }
                    }
                    StoreEvent::Icons if open => cx.notify(),
                    _ => {}
                }
            }),
        ];
        Self {
            motion: super::OverlayMotion::new(false),
            highlight: crate::glide::Glide::at(0., Instant::now()),
            store,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            overview: Default::default(),
            query: String::new(),
            selected: 0,
            results: Vec::new(),
            found: Default::default(),
            opened: 0,
            plugin_commands: Default::default(),
            code: None,
            _subscriptions: subscriptions,
        }
    }

    /// Re-ranks for the current query. Keeps the selected result when it is still there (a window opening in
    /// the background must not move the highlight under the user, even if its title changed).
    /// The results for the current query: a typed path lists its folder (in that order); anything else is ranked
    /// with the files Windows Search found, after a calculator result when the query is a sum.
    fn compute(&self, store: &Store) -> Vec<Entry<Row>> {
        if let Some(action) = parse_ai_prefix(&self.query) {
            return match action {
                PaletteAiAction::OpenAi => vec![Entry {
                    kind: Kind::Command,
                    title: "Open Helios AI".into(),
                    detail: "Open the Helios AI drawer (Alt+A)".into(),
                    keywords: String::new(),
                    target: Row { target: Target::AiOpen, glyph: Glyph::Static(glyph::BOLT) },
                }],
                PaletteAiAction::AskAi(prompt) => vec![Entry {
                    kind: Kind::Command,
                    title: format!("Ask Helios AI: {prompt}"),
                    detail: "Enter opens Helios AI and sends this prompt".into(),
                    keywords: String::new(),
                    target: Row { target: Target::AiAsk(prompt), glyph: Glyph::Static(glyph::BOLT) },
                }],
                PaletteAiAction::LaunchCodingCli { cli, filter } => {
                    let display = cli_display_name(cli);
                    let projects: Vec<Entry<Row>> = store
                        .projects
                        .iter()
                        .filter(|project| is_local_drive_path(&project.path))
                        .map(|project| Entry {
                            kind: Kind::Project,
                            title: project.name.clone(),
                            detail: match &project.branch {
                                Some(branch) => format!("Launch {display} in {} · {branch}", project.short_path),
                                None => format!("Launch {display} in {}", project.short_path),
                            },
                            keywords: format!("{} {cli} project", project.short_path),
                            target: Row {
                                target: Target::CodingCli {
                                    cli,
                                    folder: project.path.clone(),
                                    project_name: project.name.clone(),
                                },
                                glyph: Glyph::Static(glyph::TERMINAL),
                            },
                        })
                        .collect();
                    if projects.is_empty() && filter.is_empty() {
                        let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
                        if let Some(folder) = home.filter(|p| is_local_drive_path(p)) {
                            return vec![Entry {
                                kind: Kind::Project,
                                title: format!("Launch {display}"),
                                detail: format!("No pinned projects · opens in {}", folder.display()),
                                keywords: String::new(),
                                target: Row {
                                    target: Target::CodingCli { cli, folder, project_name: "Home".into() },
                                    glyph: Glyph::Static(glyph::TERMINAL),
                                },
                            }];
                        }
                    }
                    palette::rank(projects, &filter, LIMIT)
                }
            };
        }
        if let Some(q) = overview::agent_query(&self.query) {
            return palette::rank(self.plugin_commands.items().iter().map(plugin_entry).collect(), q, LIMIT);
        }
        let found = self.found.items();
        if self.path_query().is_some() {
            return found.iter().take(LIMIT).map(|f| found_entry(f, "")).collect();
        }
        if store.overview && !self.overview.list {
            let windows = palette::rank(window_entries(store), &self.query, usize::MAX);
            if self.query.is_empty() || (!windows.is_empty() && calculation_entry(&self.query).is_none()) {
                return windows;
            }
        }
        let mut entries = candidates(store, &self.query);
        entries.extend(self.plugin_commands.items().iter().map(plugin_entry));
        // Indexed files come after everything else (a file named like the query must not push an app or a
        // command out of sight), with room kept for a few of them.
        let files: Vec<_> = found.iter().map(|f| found_entry(f, &self.query)).collect();
        let files = palette::rank(files, &self.query, LIMIT);
        let mut ranked = palette::rank(entries, &self.query, LIMIT - files.len().min(FILES_KEPT));
        let room = LIMIT - ranked.len();
        ranked.extend(files.into_iter().take(room));
        if let Some(sum) = calculation_entry(&self.query) {
            ranked.insert(0, sum);
        }
        ranked
    }

    fn path_query(&self) -> Option<String> {
        let home = std::env::var("USERPROFILE").map(PathBuf::from).unwrap_or_default();
        crate::file_search::expand(&self.query, &home, |name| std::env::var(name).ok())
    }

    /// Lists a typed path's folder, or asks Windows Search (after a short pause in typing), in the background.
    fn look_up(&mut self, generation: u64, cx: &mut Context<Self>) {
        if parse_ai_prefix(&self.query).is_some() || overview::agent_query(&self.query).is_some() {
            return;
        }
        let query = self.query.clone();
        let path = self.path_query();
        if path.is_none() && !crate::file_search::searchable(&query) {
            return;
        }
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let found = match path {
                Some(path) => executor.spawn(async move { crate::file_search::list(&path) }).await,
                None => {
                    executor.timer(std::time::Duration::from_millis(200)).await;
                    if this.update(cx, |this, _| !this.found.is_current(generation)).unwrap_or(true) {
                        return;
                    }
                    executor
                        .spawn(async move {
                            let home = std::env::var("USERPROFILE").map(PathBuf::from).unwrap_or_default();
                            crate::file_search::indexed(&home, &query, 8)
                        })
                        .await
                }
            };
            let _ = this.update(cx, |this, cx| {
                if this.store.read(cx).palette_open && this.found.complete(generation, found) {
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// Reads the plugins' commands in the background; Quick Access re-ranks when they arrive.
    fn read_plugin_commands(&mut self, generation: u64, cx: &mut Context<Self>) {
        let read = cx.background_spawn(async { crate::plugins::commands() });
        cx.spawn(async move |this, cx| {
            let commands = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.store.read(cx).palette_open && this.plugin_commands.complete(generation, commands) {
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let previous = self.results.get(self.selected).map(|e| e.target.target.clone());
        self.results = self.compute(self.store.read(cx));
        self.selected = reselect(previous.as_ref(), self.results.iter().map(|e| &e.target.target));
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.overview.held = None;
        self.overview.list = false;
        self.query = query;
        self.selected = 0;
        self.scroll.set_offset(point(px(0.), px(0.)));
        let generation = self.found.reset();
        self.results = self.compute(self.store.read(cx));
        self.look_up(generation, cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.set_palette(false, cx));
    }

    fn run(&mut self, index: usize, modifiers: gpui::Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.results.get(index).map(|e| e.target.target.clone()) else { return };
        let store = self.store.clone();
        match row {
            Target::App(app) => store.update(cx, |store, cx| {
                store.set_palette(false, cx);
                store.launch(&app, modifiers.control && modifiers.shift, cx);
            }),
            Target::Window(task) => store.update(cx, |store, cx| {
                store.set_palette(false, cx);
                if !store.focus_window(&task) {
                    let message = format!("Could not switch to {} — the window may have closed.", task.title);
                    eprintln!("helios-gpui-shell: {message}");
                    store.notice = Some(message);
                    store.refresh_windows_now(cx);
                    cx.emit(StoreEvent::Hub);
                }
            }),
            Target::Project(folder) => store.update(cx, |store, cx| {
                store.set_palette(false, cx);
                let result = if !is_local_drive_path(&folder) {
                    Err(std::io::Error::other("project folders must be on a local Windows drive"))
                } else {
                    let coding = store.coding_app.clone();
                    if modifiers.shift {
                        super::cards::open_terminal(&folder)
                    } else if let (Some(app), false) = (coding, modifiers.control) {
                        super::cards::open_project_coding_app(&app, &folder)
                    } else {
                        win32::shell_open(&folder, None, None, None)
                    }
                };
                report_open(store, result, &folder.display().to_string(), cx);
            }),
            Target::File(link) => store.update(cx, |store, cx| {
                store.set_palette(false, cx);
                // The link is `<file name>.lnk`, so its stem is the name of the file it points at.
                let name = link.file_stem().map(|stem| stem.to_string_lossy().into_owned());
                open_or_report(store, &link, name.as_deref().unwrap_or("the file"), cx);
            }),
            Target::Setting(uri) => store.update(cx, |store, cx| {
                store.set_palette(false, cx);
                open_or_report(store, uri, "Windows Settings", cx);
            }),
            Target::Command(Command::ConfigureCodeWorkspace) => self.open_code_setup(cx),
            Target::Command(command) => self.run_command(command, window, cx),
            Target::Calculation(text) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                store.update(cx, |store, cx| {
                    store.set_palette(false, cx);
                    store.notice = Some(format!("Copied {text}"));
                    cx.emit(StoreEvent::Hub);
                    // Back to the app Quick Access was summoned from, so the paste lands there.
                    store.return_to_summoner();
                });
            }
            Target::Found(path, _) => store.update(cx, |store, cx| {
                store.set_palette(false, cx);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                open_or_report(store, &path, name.as_deref().unwrap_or("the file"), cx);
            }),
            Target::Plugin(plugin, command, title) => store.update(cx, |store, cx| {
                store.set_palette(false, cx);
                let run = cx.background_spawn(async move { crate::plugins::invoke(&plugin, &command) });
                cx.spawn(async move |this, cx| {
                    let result = run.await;
                    let _ = this.update(cx, |store, cx| {
                        store.notice = Some(match result {
                            Ok(message) if !message.is_empty() => message,
                            Ok(_) => format!("{title}: done"),
                            Err(error) => format!("Could not run {title}: {error}"),
                        });
                        cx.emit(StoreEvent::Hub);
                    });
                })
                .detach();
            }),
            Target::AiOpen => {
                store.update(cx, |store, cx| {
                    store.set_palette(false, cx);
                    store.clear_summoner();
                });
                crate::ai::entity(cx).update(cx, |ai, cx| ai.set_open(true, cx));
            }
            Target::AiAsk(prompt) => {
                store.update(cx, |store, cx| {
                    store.set_palette(false, cx);
                    store.clear_summoner();
                });
                crate::ai::entity(cx).update(cx, |ai, cx| ai.open_and_ask(prompt, cx));
            }
            Target::CodingCli { cli, folder, project_name } => store.update(cx, |store, cx| {
                store.set_palette(false, cx);
                let result = if !is_local_drive_path(&folder) {
                    Err(std::io::Error::other("project folders must be on a local Windows drive"))
                } else {
                    let app = crate::state::CodingApp {
                        name: cli_display_name(cli).into(),
                        target: format!("terminal:{cli}"),
                        accepts_folder: true,
                    };
                    super::cards::open_project_coding_app(&app, &folder)
                };
                report_open(store, result, &format!("{} in {project_name}", cli_display_name(cli)), cx);
            }),
        }
    }

    fn run_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.set_palette(false, cx);
            match command {
                Command::ControlCenter => store.open_control_center_at(ControlCenterFocus::First, cx),
                Command::Sound => store.open_control_center_at(ControlCenterFocus::Volume, cx),
                Command::Mute => {
                    let summoner = store.summoned_from;
                    let generation = store.summon_generation;
                    let toggle = cx.background_spawn(async { crate::quick::toggle_muted() });
                    cx.spawn(async move |this, cx| {
                        let result = toggle.await;
                        let _ = this.update(cx, |store, cx| match result {
                            Ok(_) => {
                                if summoner.is_some()
                                    && store.summoned_from == summoner
                                    && store.summon_generation == generation
                                    && !store.palette_open
                                    && !store.control_center_open
                                    && store.drawer.is_none()
                                {
                                    store.return_to_summoner();
                                }
                            }
                            Err(error) => {
                                let message = format!("Could not toggle mute: {error}");
                                eprintln!("helios-gpui-shell: {message}");
                                store.notice = Some(message);
                                cx.emit(StoreEvent::Hub);
                            }
                        });
                    })
                    .detach();
                }
                Command::AllApps => store.set_drawer(true, cx),
                Command::Mode(mode) => {
                    store.clear_summoner();
                    store.set_mode(mode, cx);
                }
                Command::Home => store.reset_view(cx),
                Command::EditWidgets => store.set_editing_widgets(true, cx),
                Command::Theme(name) => store.set_theme_preset(name, cx),
                Command::Telemetry => store.toggle_telemetry(cx),
                Command::Windowed => store.toggle_windowed(window, cx),
                Command::ReplaceTaskbar => store.toggle_replace_taskbar(window.scale_factor(), cx),
                Command::ReturnToWindows => store.return_to_windows(cx),
                Command::TaskbarPeek => {
                    if store.peek_taskbar() {
                        store.clear_summoner();
                    }
                }
                Command::Tiling => store.toggle_tiling(cx),
                Command::CodeWorkspace => {
                    store.clear_summoner();
                    store.tiling_command(crate::tiler::Command::Workspace("code".into()), cx);
                }
                Command::ConfigureCodeWorkspace => {}
                Command::Mosaic => store.tiling_command(crate::tiler::Command::Mosaic, cx),
                Command::Retile => store.tiling_command(crate::tiler::Command::Retile, cx),
                Command::TilingGaps => store.cycle_tiling_gaps(cx),
                Command::TrayIcons => store.toggle_tray_icons(cx),
                Command::HeliosSettings => store.open_settings(None, cx),
                Command::HeliosAi => {
                    store.clear_summoner();
                    cx.defer(|cx| {
                        crate::ai::entity(cx).update(cx, |ai, cx| ai.set_open(true, cx));
                    });
                }
                Command::Notifications => {
                    store.clear_summoner();
                    store.open_notifications(cx);
                }
                Command::Networks | Command::PowerOptions => {
                    let (target, what) = match command {
                        Command::Networks => ("ms-availablenetworks:", "the network list"),
                        _ => ("", "the shut-down dialog"),
                    };
                    let opened = if target.is_empty() {
                        win32::shut_down_dialog()
                    } else {
                        win32::shell_open(target, None, None, None)
                    };
                    match opened {
                        Ok(()) => store.clear_summoner(),
                        Err(error) => {
                            store.notice = Some(format!("Could not open {what}: {error}"));
                            cx.emit(StoreEvent::Hub);
                        }
                    }
                }
                Command::WindowsSettings => match win32::shell_open("ms-settings:", None, None, None) {
                    Ok(()) => store.clear_summoner(),
                    Err(error) => {
                        let message = format!("Could not open Windows Settings: {error}");
                        eprintln!("helios-gpui-shell: {message}");
                        store.notice = Some(message);
                        cx.emit(StoreEvent::Hub);
                    }
                },
                Command::Lock => match win32::lock() {
                    Ok(()) => store.clear_summoner(),
                    Err(error) => {
                        let message = format!("Could not lock the PC: {error}");
                        eprintln!("helios-gpui-shell: {message}");
                        store.notice = Some(message);
                        cx.emit(StoreEvent::Hub);
                    }
                },
                Command::DisplayOff => {
                    if let Some(hwnd) = store.hwnd {
                        win32::display_off(hwnd);
                    }
                }
            }
        });
    }

    /// Opens Configure Code workspace in place of the results. The query and the highlighted command stay, so
    /// Escape comes back to the same row.
    fn open_code_setup(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let apps = Self::code_picks(store);
        let mut setup = super::code_setup::CodeSetup::new(store.code_apps(), store.code_defaults(), apps);
        setup.choices = setup.draft.clone().map(|value| store.code_choice(&value));
        self.code = Some(setup);
        cx.notify();
    }

    fn code_picks(store: &Store) -> Vec<super::code_setup::Pick> {
        let mut picks: Vec<_> = store
            .code_candidates()
            .into_iter()
            .map(|(app, value)| super::code_setup::Pick {
                value,
                glyph: Glyph::Shell { key: app.id.clone(), source: app.launch_uri() },
                name: app.name,
            })
            .collect();
        picks.sort_by_key(|p| p.name.to_lowercase());
        picks
    }

    /// The installed apps or the defaults changed while the page is open: keep the draft, describe it again.
    fn code_reload(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let (apps, defaults) = (Self::code_picks(store), store.code_defaults());
        let Some(setup) = self.code.as_mut() else { return };
        setup.set_apps(apps, defaults);
        setup.choices = setup.draft.clone().map(|value| store.code_choice(&value));
        cx.notify();
    }

    pub(super) fn code_activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(outcome) = self.code.as_mut().map(|setup| setup.activate()) else { return };
        self.code_outcome(outcome, window, cx);
    }

    fn code_outcome(&mut self, outcome: super::code_setup::Outcome, _window: &mut Window, cx: &mut Context<Self>) {
        use super::code_setup::Outcome;
        let Some(setup) = self.code.as_mut() else { return };
        match outcome {
            Outcome::Nothing => {}
            Outcome::Changed => {
                let store = self.store.read(cx);
                setup.choices = setup.draft.clone().map(|value| store.code_choice(&value));
            }
            Outcome::Save | Outcome::Open => {
                let draft = setup.draft.clone();
                let open = outcome == Outcome::Open;
                self.store.update(cx, |store, cx| {
                    if store.save_code_apps(draft, cx).is_err() {
                        return;
                    }
                    setup.saved = store.code_apps();
                    if open {
                        store.set_palette(false, cx);
                        store.clear_summoner();
                        store.tiling_command(crate::tiler::Command::Workspace("code".into()), cx);
                    } else {
                        store.notice = Some("Code workspace apps saved".into());
                        cx.emit(StoreEvent::Hub);
                    }
                });
            }
        }
        cx.notify();
    }

    /// Escape on Configure Code workspace: out of the app list, else back to Quick Access's results.
    fn code_back(&mut self, cx: &mut Context<Self>) {
        let Some(setup) = self.code.as_mut() else { return };
        if !setup.back() {
            self.code = None;
            self.refresh(cx);
        }
        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if index != self.selected {
            self.selected = index;
            self.scroll.scroll_to_item(index);
            cx.notify();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if let Some(setup) = self.code.as_mut() {
            if !(modifiers.control || modifiers.alt || modifiers.platform) {
                let outcome = setup.key(&keystroke.key, keystroke.key_char.as_deref(), modifiers.shift);
                self.code_outcome(outcome, window, cx);
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        match keystroke.key.as_str() {
            "tab" if self.store.read(cx).overview && self.path_query().is_none() => {
                self.overview.list = !self.overview.list;
                self.results = self.compute(self.store.read(cx));
                self.selected = 0;
                cx.notify();
            }
            "enter" => self.run(self.selected, modifiers, window, cx),
            key @ ("up" | "down" | "pageup" | "pagedown") => {
                let next = palette::step(self.selected, self.results.len(), key, VISIBLE_ROWS - 1);
                self.select(next, cx);
            }
            // In a typed path, Tab goes into the selected folder.
            "tab"
                if !modifiers.shift
                    && self.path_query().is_some()
                    && let Some(Target::Found(folder, true)) =
                        self.results.get(self.selected).map(|e| &e.target.target) =>
            {
                let query = format!("{}{}", folder.display(), std::path::MAIN_SEPARATOR);
                self.set_query(query, cx);
            }
            "tab" => {
                let key = if modifiers.shift { "up" } else { "down" };
                let next = palette::step(self.selected, self.results.len(), key, 1);
                self.select(next, cx);
            }
            "n" | "j" if modifiers.control && !modifiers.shift && !modifiers.alt => {
                let next = palette::step(self.selected, self.results.len(), "down", 1);
                self.select(next, cx);
            }
            "p" | "k" if modifiers.control && !modifiers.shift && !modifiers.alt => {
                let next = palette::step(self.selected, self.results.len(), "up", 1);
                self.select(next, cx);
            }
            "backspace" if modifiers.control => self.set_query(String::new(), cx),
            "backspace" => {
                let mut query = self.query.clone();
                query.pop();
                self.set_query(query, cx);
            }
            _ => {
                if modifiers.control || modifiers.alt || modifiers.platform {
                    return;
                }
                if let Some(typed) = keystroke.key_char.as_ref().filter(|c| c.chars().all(|c| !c.is_control()))
                    && self.query.chars().count() < MAX_QUERY
                {
                    let query = format!("{}{typed}", self.query);
                    self.set_query(query, cx);
                }
            }
        }
        cx.stop_propagation();
    }
}

impl Focusable for Palette {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub(super) fn row_icon(t: &Theme, store: &Entity<Store>, glyph: &Glyph, cx: &mut App) -> gpui::Div {
    let well = div()
        .flex_none()
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.metrics.control_radius + 2.))
        .bg(gpui::white().opacity(0.06));
    match glyph {
        Glyph::Static(path) => well.child(icon(path, 15., hsla(t.color.text_body))),
        Glyph::Shell { key, source } => match store.update(cx, |store, _| store.icon(key, source)) {
            Some(image) => well.child(img(ImageSource::Render(image)).size(px(22.))),
            None => well.child(icon(glyph::ALL_APPS, 14., hsla(t.color.text_secondary))),
        },
    }
}

pub(super) fn hint(t: &Theme, keys: &'static str, label: &'static str) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            mono(t)
                .px(px(5.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(gpui::white().opacity(0.07))
                .text_size(px(10.5))
                .text_color(hsla(t.color.text_body))
                .child(keys),
        )
        .child(div().text_size(px(11.)).text_color(hsla(t.color.text_secondary)).child(label))
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let open = self.store.read(cx).palette_open;
        let progress = self.motion.sample(open, window, cx);
        if !open {
            return self.motion.scrim(progress);
        }
        let translucent = t.color.glass_elevated.alpha() < 1.;
        self.motion.dim = if translucent { 0.35 } else { 0. };
        let focused = self.focus.is_focused(window);
        if self.store.read(cx).overview
            && self.code.is_none()
            && !self.overview.list
            && (self.query.is_empty() || matches!(self.results.first().map(|r| r.kind), Some(Kind::Window)))
        {
            self.motion.dim = if translucent { 0.78 } else { 0. };
            return self.grid(progress, window, cx).into_any_element();
        }
        self.overview.images.clear();
        let shortcut_hint = {
            let store = self.store.read(cx);
            if let Some(global) = &store.quick_access_hotkey {
                Some(format!("{global} from any app"))
            } else {
                store.quick_access_local_shortcut.as_ref().map(|local| format!("{local} in Helios"))
            }
        };
        let now = Instant::now();
        self.highlight.spring_to(self.selected as f32, crate::glide::SNAPPY_SPRING, win32::animations_enabled(), now);
        let (marker, moving) = self.highlight.sample(now);
        if moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let selected_kind = self.results.get(self.selected).map(|e| e.kind);
        let accent = hsla(t.color.accent);
        let count = self.results.len();
        let rows = self
            .results
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let selected = index == self.selected;
                div()
                    .id(ElementId::NamedInteger("palette-row".into(), index as u64))
                    .role(Role::ListBoxOption)
                    .aria_label(entry.title.clone())
                    .aria_description(format!("{}, {}", kind_label(entry), entry.detail))
                    .aria_selected(selected)
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(count)
                    // Typing stays on the field; the highlighted result is what a screen reader announces.
                    // gpui-fast marks this row as the active descendant of its focused ancestor (the field), not of itself.
                    .when(selected, |row| row.aria_active_descendant())
                    .h(px(ROW_HEIGHT))
                    .flex_none()
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .rounded(px(t.metrics.control_radius + 2.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .hover(|s| s.bg(gpui::white().opacity(0.05)))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        this.selected = index;
                        this.run(index, event.modifiers(), window, cx);
                    }))
                    .child(row_icon(&t, &self.store, &entry.target.glyph, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.type_scale.body))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(t.color.text_primary))
                                    .child(entry.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(hsla(t.color.text_secondary))
                                    .child(entry.detail.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if selected { hsla(t.color.text_body) } else { hsla(t.color.text_secondary) })
                            .child(kind_label(entry)),
                    )
            })
            .collect::<Vec<_>>();
        let empty = rows.is_empty();
        let query: SharedString = if self.query.is_empty() { PLACEHOLDER.into() } else { self.query.clone().into() };
        let enter_hint: &'static str = match selected_kind {
            Some(Kind::Window) => "Switch",
            Some(Kind::Project) => "Open",
            Some(Kind::Command) => "Run",
            Some(Kind::Calculation) => "Copy",
            _ => "Open",
        };
        let close_store = self.store.clone();
        let entity = cx.entity();
        let (top, results_height) = palette_layout(window.viewport_size().height.into());
        let setup = self.code.as_ref().map(|setup| super::code_setup::render(setup, &self.store, &t, cx));
        let configuring = setup.is_some();
        div()
            .id("palette-backdrop")
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(top))
            .bg(gpui::black().opacity(if translucent { 0.35 * progress } else { 1. }))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| close_store.update(cx, |s, cx| s.set_palette(false, cx)))
            .child(
                div()
                    .id("palette")
                    .role(if configuring { Role::Dialog } else { Role::ComboBox })
                    .aria_label(if configuring { super::code_setup::TITLE } else { "Quick Access" })
                    .when(!configuring, |panel| {
                        panel
                            .aria_value(self.query.clone())
                            .aria_placeholder(PLACEHOLDER)
                            // The results list is always in the tree ("No results" when empty); an empty one counts
                            // as collapsed.
                            .aria_expanded(!self.results.is_empty())
                    })
                    .key_context("QuickAccess")
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key))
                    .on_action(move |_: &crate::CloseOverlay, _, cx| {
                        cx.stop_propagation();
                        entity.update(cx, |this, cx| {
                            if this.code.is_some() {
                                this.code_back(cx);
                            } else if this.query.is_empty() {
                                this.close(cx);
                                this.store.update(cx, |store, _| store.return_to_summoner());
                            } else {
                                this.set_query(String::new(), cx);
                            }
                        });
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(px(WIDTH * (0.96 + 0.04 * progress)))
                    .mt(px(-6. * (1. - progress)))
                    .when(translucent, |s| s.opacity(progress))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    // Raised glass, with the same directed edge and shadow as other popovers.
                    .relative()
                    .rounded(px(t.metrics.popover_radius))
                    .bg(crate::theme::elevated_fill(&t))
                    .border_1()
                    .border_color(hsla(t.color.hairline))
                    .shadow(crate::theme::popover_shadow(&t))
                    .child(crate::theme::edge_reflex(&t, t.metrics.popover_radius))
                    .child(crate::theme::left_reflex(&t, t.metrics.popover_radius))
                    .map(|panel| match setup {
                        Some(children) => panel.children(children),
                        None => panel
                            .child(
                                div()
                                    .h(px(52.))
                                    .px(px(18.))
                                    .flex()
                                    .items_center()
                                    .gap(px(12.))
                                    .border_b_1()
                                    .border_color(hsla(t.color.divider))
                                    .child(icon(
                                        glyph::SEARCH,
                                        16.,
                                        if focused {
                                            hsla(t.color.accent_bright)
                                        } else {
                                            hsla(t.color.text_secondary)
                                        },
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(16.))
                                                    .text_color(if self.query.is_empty() {
                                                        hsla(t.color.text_secondary)
                                                    } else {
                                                        hsla(t.color.text_primary)
                                                    })
                                                    .child(query),
                                            )
                                            // The caret: the field takes typing whenever the palette is open.
                                            .when(focused && !self.query.is_empty(), |this| {
                                                this.child(
                                                    div()
                                                        .ml(px(1.))
                                                        .w(px(2.))
                                                        .h(px(18.))
                                                        .bg(hsla(t.color.accent_bright)),
                                                )
                                            }),
                                    )
                                    .child(hint(&t, "Esc", if self.query.is_empty() { "Close" } else { "Clear" })),
                            )
                            .child(
                                div()
                                    .id("palette-results")
                                    .relative()
                                    .role(Role::ListBox)
                                    .aria_label(if empty { "No results" } else { "Results" })
                                    .max_h(px(results_height))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .p(px(8.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .children(rows)
                                    .when(!empty, |s| {
                                        s.child(
                                            div()
                                                .absolute()
                                                .left(px(8.))
                                                .right(px(8.))
                                                .top(px(8. + marker * (ROW_HEIGHT + 2.)))
                                                .h(px(ROW_HEIGHT))
                                                .rounded(px(t.metrics.control_radius + 2.))
                                                .bg(accent.opacity(0.20))
                                                .border_1()
                                                .border_color(accent.opacity(0.75)),
                                        )
                                    })
                                    .when(empty, |this| {
                                        this.child(
                                            div()
                                                .h(px(ROW_HEIGHT))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(13.))
                                                .text_color(hsla(t.color.text_secondary))
                                                .child("Nothing matches. Backspace to edit, Escape to clear."),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .h(px(36.))
                                    .px(px(16.))
                                    .flex()
                                    .items_center()
                                    .gap(px(16.))
                                    .border_t_1()
                                    .border_color(hsla(t.color.divider))
                                    .child(hint(&t, "↑↓", "Move"))
                                    .child(hint(&t, "Enter", enter_hint))
                                    .when(selected_kind == Some(Kind::Project), |this| {
                                        this.child(hint(&t, "Ctrl+Enter", "File Explorer")).child(hint(
                                            &t,
                                            "Shift+Enter",
                                            "Terminal",
                                        ))
                                    })
                                    .when(selected_kind == Some(Kind::App), |this| {
                                        this.child(hint(&t, "Ctrl+Shift+Enter", "As administrator"))
                                    })
                                    .child(div().flex_1())
                                    .children(shortcut_hint.map(|hint_text| {
                                        div()
                                            .text_size(px(11.))
                                            .text_color(hsla(t.color.text_secondary))
                                            .child(hint_text)
                                    })),
                            ),
                    }), // Drops in with a short fade and lift, once per opening.
            )
            .into_any_element()
    }
}

/// Opens `target` with the shell and hands the foreground to it, or explains what failed.
fn open_or_report(store: &mut Store, target: impl AsRef<std::ffi::OsStr>, what: &str, cx: &mut Context<Store>) {
    report_open(store, win32::shell_open(target, None, None, None), what, cx);
}

/// After opening something: hands the foreground to it, or puts what failed in the notice.
fn report_open(store: &mut Store, result: std::io::Result<()>, what: &str, cx: &mut Context<Store>) {
    match result {
        Ok(()) => store.clear_summoner(),
        Err(error) => {
            let message = format!("Could not open {what}: {error}");
            eprintln!("helios-gpui-shell: {message}");
            store.notice = Some(message);
            cx.emit(StoreEvent::Hub);
        }
    }
}

fn same_target(left: &Target, right: &Target) -> bool {
    match (left, right) {
        (Target::Window(a), Target::Window(b)) => (a.hwnd, a.pid) == (b.hwnd, b.pid),
        _ => left == right,
    }
}

/// Where the highlight goes after a re-rank: onto `previous` wherever it moved, else the top result.
fn reselect<'a>(previous: Option<&Target>, mut ranked: impl Iterator<Item = &'a Target>) -> usize {
    previous.and_then(|previous| ranked.position(|target| same_target(target, previous))).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{PaletteAiAction, Target, is_local_drive_path, parse_ai_prefix, reselect, same_target};
    use crate::win32::TaskWindow;
    use std::path::Path;
    use std::path::PathBuf;

    #[test]
    fn parses_ai_and_coding_cli_prefixes() {
        assert_eq!(parse_ai_prefix("?"), Some(PaletteAiAction::OpenAi));
        assert_eq!(parse_ai_prefix("  ?   "), Some(PaletteAiAction::OpenAi));
        assert_eq!(parse_ai_prefix("? switch to work"), Some(PaletteAiAction::AskAi("switch to work".into())));
        assert_eq!(parse_ai_prefix("/ai"), Some(PaletteAiAction::OpenAi));
        assert_eq!(parse_ai_prefix("/AI   Explain Git "), Some(PaletteAiAction::AskAi("Explain Git".into())));
        assert_eq!(
            parse_ai_prefix("/claude"),
            Some(PaletteAiAction::LaunchCodingCli { cli: "claude", filter: "".into() })
        );
        assert_eq!(
            parse_ai_prefix("/claude helios"),
            Some(PaletteAiAction::LaunchCodingCli { cli: "claude", filter: "helios".into() })
        );
        assert_eq!(
            parse_ai_prefix("/Codex  my-repo "),
            Some(PaletteAiAction::LaunchCodingCli { cli: "codex", filter: "my-repo".into() })
        );
        assert_eq!(
            parse_ai_prefix("/gemini app"),
            Some(PaletteAiAction::LaunchCodingCli { cli: "gemini", filter: "app".into() })
        );

        // Word-boundary safety: similar prefixes must not be hijacked.
        assert_eq!(parse_ai_prefix("/aider"), None);
        assert_eq!(parse_ai_prefix("/claudette"), None);
        assert_eq!(parse_ai_prefix("/codex2"), None);
        assert_eq!(parse_ai_prefix("/geminis"), None);
        assert_eq!(parse_ai_prefix("/agent run"), None);
        assert_eq!(parse_ai_prefix("visual studio"), None);
        assert_eq!(parse_ai_prefix(""), None);
    }

    #[test]
    fn project_filter_accepts_only_local_drive_paths() {
        assert!(is_local_drive_path(Path::new(r"C:\dev\helios")));
        assert!(is_local_drive_path(Path::new("D:/work/app")));
        assert!(!is_local_drive_path(Path::new(r"\\server\share\helios")));
        assert!(!is_local_drive_path(Path::new(r"\\?\UNC\server\share")));
        assert!(!is_local_drive_path(Path::new("relative/path")));
    }

    #[test]
    fn window_selection_matches_by_hwnd_and_pid_across_title_changes() {
        let before = Target::Window(TaskWindow {
            hwnd: 42,
            pid: 900,
            title: "Inbox (1)".into(),
            exe: r"C:\app.exe".into(),
            app_id: None,
            focused: false,
            minimized: false,
        });
        let renamed = Target::Window(TaskWindow {
            hwnd: 42,
            pid: 900,
            title: "Inbox (2)".into(),
            exe: r"C:\app.exe".into(),
            app_id: None,
            focused: false,
            minimized: false,
        });
        let other = Target::Window(TaskWindow {
            hwnd: 42,
            pid: 901,
            title: "Inbox (2)".into(),
            exe: r"C:\app.exe".into(),
            app_id: None,
            focused: false,
            minimized: false,
        });
        assert!(same_target(&before, &renamed));
        assert!(!same_target(&before, &other));
    }

    #[test]
    fn the_highlight_follows_a_recent_file_when_the_list_reorders() {
        let file = |name: &str| Target::File(PathBuf::from(format!(r"C:\Users\me\Recent\{name}.lnk")));
        let (report, notes) = (file("report"), file("notes"));
        // Recent files changed under an open palette: the highlighted file moved from first to second.
        assert_eq!(reselect(Some(&report), [&notes, &report].into_iter()), 1);
        // Gone from the list: back to the top. Nothing highlighted before: the top.
        assert_eq!(reselect(Some(&report), [&notes].into_iter()), 0);
        assert_eq!(reselect(None, [&notes, &report].into_iter()), 0);
    }
}
