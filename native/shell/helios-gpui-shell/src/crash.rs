//! What happens when the shell fails. The desktop is the one window a person cannot do without, so a failure must
//! leave a record and bring the desktop back:
//!
//! - Every panic, on any thread, is appended to `shell-crash.log` in the data folder with its location and backtrace.
//! - A panic on the main (UI) thread then aborts instead of unwinding, so Windows Error Reporting sees a crash and
//!   restarts the shell through `RegisterApplicationRestart` (Windows does this only for a process that ran at least
//!   60 seconds, which also stops a crash loop at startup). The restarted shell gets `--restarted` and says so.
//! - A panic on a worker thread (media, icons, wallpaper) ends only that worker: it is logged and the desktop keeps
//!   running without that feature.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LOG_FILE_NAME: &str = "shell-crash.log";
const LOG_LIMIT: u64 = 512 * 1024;

/// The argument a restarted shell receives.
pub const RESTARTED_ARG: &str = "--restarted";

pub fn install(data_dir: &Path) {
    let log = data_dir.join(LOG_FILE_NAME);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic without a message".into());
        let location = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let backtrace = std::backtrace::Backtrace::force_capture();
        append(&log, &entry(name, &message, &location, &backtrace.to_string()));
        previous(info);
        if name == "main" {
            // Unwinding out of the UI thread would end the process with a plain exit code that Windows does not treat
            // as a crash. Aborting reports it, and the restart registration brings the desktop back.
            std::process::abort();
        }
    }));
    register_restart(data_dir);
}

fn entry(thread: &str, message: &str, location: &str, backtrace: &str) -> String {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut text = String::new();
    let _ =
        writeln!(text, "--- {seconds} helios-gpui-shell {} panicked on thread '{thread}'", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(text, "{message}");
    if !location.is_empty() {
        let _ = writeln!(text, "at {location}");
    }
    let _ = writeln!(text, "{backtrace}");
    text
}

fn append(path: &PathBuf, text: &str) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LOG_LIMIT) {
        let _ = std::fs::rename(path, path.with_extension("log.old"));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(text.as_bytes());
    }
}

/// The command line Windows passes back on restart (it supplies the executable itself).
pub fn restart_command_line(data_dir: &Path) -> String {
    format!("--data-dir \"{}\" {RESTARTED_ARG}", data_dir.display())
}

#[cfg(windows)]
fn register_restart(data_dir: &Path) {
    use windows::Win32::System::Recovery::{RESTART_NO_PATCH, RESTART_NO_REBOOT, RegisterApplicationRestart};
    use windows::core::{HSTRING, PCWSTR};
    let command = HSTRING::from(restart_command_line(data_dir));
    // SAFETY: the string outlives the call. Updates and reboots are left to the startup task, not to WER.
    let _ = unsafe { RegisterApplicationRestart(PCWSTR(command.as_ptr()), RESTART_NO_PATCH | RESTART_NO_REBOOT) };
}

#[cfg(not(windows))]
fn register_restart(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_restart_command_keeps_the_data_folder() {
        assert_eq!(
            restart_command_line(Path::new("C:\\Users\\a b\\LocalState")),
            "--data-dir \"C:\\Users\\a b\\LocalState\" --restarted"
        );
    }

    #[test]
    fn an_entry_names_the_thread_the_message_and_the_place() {
        let text = entry("media", "boom", "src/media.rs:10", "<backtrace>");
        assert!(text.contains("panicked on thread 'media'"));
        assert!(text.contains("\nboom\n"));
        assert!(text.contains("at src/media.rs:10"));
    }

    #[test]
    fn the_log_rolls_over_instead_of_growing_forever() {
        let dir = std::env::temp_dir().join(format!("helios-crash-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join(LOG_FILE_NAME);
        std::fs::write(&log, vec![b'x'; (LOG_LIMIT + 1) as usize]).unwrap();
        append(&log, "fresh\n");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "fresh\n");
        assert!(log.with_extension("log.old").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
