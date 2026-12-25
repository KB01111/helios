//! Opt-in external WinRust file-manager handoff. No installation or shell registration.
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, mpsc};

use futures::channel::oneshot;

pub(super) const CONFIG_NAME: &str = "winrust-file-manager.txt";
const MAX_PATH_BYTES: u64 = 128 * 1024;

// Preference operations are admitted on the UI thread, but all disk I/O belongs to one idle worker.
// A new Files panel must load after any save/forget previously admitted by a now-closed panel.
type PreferenceJob = Box<dyn FnOnce() + Send>;

struct PreferenceQueue {
    requests: mpsc::Sender<PreferenceJob>,
}

impl PreferenceQueue {
    fn new() -> io::Result<Self> {
        let (requests, jobs) = mpsc::channel::<PreferenceJob>();
        std::thread::Builder::new().name("winrust-preferences".into()).spawn(move || {
            for job in jobs {
                job();
            }
        })?;
        Ok(Self { requests })
    }

    fn submit<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> io::Result<oneshot::Receiver<io::Result<T>>> {
        let (reply, result) = oneshot::channel();
        self.requests
            .send(Box::new(move || {
                // An admitted user operation finishes even when its former panel goes away.
                let _ = reply.send(work());
            }))
            .map_err(|_| io::Error::other("WinRust preference worker stopped"))?;
        Ok(result)
    }
}

fn submit_preference<T: Send + 'static>(
    slot: &Mutex<Option<PreferenceQueue>>,
    create: impl FnOnce() -> io::Result<PreferenceQueue>,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<oneshot::Receiver<io::Result<T>>> {
    // Only worker startup and job enqueue take this lock; no file I/O or replies run under it.
    let mut slot = slot.lock().map_err(|_| io::Error::other("WinRust preference queue unavailable"))?;
    let queue = match &mut *slot {
        Some(queue) => queue,
        None => slot.insert(create()?),
    };
    let result = queue.submit(work);
    if result.is_err() {
        // This job was never admitted. Surface the failure without replaying it, and let the next request retry.
        *slot = None;
    }
    result
}

/// Enqueue synchronously before returning the future, preserving UI admission order across panels.
pub(super) fn preference_io<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> impl Future<Output = io::Result<T>> {
    static QUEUE: Mutex<Option<PreferenceQueue>> = Mutex::new(None);
    let result = submit_preference(&QUEUE, PreferenceQueue::new, work);
    async move { result?.await.map_err(|_| io::Error::other("WinRust preference worker stopped"))? }
}

pub(super) fn selection_label(loading: bool, configured: bool) -> Option<&'static str> {
    if loading {
        None
    } else if configured {
        Some("Change WinRust…")
    } else {
        Some("Choose WinRust…")
    }
}

/// The explicit picker result admits both validation and persistence in one ordered background job.
/// Dropping the reply on panel dismissal must not discard the already-admitted selection.
pub(super) fn select_executable(config: PathBuf, chosen: PathBuf) -> impl Future<Output = io::Result<PathBuf>> {
    preference_io(move || save(&config, validate(&chosen)?))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn local_absolute(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn valid_exe_name(path: &Path) -> bool {
    path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.eq_ignore_ascii_case("rust-explorer.exe"))
}

/// The selected path is an explicit user choice, not a publisher/signature verification.
/// Resolve it to a local, regular file, including its resolved target filename.
struct ValidatedExecutable(PathBuf);

fn validate(exe: &Path) -> io::Result<ValidatedExecutable> {
    if !local_absolute(exe) || !valid_exe_name(exe) {
        return Err(invalid("Choose an absolute local path to rust-explorer.exe"));
    }
    let target = exe.canonicalize()?;
    if !local_absolute(&target) || !valid_exe_name(&target) || !target.is_file() || target.to_str().is_none() {
        return Err(invalid("The selected executable must resolve to a local rust-explorer.exe file"));
    }
    Ok(ValidatedExecutable(target))
}

/// This file is separate from shell-state.json; existing settings and default behavior are unchanged.
pub(super) fn load(config: &Path) -> io::Result<Option<PathBuf>> {
    let file = match std::fs::File::open(config) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut path = String::new();
    file.take(MAX_PATH_BYTES + 1).read_to_string(&mut path)?;
    if path.len() as u64 > MAX_PATH_BYTES {
        return Err(invalid("WinRust executable configuration is too long"));
    }
    let path = PathBuf::from(path);
    if !local_absolute(&path) || !valid_exe_name(&path) {
        return Err(invalid("Saved WinRust executable is invalid; choose it again"));
    }
    Ok(Some(path))
}

/// Commit the path only after validation. A failed write does not truncate the existing choice.
fn save(config: &Path, exe: ValidatedExecutable) -> io::Result<PathBuf> {
    let exe = exe.0;
    let path = exe.to_str().ok_or_else(|| invalid("The executable path is not representable as UTF-8"))?;
    if path.len() as u64 > MAX_PATH_BYTES {
        return Err(invalid("WinRust executable path is too long"));
    }
    let directory = config.parent().ok_or_else(|| invalid("Missing Helios data directory"))?;
    std::fs::create_dir_all(directory)?;
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let temporary = directory.join(format!("{CONFIG_NAME}.{}.{}.tmp", std::process::id(), nonce));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
    let result = file.write_all(path.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| std::fs::rename(&temporary, config));
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result?;
    Ok(exe)
}

pub(super) fn forget(config: &Path) -> io::Result<()> {
    match std::fs::remove_file(config) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn ordinary_absolute_folder(folder: &Path) -> bool {
    if !folder.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(folder.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _)))
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn command_for(exe: &Path, folder: &Path) -> io::Result<Command> {
    // Revalidate at each explicit handoff. Do not silently run a different resolved executable.
    if validate(exe)?.0 != exe {
        return Err(invalid("WinRust executable moved; choose it again"));
    }
    if !ordinary_absolute_folder(folder) || !folder.is_dir() {
        return Err(invalid("The current folder is unavailable"));
    }
    let parent = exe.parent().ok_or_else(|| invalid("Missing WinRust executable directory"))?;
    let mut command = Command::new(exe);
    // WinRust rust-explorer accepts a folder as its first positional argument. Do not invoke
    // its desktop/shell modes or a command interpreter. Command performs the Windows argument quoting.
    // Keep canonical paths intact: Rust's Windows Command removes a verbatim current-directory prefix
    // before CreateProcessW only when GetFullPathNameW confirms the path retains exactly the same meaning.
    command.arg(folder).current_dir(parent);
    Ok(command)
}

pub(super) fn launch(exe: &Path, folder: &Path) -> io::Result<()> {
    command_for(exe, folder)?.spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("helios-winrust-test-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn an_explicit_selection_round_trips_and_can_be_forgotten() {
        let root = temp();
        let config = root.join(CONFIG_NAME);
        assert_eq!(load(&config).unwrap(), None);
        let exe = root.join("rust-explorer.exe");
        std::fs::write(&exe, b"test fixture, never executed").unwrap();
        let canonical = save(&config, validate(&exe).unwrap()).unwrap();
        assert_eq!(load(&config).unwrap(), Some(canonical.clone()));
        assert_eq!(save(&config, validate(&exe).unwrap()).unwrap(), canonical);
        let other = root.join("notepad.exe");
        std::fs::write(&other, b"test fixture").unwrap();
        assert!(validate(&other).is_err());
        assert_eq!(load(&config).unwrap(), Some(canonical));
        forget(&config).unwrap();
        forget(&config).unwrap();
        assert_eq!(load(&config).unwrap(), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reopened_panel_observes_committed_preference_operations_in_submission_order() {
        let root = temp();
        let config = root.join(CONFIG_NAME);
        let exe = root.join("rust-explorer.exe");
        std::fs::write(&exe, b"test fixture, never executed").unwrap();
        let canonical = exe.canonicalize().unwrap();
        let queue = PreferenceQueue::new().unwrap();
        let save_config = config.clone();
        let executable = validate(&exe).unwrap();
        let (release, wait) = mpsc::channel();
        let save = queue
            .submit(move || {
                wait.recv().unwrap();
                super::save(&save_config, executable)
            })
            .unwrap();
        // A dismissed panel drops its reply, but its already-admitted explicit selection still persists.
        drop(save);
        let load_config = config.clone();
        let (entered, observed) = mpsc::channel();
        let loaded = queue
            .submit(move || {
                entered.send(()).unwrap();
                super::load(&load_config)
            })
            .unwrap();
        let ordered = observed.recv_timeout(std::time::Duration::from_millis(100)).is_err();
        release.send(()).unwrap();
        assert!(ordered, "a reopened panel must not read while an admitted write is pending");
        assert_eq!(futures::executor::block_on(loaded).unwrap().unwrap(), Some(canonical));
        let forget_config = config.clone();
        let forget = queue.submit(move || super::forget(&forget_config)).unwrap();
        drop(forget);
        let loaded = queue.submit(move || super::load(&config)).unwrap();
        assert_eq!(futures::executor::block_on(loaded).unwrap().unwrap(), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reopened_panel_loads_an_explicit_selection_admitted_before_validation() {
        let root = temp();
        let config = root.join(CONFIG_NAME);
        let old_dir = root.join("old");
        let new_dir = root.join("new");
        std::fs::create_dir(&old_dir).unwrap();
        std::fs::create_dir(&new_dir).unwrap();
        let old = old_dir.join("rust-explorer.exe");
        let chosen = new_dir.join("rust-explorer.exe");
        std::fs::write(&old, b"test fixture, never executed").unwrap();
        std::fs::write(&chosen, b"test fixture, never executed").unwrap();
        save(&config, validate(&old).unwrap()).unwrap();
        let expected = chosen.canonicalize().unwrap();
        // Block the worker so the chooser closes and a new panel requests a load before
        // the chosen executable can even be validated. Admission must already have happened.
        let (entered, observed) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let blocker = preference_io(move || {
            entered.send(()).unwrap();
            wait.recv().unwrap();
            Ok(())
        });
        observed.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        let selected = select_executable(config.clone(), chosen);
        drop(selected);
        let load_config = config.clone();
        let reopened = preference_io(move || super::load(&load_config));
        release.send(()).unwrap();
        futures::executor::block_on(blocker).unwrap();
        assert_eq!(futures::executor::block_on(reopened).unwrap(), Some(expected.clone()));
        // Validation failure leaves the previously saved path untouched, even after reopening.
        let rejected = select_executable(config.clone(), root.join("notepad.exe"));
        let reopened = preference_io(move || super::load(&config));
        assert!(futures::executor::block_on(rejected).is_err());
        assert_eq!(futures::executor::block_on(reopened).unwrap(), Some(expected));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_preference_worker_creation_can_retry_on_the_next_request() {
        let slot = std::sync::Mutex::new(None);
        let first = submit_preference(&slot, || Err(io::Error::other("temporary thread failure")), || Ok(1));
        assert_eq!(first.unwrap_err().to_string(), "temporary thread failure");
        let next = submit_preference(&slot, PreferenceQueue::new, || Ok(2)).unwrap();
        assert_eq!(futures::executor::block_on(next).unwrap().unwrap(), 2);
        let third = submit_preference(&slot, || panic!("working queue must be reused"), || Ok(3)).unwrap();
        assert_eq!(futures::executor::block_on(third).unwrap().unwrap(), 3);
    }

    #[test]
    fn disconnected_preference_worker_rejects_the_call_but_can_be_recreated() {
        let (requests, jobs) = mpsc::channel::<PreferenceJob>();
        drop(jobs);
        let slot = std::sync::Mutex::new(Some(PreferenceQueue { requests }));
        let rejected = submit_preference(&slot, || panic!("old worker still recorded"), || Ok(1));
        assert_eq!(rejected.unwrap_err().to_string(), "WinRust preference worker stopped");
        let next = submit_preference(&slot, PreferenceQueue::new, || Ok(2)).unwrap();
        assert_eq!(futures::executor::block_on(next).unwrap().unwrap(), 2);
    }

    #[test]
    fn command_has_exact_program_and_one_literal_folder_argument() {
        let root = temp();
        let exe = root.join("rust-explorer.exe");
        let folder = root.join("a space & --desktop");
        std::fs::write(&exe, b"test fixture, never executed").unwrap();
        std::fs::create_dir(&folder).unwrap();
        let exe = validate(&exe).unwrap().0;
        let command = command_for(&exe, &folder).unwrap();
        assert_eq!(command.get_program(), exe.as_os_str());
        assert_eq!(command.get_args().collect::<Vec<_>>(), vec![folder.as_os_str()]);
        assert_eq!(command.get_current_dir(), exe.parent());
        assert!(command_for(&exe, Path::new("--desktop")).is_err());
        std::fs::remove_file(&exe).unwrap();
        assert!(command_for(&exe, &folder).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selection_label_identifies_the_actual_action_only_when_loaded() {
        assert_eq!(super::selection_label(true, false), None);
        assert_eq!(super::selection_label(true, true), None);
        assert_eq!(super::selection_label(false, false), Some("Choose WinRust…"));
        assert_eq!(super::selection_label(false, true), Some("Change WinRust…"));
    }

    #[test]
    fn invalid_config_does_not_authorize_an_executable() {
        let root = temp();
        let config = root.join(CONFIG_NAME);
        for path in ["rust-explorer.exe", "--desktop", "", "explorer.exe"] {
            std::fs::write(&config, path).unwrap();
            assert!(load(&config).is_err());
            assert!(validate(Path::new(path)).is_err());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn executable_path_requires_a_local_drive_not_a_network_or_device() {
        for path in [
            r"\\server\share\rust-explorer.exe",
            r"\\?\UNC\server\share\rust-explorer.exe",
            r"\\.\C:\rust-explorer.exe",
            r"C:rust-explorer.exe",
            r"\rust-explorer.exe",
        ] {
            assert!(!local_absolute(Path::new(path)), "{path}");
        }
        assert!(local_absolute(Path::new(r"C:\Tools\rust-explorer.exe")));
        assert!(local_absolute(Path::new(r"\\?\C:\Tools\rust-explorer.exe")));
    }
}
