//! What the shell remembers between runs, in `shell-state.json` next to `theme.json`.

use std::path::{Path, PathBuf};

use helios_ipc::shell::ShellMode;
use serde::{Deserialize, Serialize};

use crate::wallpaper::WallpaperSource;
use crate::widget_grid::WidgetLayout;

pub const FILE_NAME: &str = "shell-state.json";
pub const PROJECTS_FILE_NAME: &str = "shell-projects.json";
const MAX_FILE_BYTES: u64 = 256 * 1024;
pub const MAX_PINNED_FOLDERS: usize = 12;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedProjects {
    pub projects: Vec<SharedProject>,
    pub coding_app: Option<CodingApp>,
    /// The hub's workspaces that are not projects: the desktops in the dock.
    #[serde(default)]
    pub workspaces: Vec<SharedWorkspace>,
}

/// A workspace from the hub: a named set of apps, folders and sites, shown as a desktop in the dock.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SharedWorkspace {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub items: Vec<SharedItem>,
    /// The plugins whose commands the workspace includes; their `workspace` widgets show on its desktop.
    #[serde(default)]
    pub plugins: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SharedItem {
    /// `app`, `folder` or `website`.
    pub kind: String,
    pub title: String,
    /// What it matches among the installed apps: an AppUserModelID or a program's path.
    pub target: String,
    /// What opening it runs: a path, an address, or a `shell:AppsFolder` or `steam:` link.
    pub launch: String,
}

#[derive(Deserialize)]
pub struct SharedProject {
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CodingApp {
    pub name: String,
    pub target: String,
    pub accepts_folder: bool,
}

impl SharedProjects {
    pub fn load(path: &Path) -> Option<Self> {
        use std::io::Read;
        const LIMIT: u64 = 4 * 1024 * 1024;
        let mut bytes = Vec::new();
        std::fs::File::open(path).ok()?.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > LIMIT {
            return None;
        }
        let slice = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        serde_json::from_slice(slice).ok()
    }
}

#[cfg(test)]
#[test]
fn reads_launcher_project_and_packaged_app_snapshot() {
    let snapshot: SharedProjects = serde_json::from_str(
        r#"{"projects":[{"path":"C:\\source\\Project","name":"My project"}],"codingApp":{
            "name":"Store editor","target":"shell:AppsFolder\\Editor_company!App","acceptsFolder":false}}"#,
    )
    .unwrap();
    assert_eq!(snapshot.projects[0].name, "My project");
    assert_eq!(snapshot.projects[0].path, r"C:\source\Project");
    let editor = snapshot.coding_app.unwrap();
    assert_eq!(editor.target, r"shell:AppsFolder\Editor_company!App");
    assert!(!editor.accepts_folder);
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ShellState {
    pub mode: ShellMode,
    /// Desktop (frameless, the whole monitor) or a preview window.
    pub windowed: bool,
    pub telemetry_visible: bool,
    /// App ids (`shell:AppsFolder` parsing names) on the desktop, in order. None until the first scan picks some.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned_apps: Option<Vec<String>>,
    pub pinned_folders: Vec<String>,
    /// App ids pinned to the dock, before the apps that only have windows open.
    pub dock_apps: Vec<String>,
    pub dock: DockPreferences,
    /// `HH:MM`, the end of the Good night timeline.
    pub wake: String,
    /// The desktop widgets: which show, where, and at what footprint.
    #[serde(default)]
    pub widgets: WidgetLayout,
    pub stage: crate::stage::Stage,
    /// New profiles hide desktop shortcuts. Older profiles without these fields keep them visible.
    #[serde(default)]
    pub hide_work_shortcuts: bool,
    #[serde(default)]
    pub hide_places: bool,
    /// The saved desktop background. Crash recovery always uses the static sky.
    pub wallpaper: WallpaperSource,
    /// The system-wide Quick Access shortcut in GPUI's form (`alt-space`, `ctrl-shift-k`); empty disables the
    /// global shortcut and keeps the in-window fallback (`ctrl-shift-p`). Read at start.
    pub quick_access_shortcut: String,
    /// Listen directly to Precision Touchpad reports when Windows swipe up is disabled.
    #[serde(default)]
    pub overview_swipe: bool,
    /// What a lone tap of the Windows key does (see `winkey.rs`). Read at start.
    #[serde(skip_serializing_if = "crate::winkey::WinKeyMode::is_desktop")]
    pub win_key: crate::winkey::WinKeyMode,
    /// When the Helios tray shows the apps' notification-area icons in the bar (see `tray.rs`). Read at start.
    pub tray_icons: crate::tray::TrayMode,
    /// Hide Explorer's taskbar and reserve only the Helios bar for maximized apps while the shell is the
    /// full-screen desktop (see `takeover.rs`).
    pub replace_taskbar: bool,
    /// PixelPerch's transient volume, brightness and notification indicator (`pixelperch.rs`). On by default.
    pub island: bool,
    /// Legacy profile field. The indicator no longer starts a dock.
    pub native_dock: bool,
    /// Take Alt+Tab while the full-screen GPUI Work desktop is active.
    pub desktop_alt_tab: bool,
    pub classic_bar: bool,
    /// Failed takeover starts in a row; at `takeover::MAX_FAILED_STARTS` the takeover turns itself off.
    pub takeover_failures: u8,
    /// Helios Desktop tiles app windows itself (`tiler.rs`), with or without the hub. Off by default.
    pub tiling: bool,
    /// Space between tiles: `none`, `small`, `medium` or `large`.
    pub tiling_gaps: String,
    /// The Code workspace's apps, each a path or AppUserModelID. Empty: the hub's coding app (else the first editor
    /// installed), the browser Windows opens links with, and the first AI app installed.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code_editor: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code_browser: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code_ai: String,
    /// The workspace whose items the desktop shows (a hub workspace id); none: the apps pinned to the desktop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DockShape {
    Floating,
    Anchored,
}

/// Unset values follow the last PixelPerch look, with Helios defaults if there has been no island.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DockPreferences {
    pub shape: Option<DockShape>,
    pub zoom: Option<bool>,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            mode: ShellMode::Work,
            windowed: false,
            telemetry_visible: false,
            pinned_apps: None,
            pinned_folders: Vec::new(),
            dock_apps: Vec::new(),
            dock: DockPreferences::default(),
            wake: "07:00".into(),
            widgets: WidgetLayout::calm(),
            stage: Default::default(),
            hide_work_shortcuts: true,
            hide_places: true,
            wallpaper: WallpaperSource::Aurora,
            quick_access_shortcut: crate::hotkey::DEFAULT.into(),
            overview_swipe: false,
            win_key: crate::winkey::WinKeyMode::default(),
            tray_icons: crate::tray::TrayMode::default(),
            replace_taskbar: false,
            island: true,
            native_dock: false,
            desktop_alt_tab: true,
            classic_bar: false,
            takeover_failures: 0,
            tiling: false,
            tiling_gaps: "small".into(),
            code_editor: String::new(),
            code_browser: String::new(),
            code_ai: String::new(),
            workspace: None,
        }
    }
}

/// Only the layout participates in a Stage edit. Other preferences remain live.
#[derive(Clone)]
pub struct SavedLayout {
    stage: crate::stage::Stage,
    widgets: WidgetLayout,
}

impl SavedLayout {
    pub fn capture(state: &ShellState) -> Self {
        Self { stage: state.stage.clone(), widgets: state.widgets.clone() }
    }

    pub fn restore(self, state: &mut ShellState) {
        state.stage = self.stage;
        state.widgets = self.widgets;
    }
}

impl ShellState {
    /// Recovery markers have already disabled takeover in Store::new.
    pub fn sign_in_windowed(&self) -> bool {
        self.windowed || !self.replace_taskbar || self.takeover_failures >= crate::takeover::MAX_FAILED_STARTS
    }

    pub fn save_committed(&self, path: &Path, baseline: Option<&SavedLayout>) -> std::io::Result<()> {
        let Some(layout) = baseline else { return self.save(path) };
        let mut committed = self.clone();
        layout.clone().restore(&mut committed);
        committed.save(path)
    }

    pub fn move_dock_pin(&mut self, dragged: &str, target: &str) -> bool {
        let Some(from) = self.dock_apps.iter().position(|pin| pin == dragged) else { return false };
        let Some(to) = self.dock_apps.iter().position(|pin| pin == target) else { return false };
        if from == to {
            return false;
        }
        // The pin lands on the target's old index, whichever side it came from: `to` is deliberately the position
        // before the removal, so a pin dropped on a pin takes that pin's slot and the others shift around it.
        let pin = self.dock_apps.remove(from);
        self.dock_apps.insert(to, pin);
        true
    }

    /// The workspace the desktop shows, while the hub still has it.
    pub fn active_workspace<'a>(&self, workspaces: &'a [SharedWorkspace]) -> Option<&'a SharedWorkspace> {
        let id = self.workspace.as_deref()?;
        workspaces.iter().find(|workspace| workspace.id == id)
    }

    pub fn show_grid(&self) -> bool {
        self.mode == ShellMode::Work && !self.hide_work_shortcuts
    }

    #[cfg(test)]
    pub fn load(path: &Path) -> Self {
        Self::load_checked(path).0
    }

    /// Loads the state. A file that exists but cannot be used (too large, not JSON, wrong shape) is moved aside as
    /// `shell-state.json.corrupt-<seconds>` before the defaults take over, so the next save does not destroy the
    /// layout someone might still recover by hand; the second value says where it went.
    pub fn load_checked(path: &Path) -> (Self, Option<PathBuf>) {
        let Ok(metadata) = std::fs::metadata(path) else {
            return (Self::default(), None);
        };
        let parsed = (metadata.len() <= MAX_FILE_BYTES)
            .then(|| std::fs::read_to_string(path).ok())
            .flatten()
            .and_then(|text| serde_json::from_str::<Self>(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok());
        let (mut state, quarantined) = match parsed {
            Some(state) => (state, None),
            None => {
                let seconds =
                    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let aside = path.with_extension(format!("json.corrupt-{seconds}"));
                let moved = std::fs::rename(path, &aside).is_ok();
                (Self::default(), moved.then_some(aside))
            }
        };
        // Preserve the first pin and its order, including distinct shortcuts to the same executable.
        let mut seen = std::collections::HashSet::new();
        state.dock_apps.retain(|id| seen.insert(id.clone()));
        state.stage.sanitize();
        state.widgets = std::mem::take(&mut state.widgets).sanitized();
        (state, quarantined)
    }

    /// The safe start after a crash: the Windows wallpaper and custom widgets are the likeliest culprits, so this run
    /// uses the Blue Space sky and the default widgets. Nothing is lost:
    /// - settings that differ from those defaults are copied to `shell-state.before-restart.json` first;
    /// - settings that already are the defaults (a second crash after a safe start saved them) leave the earlier copy
    ///   alone, so it still holds the layout from before the first crash;
    /// - when the copy cannot be written, the settings are not reset: a later save would otherwise replace the only
    ///   copy of them. The crash restart's minimum uptime keeps a crash that this leaves in place from looping.
    pub fn safe_start(&mut self, path: &Path) -> SafeStart {
        let aside = path.with_extension("before-restart.json");
        if self.wallpaper == WallpaperSource::default()
            && self.stage == crate::stage::Stage::default()
            && (self.widgets == WidgetLayout::default() || self.widgets == WidgetLayout::calm())
        {
            return if aside.exists() { SafeStart::Kept(aside) } else { SafeStart::Reset };
        }
        match std::fs::copy(path, &aside) {
            Ok(_) => {}
            // No file: these settings were never saved, so there is nothing to keep.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return SafeStart::NotKept(error),
        }
        self.wallpaper = WallpaperSource::default();
        self.stage = Default::default();
        if self.widgets != WidgetLayout::calm() {
            self.widgets = WidgetLayout::default();
        }
        if aside.exists() { SafeStart::Kept(aside) } else { SafeStart::Reset }
    }

    /// Writes through a temporary file, so a crash mid-write never leaves half a file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self).expect("state serializes"))?;
        std::fs::rename(temporary, path)
    }

    /// Adds a folder once, newest first. Returns false when it was already pinned or the list is full.
    pub fn pin_folder(&mut self, folder: &str) -> bool {
        let folder = normalize_folder(folder);
        if folder.is_empty()
            || self.pinned_folders.iter().any(|f| same_folder(f, folder))
            || self.pinned_folders.len() >= MAX_PINNED_FOLDERS
        {
            return false;
        }
        self.pinned_folders.insert(0, folder.to_string());
        true
    }

    pub fn unpin_folder(&mut self, folder: &str) -> bool {
        let folder = normalize_folder(folder);
        let before = self.pinned_folders.len();
        self.pinned_folders.retain(|f| !same_folder(f, folder));
        before != self.pinned_folders.len()
    }

    pub fn toggle_app(&mut self, id: &str) -> bool {
        let pins = self.pinned_apps.get_or_insert_with(Vec::new);
        if let Some(index) = pins.iter().position(|a| a == id) {
            pins.remove(index);
            false
        } else {
            pins.push(id.to_string());
            true
        }
    }
}

pub(crate) fn same_folder(a: &str, b: &str) -> bool {
    let (a, b) = (normalize_folder(a), normalize_folder(b));
    a.eq_ignore_ascii_case(b)
        || (a.len() == 3
            && b.len() == 3
            && a.ends_with(['\\', '/'])
            && b.ends_with(['\\', '/'])
            && a[..2].eq_ignore_ascii_case(&b[..2]))
}

/// Trim trailing separators without turning a drive root into a drive-relative path.
fn normalize_folder(folder: &str) -> &str {
    let trimmed = folder.trim_end_matches(['\\', '/']);
    if let [drive, b':'] = trimmed.as_bytes()
        && drive.is_ascii_alphabetic()
        && trimmed.len() < folder.len()
    {
        return &folder[..3];
    }
    trimmed
}

/// A pinned folder as the Projects card shows it.
/// What [`ShellState::safe_start`] did.
#[derive(Debug)]
pub enum SafeStart {
    /// Defaults are in use and the settings from before the crash are in this file.
    Kept(PathBuf),
    /// Defaults are in use; there were no saved settings to keep.
    Reset,
    /// The settings could not be copied aside, so they were left as they were.
    NotKept(std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub path: PathBuf,
    pub name: String,
    /// The path with the user's profile folder shortened to `~`.
    pub short_path: String,
    pub branch: Option<String>,
}

impl Project {
    pub fn read(path: &str, home: Option<&Path>) -> Self {
        let path = PathBuf::from(path);
        let name =
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
        let display = path.display().to_string();
        let short_path = home
            .and_then(|home| {
                let home = home.display().to_string();
                display
                    .get(..home.len())
                    .filter(|prefix| prefix.eq_ignore_ascii_case(&home))
                    .map(|_| format!("~{}", &display[home.len()..]))
            })
            .unwrap_or(display);
        let branch = git_branch(&path);
        Self { path, name, short_path, branch }
    }
}

/// The checked-out branch, read from `.git/HEAD` without running git. A detached HEAD shows its short hash;
/// worktrees (`.git` as a file) follow the `gitdir:` pointer.
pub fn git_branch(folder: &Path) -> Option<String> {
    let dot_git = folder.join(".git");
    let git_dir = if dot_git.is_file() {
        let pointer = std::fs::read_to_string(&dot_git).ok()?;
        let target = PathBuf::from(pointer.trim().strip_prefix("gitdir:")?.trim());
        if target.is_absolute() { target } else { folder.join(target) }
    } else {
        dot_git
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref: ") {
        Some(reference) => Some(reference.strip_prefix("refs/heads/").unwrap_or(reference).to_string()),
        None if head.len() >= 7 && head.bytes().all(|b| b.is_ascii_hexdigit()) => Some(head[..7].to_string()),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_key_default_is_omitted_for_older_readers() {
        use crate::winkey::WinKeyMode;
        let mut profile: ShellState = serde_json::from_str("{}").unwrap();
        assert_eq!(profile.win_key, WinKeyMode::Desktop);
        let saved = serde_json::to_value(&profile).unwrap();
        assert!(saved.get("winKey").is_none());
        for mode in [WinKeyMode::Windows, WinKeyMode::Always, WinKeyMode::WhenTaskbarHidden] {
            profile.win_key = mode;
            let saved = serde_json::to_value(&profile).unwrap();
            assert!(saved.get("winKey").is_some());
            assert_eq!(serde_json::from_value::<ShellState>(saved).unwrap().win_key, mode);
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("helios-shell-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_dragged_pin_takes_the_slot_of_the_pin_it_is_dropped_on() {
        let pins = |order: &[&str]| ShellState {
            dock_apps: order.iter().map(|pin| (*pin).to_string()).collect(),
            ..ShellState::default()
        };
        // Forward and backward drops both end with the dragged pin where the target was.
        let mut forward = pins(&["a", "b", "c", "d"]);
        assert!(forward.move_dock_pin("a", "c"));
        assert_eq!(forward.dock_apps, ["b", "c", "a", "d"]);
        let mut backward = pins(&["a", "b", "c", "d"]);
        assert!(backward.move_dock_pin("d", "b"));
        assert_eq!(backward.dock_apps, ["a", "d", "b", "c"]);
        let mut same = pins(&["a", "b"]);
        assert!(!same.move_dock_pin("a", "a"));
        assert!(!same.move_dock_pin("a", "missing"));
    }

    #[test]
    fn a_second_crash_keeps_the_settings_from_before_the_first() {
        let dir = scratch("safe-start");
        let path = dir.join(FILE_NAME);
        let mut custom = ShellState { wallpaper: WallpaperSource::Windows, ..ShellState::default() };
        custom.save(&path).unwrap();

        let mut first = ShellState::load_checked(&path).0;
        let aside = match first.safe_start(&path) {
            SafeStart::Kept(aside) => aside,
            other => panic!("expected a copy, got {other:?}"),
        };
        assert_eq!(first.wallpaper, WallpaperSource::default());
        // The safe run saves its defaults (F11 does), then crashes again.
        first.save(&path).unwrap();
        let mut second = ShellState::load_checked(&path).0;
        assert!(matches!(second.safe_start(&path), SafeStart::Kept(ref kept) if *kept == aside));
        assert_eq!(ShellState::load_checked(&aside).0.wallpaper, WallpaperSource::Windows, "the first copy survives");

        // Without a saved file there is nothing to keep.
        custom.wallpaper = WallpaperSource::Windows;
        assert!(matches!(custom.safe_start(&dir.join("missing.json")), SafeStart::Reset));
        assert_eq!(custom.wallpaper, WallpaperSource::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn settings_that_cannot_be_copied_aside_are_not_reset() {
        let dir = scratch("safe-start-locked");
        // A folder where the copy should go makes the copy fail.
        let path = dir.join(FILE_NAME);
        ShellState { wallpaper: WallpaperSource::Windows, ..ShellState::default() }.save(&path).unwrap();
        std::fs::create_dir(path.with_extension("before-restart.json")).unwrap();
        let mut state = ShellState::load_checked(&path).0;
        assert!(matches!(state.safe_start(&path), SafeStart::NotKept(_)));
        assert_eq!(state.wallpaper, WallpaperSource::Windows);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pins_folders_once_newest_first() {
        let mut state = ShellState::default();
        assert!(state.pin_folder(r"C:\src\a\"));
        assert!(state.pin_folder(r"C:\src\b"));
        assert!(!state.pin_folder(r"c:\SRC\A"));
        assert_eq!(state.pinned_folders, [r"C:\src\b", r"C:\src\a"]);
        assert!(state.unpin_folder(r"C:\src\A\"));
        assert_eq!(state.pinned_folders, [r"C:\src\b"]);
        for i in 0..MAX_PINNED_FOLDERS {
            state.pin_folder(&format!(r"C:\x\{i}"));
        }
        assert_eq!(state.pinned_folders.len(), MAX_PINNED_FOLDERS);
    }

    #[test]
    fn keeps_drive_roots_absolute() {
        let mut state = ShellState::default();
        assert!(state.pin_folder(r"C:\"));
        assert_eq!(state.pinned_folders, [r"C:\"]);
        assert!(!state.pin_folder("c:/"));
        assert!(state.unpin_folder("c:/"));
        assert!(state.pin_folder("D://"));
        assert_eq!(state.pinned_folders, ["D:/"]);
    }

    #[test]
    fn profiles_missing_shortcut_visibility_keep_shortcuts_visible() {
        let old: ShellState = serde_json::from_str(r#"{"hidePlaces":true}"#).unwrap();
        assert!(old.hide_places);
        assert!(!old.hide_work_shortcuts);

        let old: ShellState = serde_json::from_str(r#"{"hideWorkShortcuts":true}"#).unwrap();
        assert!(!old.hide_places);
        assert!(old.hide_work_shortcuts);

        let new = ShellState::default();
        assert!(new.hide_places && new.hide_work_shortcuts);
    }

    #[test]
    fn new_work_desktop_keeps_pins_without_forcing_a_grid() {
        use crate::widget_grid::{Footprint, WidgetKind};
        let dir = scratch("calm");
        let path = dir.join(FILE_NAME);
        let mut state = ShellState::load(&path);
        assert!(!state.show_grid());
        assert!(state.hide_places);
        state.hide_places = true;
        assert!(state.widgets.automatic());
        let slots = state.widgets.arrange(4, 3);
        assert_eq!(slots.len(), 2);
        for kind in [WidgetKind::Projects, WidgetKind::Telemetry] {
            assert!(slots.iter().any(|s| s.kind == kind && s.size == Footprint::Medium && s.column == 2));
        }
        state.toggle_app("editor");
        state.save(&path).unwrap();
        assert_eq!(ShellState::load(&path), state);
        for mode in [ShellMode::Play, ShellMode::Games] {
            state.mode = mode;
            assert!(!state.show_grid());
        }
        state.mode = ShellMode::Work;
        state.workspace = Some("code".into());
        assert!(!state.show_grid(), "workspace switches must not bring the grid back");
        state.workspace = None;
        state.hide_work_shortcuts = false;
        state.save(&path).unwrap();
        let restored = ShellState::load(&path);
        assert!(restored.show_grid());
        assert_eq!(restored.pinned_apps.unwrap(), ["editor"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn code_workspace_choices_survive_a_restart_and_leave_other_settings_alone() {
        let dir = scratch("code-apps");
        let path = dir.join(FILE_NAME);
        std::fs::write(
            &path,
            r#"{"mode":"work","tiling":true,"tilingGaps":"large","island":false,"pinnedFolders":["D:\\src"],
                "dockApps":["firefox"],"wake":"06:30","workspace":"code"}"#,
        )
        .unwrap();
        let mut state = ShellState::load(&path);
        let before = state.clone();
        assert_eq!([&state.code_editor, &state.code_browser, &state.code_ai], [""; 3], "defaults until chosen");
        state.code_editor = r"C:\Zed\zed.exe".into();
        state.code_ai = "Claude_pzs8sxrjxfjjc!Claude".into();
        state.save(&path).unwrap();
        let restored = ShellState::load(&path);
        assert_eq!(restored.code_editor, r"C:\Zed\zed.exe");
        assert_eq!(restored.code_browser, "", "an unchosen role stays the default");
        assert_eq!(restored.code_ai, "Claude_pzs8sxrjxfjjc!Claude");
        assert_eq!(
            ShellState { code_editor: String::new(), code_ai: String::new(), ..restored.clone() },
            before,
            "every other setting is as it was"
        );
        // Reset to defaults: the keys leave the file again, as in a profile that never chose.
        let reset = ShellState { code_editor: String::new(), code_ai: String::new(), ..restored };
        reset.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("codeEditor") && !text.contains("codeAi"), "{text}");
        assert!(!path.with_extension("json.tmp").exists(), "written through a temporary file");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn existing_profiles_keep_shortcuts_and_widget_layout_across_restart() {
        let dir = scratch("saved-layout");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, "{}").unwrap();
        let legacy = ShellState::load(&path);
        assert!(legacy.show_grid() && !legacy.hide_places);
        assert_eq!(legacy.widgets, WidgetLayout::default());
        for automatic in [false, true] {
            let mut json = serde_json::to_value(&legacy).unwrap();
            json.as_object_mut().unwrap().remove("hideWorkShortcuts");
            json["widgets"]["automatic"] = automatic.into();
            let clock = &mut json["widgets"]["widgets"][0];
            clock["pinned"] = true.into();
            clock["column"] = 2.into();
            clock["row"] = 4.into();
            clock["size"] = "medium".into();
            let original = serde_json::to_string(&json).unwrap();
            std::fs::write(&path, &original).unwrap();
            let loaded = ShellState::load(&path);
            assert!(loaded.show_grid() && !loaded.hide_places);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
            assert_eq!(serde_json::to_value(&loaded.widgets).unwrap(), json["widgets"]);
            loaded.save(&path).unwrap();
            assert_eq!(ShellState::load(&path), loaded);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stage_preview_does_not_leak_into_other_saves_or_undo_other_preferences() {
        let dir = scratch("stage-preview");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, r#"{"wake":"08:30"}"#).unwrap();
        let mut state = ShellState::load(&path);
        let baseline = SavedLayout::capture(&state);
        state.stage.shared.margin = 32;
        state.stage.apply("display", crate::stage::Change::Override, &state.widgets);
        state.wake = "09:00".into();
        state.save_committed(&path, Some(&baseline)).unwrap();
        let saved = ShellState::load(&path);
        assert_eq!(saved.stage, baseline.stage);
        assert_eq!(saved.wake, "09:00");
        state.save(&path).unwrap();
        assert_eq!(ShellState::load(&path).stage, state.stage);
        baseline.restore(&mut state);
        assert_eq!(state, saved);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sign_in_requires_explicit_desktop_takeover_and_a_remaining_retry_budget() {
        let mut state = ShellState::default();
        assert!(state.sign_in_windowed());
        state.replace_taskbar = true;
        assert!(!state.sign_in_windowed());
        state.windowed = true;
        assert!(state.sign_in_windowed());
        state.windowed = false;
        state.takeover_failures = crate::takeover::MAX_FAILED_STARTS;
        assert!(state.sign_in_windowed());
    }

    #[test]
    fn repeated_dock_pins_are_removed_before_the_first_unpin() {
        let dir = scratch("duplicate-pins");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, r#"{"dockApps":["Chrome","Code","Chrome","Example_abc!App","Code"]}"#).unwrap();
        assert_eq!(ShellState::load(&path).dock_apps, ["Chrome", "Code", "Example_abc!App"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saves_an_empty_pin_list_as_initialized() {
        let dir = scratch("empty-pins");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, "{}").unwrap();
        let mut state = ShellState::load(&path);
        assert_eq!(state.pinned_apps, None);
        assert!(state.toggle_app("app"));
        assert!(!state.toggle_app("app"));
        state.save(&path).unwrap();
        assert_eq!(ShellState::load(&path).pinned_apps, Some(Vec::new()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn loads_legacy_state_without_quick_access_shortcut() {
        let dir = scratch("legacy");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, r#"{"telemetryVisible":true,"wake":"08:30","windowed":true}"#).unwrap();
        let loaded = ShellState::load(&path);
        assert!(loaded.telemetry_visible);
        assert!(loaded.windowed);
        assert_eq!(loaded.wake, "08:30");
        assert_eq!(loaded.quick_access_shortcut, crate::hotkey::DEFAULT);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saves_and_loads_and_survives_garbage() {
        let dir = scratch("state");
        let path = dir.join(FILE_NAME);
        assert_eq!(ShellState::load(&path), ShellState::default());
        let mut state = ShellState { telemetry_visible: true, ..Default::default() };
        state.toggle_app("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App");
        state.save(&path).unwrap();
        assert_eq!(ShellState::load(&path), state);
        std::fs::write(&path, "{ broken").unwrap();
        let (loaded, aside) = ShellState::load_checked(&path);
        assert_eq!(loaded, ShellState::default());
        // The broken file is kept beside it, not overwritten by the next save.
        let aside = aside.expect("a damaged state file is moved aside");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ broken");
        assert!(!path.exists());
        assert_eq!(ShellState::load_checked(&path).1, None, "a missing file is not damage");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_branches_without_git() {
        let dir = scratch("git");
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/t3/desktop-shell\n").unwrap();
        assert_eq!(git_branch(&dir).as_deref(), Some("t3/desktop-shell"));
        std::fs::write(dir.join(".git/HEAD"), "cef04c8a1b2c3d4e5f\n").unwrap();
        assert_eq!(git_branch(&dir).as_deref(), Some("cef04c8"));

        let worktree = dir.join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(worktree.join(".git"), format!("gitdir: {}", dir.join(".git").display())).unwrap();
        assert_eq!(git_branch(&worktree).as_deref(), Some("cef04c8"));
        assert_eq!(git_branch(&dir.join("missing")), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn loads_state_and_projects_saved_with_utf8_bom() {
        let dir = scratch("bom");
        let state_path = dir.join(FILE_NAME);
        std::fs::write(&state_path, "\u{feff}{\"telemetryVisible\":true,\"island\":false}").unwrap();
        let (loaded, aside) = ShellState::load_checked(&state_path);
        assert_eq!(aside, None);
        assert!(loaded.telemetry_visible);
        assert!(!loaded.island);

        let projects_path = dir.join(PROJECTS_FILE_NAME);
        std::fs::write(
            &projects_path,
            "\u{feff}{\"projects\":[{\"path\":\"C:\\\\src\\\\app\",\"name\":\"app\"}],\"codingApp\":null}",
        )
        .unwrap();
        let snapshot = SharedProjects::load(&projects_path).expect("BOM-prefixed projects load");
        assert_eq!(snapshot.projects.len(), 1);
        assert_eq!(snapshot.projects[0].name, "app");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shortens_paths_under_the_profile() {
        let project = Project::read(r"C:\Users\someone\src\helios", Some(Path::new(r"C:\Users\someone")));
        assert_eq!(project.name, "helios");
        assert_eq!(project.short_path, r"~\src\helios");
        let other = Project::read(r"D:\work", Some(Path::new(r"C:\Users\someone")));
        assert_eq!(other.short_path, r"D:\work");
    }
}
