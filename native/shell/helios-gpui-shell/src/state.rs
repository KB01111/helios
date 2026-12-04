//! What the shell remembers between runs, in `shell-state.json` next to `theme.json`.

use std::path::{Path, PathBuf};

use helios_ipc::shell::ShellMode;
use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "shell-state.json";
const MAX_FILE_BYTES: u64 = 256 * 1024;
pub const MAX_PINNED_FOLDERS: usize = 12;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ShellState {
    pub mode: ShellMode,
    /// Desktop (frameless, the whole monitor) or a preview window.
    pub windowed: bool,
    pub telemetry_visible: bool,
    /// App ids (`shell:AppsFolder` parsing names) on the desktop, in order. Empty until the first scan picks some.
    pub pinned_apps: Vec<String>,
    pub pinned_folders: Vec<String>,
    /// App ids pinned to the dock, before the apps that only have windows open.
    pub dock_apps: Vec<String>,
    /// `HH:MM`, the end of the Good night timeline.
    pub wake: String,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            mode: ShellMode::Work,
            windowed: false,
            telemetry_visible: false,
            pinned_apps: Vec::new(),
            pinned_folders: Vec::new(),
            dock_apps: Vec::new(),
            wake: "07:00".into(),
        }
    }
}

impl ShellState {
    pub fn load(path: &Path) -> Self {
        let read = || -> Option<Self> {
            if std::fs::metadata(path).ok()?.len() > MAX_FILE_BYTES {
                return None;
            }
            serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
        };
        read().unwrap_or_default()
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
        let folder = folder.trim_end_matches(['\\', '/']).to_string();
        if folder.is_empty()
            || self.pinned_folders.iter().any(|f| f.eq_ignore_ascii_case(&folder))
            || self.pinned_folders.len() >= MAX_PINNED_FOLDERS
        {
            return false;
        }
        self.pinned_folders.insert(0, folder);
        true
    }

    pub fn unpin_folder(&mut self, folder: &str) -> bool {
        let folder = folder.trim_end_matches(['\\', '/']);
        let before = self.pinned_folders.len();
        self.pinned_folders.retain(|f| !f.eq_ignore_ascii_case(folder));
        before != self.pinned_folders.len()
    }

    pub fn toggle_app(&mut self, id: &str) -> bool {
        if let Some(index) = self.pinned_apps.iter().position(|a| a == id) {
            self.pinned_apps.remove(index);
            false
        } else {
            self.pinned_apps.push(id.to_string());
            true
        }
    }
}

/// A pinned folder as the Projects card shows it.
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

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("helios-shell-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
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
    fn saves_and_loads_and_survives_garbage() {
        let dir = scratch("state");
        let path = dir.join(FILE_NAME);
        assert_eq!(ShellState::load(&path), ShellState::default());
        let mut state = ShellState { telemetry_visible: true, ..Default::default() };
        state.toggle_app("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App");
        state.save(&path).unwrap();
        assert_eq!(ShellState::load(&path), state);
        std::fs::write(&path, "{ broken").unwrap();
        assert_eq!(ShellState::load(&path), ShellState::default());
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
    fn shortens_paths_under_the_profile() {
        let project = Project::read(r"C:\Users\someone\src\helios", Some(Path::new(r"C:\Users\someone")));
        assert_eq!(project.name, "helios");
        assert_eq!(project.short_path, r"~\src\helios");
        let other = Project::read(r"D:\work", Some(Path::new(r"C:\Users\someone")));
        assert_eq!(other.short_path, r"D:\work");
    }
}
