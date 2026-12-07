//! What happens when the shell fails. The desktop is the one window a person cannot do without, so a failure must
//! leave a record and bring the desktop back:
//!
//! - Every panic, on any thread, is appended to `shell-crash.log` in the data folder with its location and backtrace.
//! - A panic on the main (UI) thread starts a fresh shell and then aborts. The fresh shell gets `--restarted` (it
//!   starts safe and says so) and `--after <pid>`, so it waits for this process to be gone before taking the hub pipe.
//!   Only a shell that ran at least [`MIN_UPTIME`] restarts itself, which stops a crash loop at startup.
//! - `RegisterApplicationRestart` stays as the fallback for what a panic hook never sees (a hang, a fatal OS
//!   exception): Windows Error Reporting restarts such a process after it ran 60 seconds. The command line it holds
//!   follows the shell's data folder and its presentation (desktop or preview window).
//! - A panic on a worker thread (media, icons, wallpaper) ends only that worker: it is logged and the desktop keeps
//!   running without that feature.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const LOG_FILE_NAME: &str = "shell-crash.log";
const LOG_LIMIT: u64 = 512 * 1024;

/// The argument a restarted shell receives.
pub const RESTARTED_ARG: &str = "--restarted";
/// Followed by the process id of the shell that crashed, which the new one waits for.
pub const AFTER_ARG: &str = "--after";
/// How long a shell must have run before a crash restarts it.
pub const MIN_UPTIME: Duration = Duration::from_secs(60);

static STARTED: OnceLock<Instant> = OnceLock::new();
/// The arguments a restarted shell gets: the data folder and the presentation (the one asked for on the command line
/// from the start, the one startup resolved once it has).
static RESTART_ARGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `windowed`: `--windowed` or `--desktop` from the command line, so a restart before startup resolves the
/// presentation still honors it.
pub fn install(data_dir: &Path, windowed: Option<bool>) {
    STARTED.get_or_init(Instant::now);
    let mut args = vec!["--data-dir".into(), data_dir.to_string_lossy().into_owned()];
    args.extend(windowed.map(|windowed| presentation_arg(windowed).to_string()));
    set_restart_args(args);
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
            // Unwinding out of the UI thread would leave a desktop that no longer draws. Start a fresh one, then abort
            // so Windows still records the crash.
            if STARTED.get().is_some_and(|started| started.elapsed() >= MIN_UPTIME) && restart_now() {
                unregister_restart();
            }
            std::process::abort();
        }
    }));
}

/// Records whether the shell runs as a preview window or as the desktop, so a restart comes back the same way. Called
/// once startup has resolved it and again whenever it changes.
pub fn set_presentation(windowed: bool) {
    let Ok(args) = RESTART_ARGS.lock().map(|args| args.clone()) else {
        return;
    };
    let mut args: Vec<String> = args.into_iter().filter(|a| a != "--windowed" && a != "--desktop").collect();
    args.push(presentation_arg(windowed).into());
    set_restart_args(args);
}

fn presentation_arg(windowed: bool) -> &'static str {
    if windowed { "--windowed" } else { "--desktop" }
}

fn set_restart_args(args: Vec<String>) {
    register_restart(&restart_command_line(&args));
    if let Ok(mut current) = RESTART_ARGS.lock() {
        *current = args;
    }
}

/// Starts a fresh shell that waits for this one to end. False when it could not be started.
fn restart_now() -> bool {
    // try_lock: the panic may have happened while the lock was held.
    let Ok(args) = RESTART_ARGS.try_lock().map(|args| args.clone()) else {
        return false;
    };
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    std::process::Command::new(exe)
        .args(&args)
        .arg(RESTARTED_ARG)
        .arg(AFTER_ARG)
        .arg(std::process::id().to_string())
        .spawn()
        .is_ok()
}

/// Waits (up to a few seconds) for the crashed shell to be gone, so the new one can take its pipe and its windows.
#[cfg(windows)]
pub fn wait_for(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    // SAFETY: a handle we own, closed after the wait.
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(process, 10_000);
            let _ = CloseHandle(process);
        }
    }
}

#[cfg(not(windows))]
pub fn wait_for(_: u32) {}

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
pub fn restart_command_line(args: &[String]) -> String {
    args.iter().map(|arg| quote(arg)).chain(std::iter::once(RESTARTED_ARG.to_string())).collect::<Vec<_>>().join(" ")
}

/// Quotes one argument the way `CommandLineToArgvW` and the C runtime read it back: backslashes are literal except
/// before a quote, so the ones before an escaped or the closing quote are doubled.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut quoted = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.push_str(&"\\".repeat(backslashes));
                quoted.push(c);
                backslashes = 0;
            }
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

#[cfg(windows)]
fn register_restart(command: &str) {
    use windows::Win32::System::Recovery::{RESTART_NO_PATCH, RESTART_NO_REBOOT, RegisterApplicationRestart};
    use windows::core::{HSTRING, PCWSTR};
    let command = HSTRING::from(command);
    // SAFETY: the string outlives the call. Updates and reboots are left to the startup task, not to WER.
    let _ = unsafe { RegisterApplicationRestart(PCWSTR(command.as_ptr()), RESTART_NO_PATCH | RESTART_NO_REBOOT) };
}

#[cfg(windows)]
fn unregister_restart() {
    // SAFETY: no arguments; the shell restarted itself, so Windows must not start a second one.
    let _ = unsafe { windows::Win32::System::Recovery::UnregisterApplicationRestart() };
}

#[cfg(not(windows))]
fn register_restart(_: &str) {}

#[cfg(not(windows))]
fn unregister_restart() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: &[&str]) -> String {
        restart_command_line(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn the_restart_command_keeps_the_data_folder_and_the_presentation() {
        assert_eq!(
            line(&["--data-dir", "C:\\Users\\a b\\LocalState", "--windowed"]),
            "--data-dir \"C:\\Users\\a b\\LocalState\" --windowed --restarted"
        );
        assert_eq!(line(&["--data-dir", "C:\\Data"]), "--data-dir C:\\Data --restarted");
    }

    #[test]
    fn a_trailing_backslash_does_not_swallow_the_closing_quote() {
        assert_eq!(line(&["--data-dir", "C:\\a b\\", "--desktop"]), "--data-dir \"C:\\a b\\\\\" --desktop --restarted");
        assert_eq!(quote("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote(""), "\"\"");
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
