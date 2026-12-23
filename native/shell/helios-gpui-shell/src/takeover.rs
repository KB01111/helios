//! "Replace the Windows taskbar": while the shell is the full-screen desktop and `replaceTaskbar` is on, Explorer's
//! primary taskbar is hidden and the primary work area starts immediately below the Helios menu bar.
//! The dock reveals over apps at the bottom edge. True fullscreen windows can still use the entire monitor.
//!
//! The work is done by `helios-guard.exe` beside the shell (see `native/shell/helios-guard`): it is started with this
//! process as its owner, so a crash, a kill or an update of the shell puts the taskbar back at once. This module owns
//! the shell's half of the handshake:
//!
//! - **Preparing → Active** only when the guard signals its ack event, which it does after Windows reports the result.
//!   No ack within [`ACK_TIMEOUT`] releases the guard (Windows comes back) and counts as a failed start.
//! - **Exit codes** say what happened (`plan::Exit` in the guard): the other owner has the taskbar, the user changed
//!   the setting in Windows, Helios Recovery ran, or something failed. Three failed starts in a row turn the setting
//!   off ([`FailureBudget`]), so a broken PC never loops.
//! - **Return to Windows** (Quick Access, the Helios menu, Ctrl+Alt+Shift+W) turns the setting off, releases the guard
//!   and puts the shell in a window.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::{HSTRING, PCWSTR};

/// Allow the guard's previous-owner wait (3 s), Explorer startup (5 s), verification (5 s)
/// and process setup. This does not extend the recovery deadline.
pub const ACK_TIMEOUT: Duration = Duration::from_secs(16);

/// Failed starts in a row before the takeover turns itself off.
pub const MAX_FAILED_STARTS: u8 = 3;

/// The guard's exit codes (`helios-guard/src/plan.rs`, `Exit`).
pub mod exit {
    pub const RESTORED: i32 = 0;
    pub const BUSY: i32 = 3;
    pub const OTHER_OWNER: i32 = 6;
    pub const NO_EXPLORER: i32 = 7;
    pub const USER_CHANGED: i32 = 9;
    pub const RESTORE_INCOMPLETE: i32 = 10;
    pub const RECOVERED: i32 = 12;
}

/// The record file the guard journals the takeover in, and the marker Helios Recovery leaves beside it.
pub const RECORD_FILE_NAME: &str = "taskbar-guard.json";
pub const RECOVERED_FILE_NAME: &str = "taskbar-recovered.json";

/// Match the rendered strip in physical pixels, excluding the desktop's widget margin.
pub fn reserve(metrics: &helios_theme::Metrics, scale: f32, layout: crate::stage::Layout) -> [i32; 4] {
    let (b, _) = layout.bounds(metrics);
    [b.top, b.bottom, b.left, b.right].map(|v| (v * scale).round() as i32)
}

/// Where the takeover is, as the shell shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// The setting is off, or the shell is a window: Windows' taskbar as the user had it.
    #[default]
    Off,
    /// The guard is changing Explorer and has not confirmed it yet.
    Preparing,
    /// Confirmed by the guard after Windows reported the result.
    Active,
    /// Released; the guard is putting Windows back.
    Restoring,
    /// Wanted but not possible right now (the hub's Helios mode has the taskbar, Explorer is not running).
    Blocked(String),
}

/// What the shell does after the guard reported something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reaction {
    /// Confirmed: reset the failure count.
    Confirmed,
    /// Start another guard now (a busy session, a guard that died and left its record for the next one to adopt).
    Retry,
    /// Leave it off for now and say why; the setting stays on.
    Blocked(String),
    /// Turn the setting off and say why. `windowed` also takes the shell out of the desktop (Helios Recovery).
    TurnOff { why: String, windowed: bool },
    /// Nothing to do (an exit after a release the shell asked for).
    Nothing,
}

/// Counts failed starts in a row, kept in `shell-state.json` so a shell that keeps crashing counts too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FailureBudget {
    pub failures: u8,
}

impl FailureBudget {
    /// One more failure. True when the budget is spent and the takeover must turn itself off.
    pub fn fail(&mut self) -> bool {
        self.failures = self.failures.saturating_add(1);
        self.failures >= MAX_FAILED_STARTS
    }

    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

/// What a guard event means for the shell. `asked` is true when the shell itself released this guard.
pub fn react(event: GuardEvent, asked: bool, budget: &mut FailureBudget) -> Reaction {
    let failed = |budget: &mut FailureBudget, what: &str| {
        if budget.fail() {
            Reaction::TurnOff {
                why: format!(
                    "Replace the Windows taskbar was turned off after {MAX_FAILED_STARTS} failed starts ({what}). Details \
                     are in taskbar-guard.log."
                ),
                windowed: false,
            }
        } else {
            Reaction::Retry
        }
    };
    match event {
        GuardEvent::Acked => {
            budget.reset();
            Reaction::Confirmed
        }
        GuardEvent::AckTimedOut => failed(budget, "Windows did not confirm the change in time"),
        GuardEvent::Exited(code) => match code {
            exit::RECOVERED => Reaction::TurnOff {
                why: "Helios Recovery brought back the Windows taskbar. Turn \"Replace the Windows taskbar\" on again \
                      from Quick Access when you want it."
                    .into(),
                windowed: true,
            },
            _ if asked => Reaction::Nothing,
            exit::RESTORED => Reaction::Nothing,
            exit::BUSY => failed(budget, "another taskbar guard did not finish"),
            exit::OTHER_OWNER => {
                Reaction::Blocked("Helios mode in the Helios app is using the taskbar right now.".into())
            }
            exit::NO_EXPLORER => {
                Reaction::Blocked("Windows' taskbar is not running, so there is nothing to replace.".into())
            }
            exit::USER_CHANGED => Reaction::TurnOff {
                why: "You changed the taskbar's settings in Windows, so Helios stopped replacing it and kept your \
                      choice."
                    .into(),
                windowed: false,
            },
            exit::RESTORE_INCOMPLETE => Reaction::TurnOff {
                why: "Windows' taskbar could not be fully restored; run Helios Recovery from Start if it is still \
                      hidden."
                    .into(),
                windowed: false,
            },
            other => failed(budget, &format!("the guard exited with {other}")),
        },
    }
}

/// What the guard's watcher reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardEvent {
    /// The guard verified the takeover.
    Acked,
    /// No ack within [`ACK_TIMEOUT`].
    AckTimedOut,
    /// The guard process ended with this exit code (-1 when it cannot be read: killed, for instance).
    Exited(i32),
}

/// An owned event handle, closed when the last holder lets go: the watcher keeps the release event open until the
/// guard has exited, so a guard that has not opened it yet never creates a fresh, unsignaled one.
struct Event(HANDLE);

// SAFETY: a kernel event handle may be used and closed from any thread.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    fn create(name: &str, manual_reset: bool) -> std::io::Result<Arc<Self>> {
        let wide = HSTRING::from(name);
        // SAFETY: a fresh named event; the guard opens the same one.
        let handle =
            unsafe { CreateEventW(None, manual_reset, false, PCWSTR(wide.as_ptr())) }.map_err(std::io::Error::other)?;
        Ok(Arc::new(Self(handle)))
    }

    fn set(&self) {
        // SAFETY: our own event handle.
        unsafe {
            let _ = SetEvent(self.0);
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: closed once, by the last holder.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// A running guard owned by this process. Dropping it releases the guard, which restores Windows on its own.
pub struct Takeover {
    pub generation: u64,
    /// The guard's process id, which its record names: cleanup after it dies touches only that record.
    pub guard_pid: u32,
    release: Arc<Event>,
    peek: Arc<Event>,
    reserve: [i32; 4],
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

impl Takeover {
    /// Starts a guard and a watcher thread that reports its ack and its exit as `(generation, event)`.
    pub fn start(
        data_dir: &Path,
        reserve: [i32; 4],
        events: UnboundedSender<(u64, GuardEvent)>,
    ) -> std::io::Result<Self> {
        let guard = guard_path()?;
        let pid = std::process::id();
        // One set of events per guard: a guard still finishing for an earlier takeover keeps its own signal, and a new
        // one never sees it.
        static STARTS: AtomicU32 = AtomicU32::new(0);
        let n = STARTS.fetch_add(1, Ordering::Relaxed);
        let names = |kind: &str| format!("Local\\HeliosTaskbarGuard.{kind}.{pid}.{n}");
        let (release_name, ack_name, peek_name) = (names("Release"), names("Ack"), names("Peek"));
        let release = Event::create(&release_name, true)?;
        let ack = Event::create(&ack_name, true)?;
        let peek = Event::create(&peek_name, false)?;
        // The watcher starts first and is handed the guard once it runs: if the thread cannot start, no guard is
        // launched, and if the guard cannot start, the watcher ends with nothing to watch. Either way no guard runs
        // without a watcher that can release it.
        let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        let (handoff, handed) = std::sync::mpsc::channel::<std::process::Child>();
        let held = release.clone();
        std::thread::Builder::new().name("helios-shell-guard-watch".into()).spawn(move || {
            if let Ok(child) = handed.recv() {
                watch(child, ack, held, generation, events);
            }
        })?;
        let child = {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            Command::new(&guard)
                .arg("--owner")
                .arg(pid.to_string())
                .arg("--kind")
                .arg("desktop")
                .arg("--record")
                .arg(data_dir.join(RECORD_FILE_NAME))
                .arg("--reserve")
                .arg(format!("{},{},{},{}", reserve[0], reserve[1], reserve[2], reserve[3]))
                .arg("--release")
                .arg(&release_name)
                .arg("--ack")
                .arg(&ack_name)
                .arg("--peek")
                .arg(&peek_name)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?
        };
        let guard_pid = child.id();
        let _ = handoff.send(child);
        Ok(Self { generation, guard_pid, release, peek, reserve })
    }

    pub fn reserve(&self) -> [i32; 4] {
        self.reserve
    }

    /// Shows Windows' taskbar for a moment (tray icons, the clock and notification flyouts) without ending the
    /// takeover. The guard hides it again once Explorer is no longer in front.
    pub fn peek(&self) {
        self.peek.set();
    }
}

impl Drop for Takeover {
    /// Signals the guard and lets it finish on its own; the watcher reports its exit.
    fn drop(&mut self) {
        self.release.set();
    }
}

/// Waits for the ack (bounded) and then for the guard to exit, reporting both. Holds the release event until the guard
/// is gone.
fn watch(
    mut child: Child,
    ack: Arc<Event>,
    _release: Arc<Event>,
    generation: u64,
    events: UnboundedSender<(u64, GuardEvent)>,
) {
    use std::os::windows::io::AsRawHandle;
    let process = HANDLE(child.as_raw_handle());
    // SAFETY: both handles stay open for the duration of the wait (the child and the Arc are owned here).
    let first = unsafe { WaitForMultipleObjects(&[ack.0, process], false, ACK_TIMEOUT.as_millis() as u32) };
    if first == WAIT_OBJECT_0 {
        let _ = events.unbounded_send((generation, GuardEvent::Acked));
    } else if first == WAIT_TIMEOUT {
        let _ = events.unbounded_send((generation, GuardEvent::AckTimedOut));
    }
    // SAFETY: as above.
    unsafe {
        WaitForSingleObject(process, INFINITE);
    }
    let code = child.wait().ok().and_then(|status| status.code()).unwrap_or(-1);
    let _ = events.unbounded_send((generation, GuardEvent::Exited(code)));
}

/// Runs on the tiling thread. Never park a window until the guard has a live process handle.
pub fn watch_windows() -> std::io::Result<Child> {
    use std::os::windows::{io::AsRawHandle, process::CommandExt};
    let pid = std::process::id();
    let n = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    let name = format!("Local\\HeliosTaskbarGuard.Ack.{pid}.0.{n}");
    let ack = Event::create(&name, true)?;
    let mut child = Command::new(guard_path()?)
        .args(["--watch-windows", &pid.to_string(), "--ack", &name])
        .creation_flags(0x0800_0000)
        .spawn()?;
    let handles = [ack.0, HANDLE(child.as_raw_handle())];
    if unsafe { WaitForMultipleObjects(&handles, false, 3000) } != WAIT_OBJECT_0 {
        let _ = child.kill();
        let _ = child.wait();
        return Err(std::io::Error::other("window guard did not acknowledge startup"));
    }
    Ok(child)
}

fn guard_path() -> std::io::Result<PathBuf> {
    let guard = std::env::current_exe()?.with_file_name("helios-guard.exe");
    if guard.exists() {
        Ok(guard)
    } else {
        Err(std::io::Error::new(std::io::ErrorKind::NotFound, "helios-guard.exe is not beside the shell"))
    }
}

/// Runs `helios-guard --recover --quiet` with `extra` arguments on a worker thread: at start, when the takeover is
/// off, to restore a record a crashed shell and guard both left (`--only-stale`); and after the failure budget is
/// spent with this shell's own guard dead (`--no-marker`).
pub fn recover_in_background(data_dir: &Path, runs: Vec<Vec<String>>) {
    let record = data_dir.join(RECORD_FILE_NAME);
    if !record.exists() && !data_dir.join(crate::pixelperch::FOLDER).join("taskbar-hidden.txt").exists() {
        return;
    }
    let Ok(guard) = guard_path() else { return };
    let _ = std::thread::Builder::new().name("helios-shell-recover".into()).spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // One run per guard on record, one after another: each takes the record's mutex in turn.
        for extra in runs {
            let _ = Command::new(&guard)
                .args(["--recover", "--quiet", "--kind", "desktop", "--record"])
                .arg(&record)
                .args(extra)
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximized_apps_meet_the_menu_bar_without_reserving_the_dock() {
        let mut metrics = helios_theme::Theme::default().metrics;
        metrics.top_bar_height = 34.;
        for (scale, top) in [(1.0, 34), (1.25, 43), (1.5, 51), (2.0, 68)] {
            assert_eq!(reserve(&metrics, scale, Default::default()), [top, 0, 0, 0]);
        }
        metrics.top_bar_height = 42.;
        assert_eq!(reserve(&metrics, 1.5, Default::default()), [63, 0, 0, 0]);
    }

    #[test]
    fn three_failed_starts_turn_the_takeover_off() {
        let mut budget = FailureBudget::default();
        assert_eq!(react(GuardEvent::AckTimedOut, false, &mut budget), Reaction::Retry);
        assert_eq!(react(GuardEvent::Exited(8), false, &mut budget), Reaction::Retry, "not verified");
        let third = react(GuardEvent::Exited(-1), false, &mut budget);
        assert!(matches!(third, Reaction::TurnOff { windowed: false, .. }), "{third:?}");
        // A confirmed start clears the count.
        let mut budget = FailureBudget { failures: 2 };
        assert_eq!(react(GuardEvent::Acked, false, &mut budget), Reaction::Confirmed);
        assert_eq!(budget.failures, 0);
    }

    #[test]
    fn exits_the_shell_asked_for_change_nothing() {
        let mut budget = FailureBudget::default();
        assert_eq!(react(GuardEvent::Exited(exit::RESTORED), true, &mut budget), Reaction::Nothing);
        assert_eq!(react(GuardEvent::Exited(8), true, &mut budget), Reaction::Nothing);
        assert_eq!(budget.failures, 0, "a guard released on purpose is not a failure");
    }

    #[test]
    fn each_outcome_is_explicit() {
        let mut budget = FailureBudget::default();
        assert!(matches!(react(GuardEvent::Exited(exit::OTHER_OWNER), false, &mut budget), Reaction::Blocked(_)));
        assert!(matches!(react(GuardEvent::Exited(exit::NO_EXPLORER), false, &mut budget), Reaction::Blocked(_)));
        assert!(matches!(
            react(GuardEvent::Exited(exit::USER_CHANGED), false, &mut budget),
            Reaction::TurnOff { windowed: false, .. }
        ));
        assert!(matches!(
            react(GuardEvent::Exited(exit::RESTORE_INCOMPLETE), false, &mut budget),
            Reaction::TurnOff { .. }
        ));
        // Helios Recovery wins even over an exit the shell asked for: the user wants Windows back.
        assert!(matches!(
            react(GuardEvent::Exited(exit::RECOVERED), true, &mut budget),
            Reaction::TurnOff { windowed: true, .. }
        ));
        assert_eq!(budget.failures, 0, "none of these is a failed start");
        assert_eq!(react(GuardEvent::Exited(exit::BUSY), false, &mut budget), Reaction::Retry);
        assert_eq!(budget.failures, 1);
    }
}
