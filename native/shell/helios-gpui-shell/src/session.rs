//! Whether anyone can see this session at all. Locked (Win+L, a timeout), switched away (Fast User Switching) or
//! disconnected (Remote Desktop), the desktop counts as occluded, so the vitals card, Now playing's progress and the
//! dock's window scans stop exactly as they do behind a full-screen game.
//!
//! The shell window registers for `WM_WTSSESSION_CHANGE`; the window subclass in `zorder.rs` forwards it here.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSDisconnected, WTSFreeMemory, WTSINFOEXW,
    WTSQuerySessionInformationW, WTSRegisterSessionNotification, WTSSessionInfoEx,
};
use windows::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;
use windows::core::{PWSTR, w};

static HIDDEN: AtomicBool = AtomicBool::new(false);

const WTS_CONSOLE_CONNECT: u32 = 1;
const WTS_CONSOLE_DISCONNECT: u32 = 2;
const WTS_REMOTE_CONNECT: u32 = 3;
const WTS_REMOTE_DISCONNECT: u32 = 4;
const WTS_SESSION_LOCK: u32 = 7;
const WTS_SESSION_UNLOCK: u32 = 8;

/// The session's visibility after a `WM_WTSSESSION_CHANGE` reason code. `now` asks Windows for the present state.
/// A reconnect usually lands on the lock screen, and Windows sends an unlock later; but a session that was never
/// locked (Remote Desktop without the lock-on-disconnect policy) resumes unlocked with no unlock to come, so a
/// reconnect asks rather than assumes.
pub fn hidden_after(reason: u32, hidden: bool, now: impl FnOnce() -> Option<bool>) -> bool {
    match reason {
        WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => true,
        WTS_SESSION_UNLOCK => false,
        WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => now().unwrap_or(hidden),
        _ => hidden,
    }
}

pub fn register(hwnd: HWND) {
    // SAFETY: registers our own window for this session's notifications; it is unregistered with the window.
    if unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) }.is_err() {
        // At logon the shell can start before Remote Desktop Services is ready, and the call then fails with
        // RPC_S_INVALID_BINDING. Microsoft's remedy is to wait for Global\TermSrvReadyEvent and call again.
        let hwnd = hwnd.0 as isize;
        if let Err(error) =
            std::thread::Builder::new().name("session-notification-retry".into()).spawn(move || retry_register(hwnd))
        {
            eprintln!("helios-gpui-shell: cannot retry the session notification registration ({error})");
        }
    }
    refresh_hidden();
}

/// A session locked before the registration sends no notification for it, so start from its present state. A lock
/// or unlock that raced the query arrives as a notification afterwards and wins.
fn refresh_hidden() {
    if let Some(hidden) = hidden_now() {
        HIDDEN.store(hidden, Ordering::Relaxed);
    }
}

const RETRY_ATTEMPTS: u32 = 10;
const RETRY_DELAY: Duration = Duration::from_secs(3);

/// Registers once Remote Desktop Services is ready, off the UI thread. `hwnd` is the raw window handle, which is not
/// `Send`; the retries stop if the window is destroyed meanwhile.
fn retry_register(hwnd: isize) {
    let hwnd = HWND(hwnd as *mut c_void);
    // SAFETY: opens a named event for waiting only and closes it; it exists once Remote Desktop Services is ready.
    unsafe {
        match OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("Global\\TermSrvReadyEvent")) {
            Ok(event) => {
                WaitForSingleObject(event, RETRY_DELAY.as_millis() as u32 * RETRY_ATTEMPTS);
                let _ = CloseHandle(event);
            }
            // No event to wait on: give the service a moment to come up instead.
            Err(_) => std::thread::sleep(RETRY_DELAY),
        }
    }
    let mut last_error = None;
    for attempt in 0..RETRY_ATTEMPTS {
        // SAFETY: only asks whether the handle still names a window.
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return;
        }
        // SAFETY: as in `register`.
        match unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) } {
            Ok(()) => {
                refresh_hidden();
                return;
            }
            Err(error) => last_error = Some(error),
        }
        if attempt + 1 < RETRY_ATTEMPTS {
            std::thread::sleep(RETRY_DELAY);
        }
    }
    if let Some(error) = last_error {
        eprintln!("helios-gpui-shell: session lock/unlock notifications unavailable ({error})");
    }
}

/// Whether this session is locked or disconnected right now, or `None` when Windows cannot say.
fn hidden_now() -> Option<bool> {
    let mut buffer = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: Windows allocates the buffer, which is read as the documented WTSINFOEXW and freed with WTSFreeMemory.
    unsafe {
        WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut buffer, &mut bytes).ok()?;
        let hidden = (bytes as usize >= size_of::<WTSINFOEXW>()).then(|| {
            let info = &*(buffer.0 as *const WTSINFOEXW);
            let level = &info.Data.WTSInfoExLevel1;
            level.SessionState == WTSDisconnected || level.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK
        });
        WTSFreeMemory(buffer.0.cast());
        hidden
    }
}

pub fn on_session_change(reason: u32) {
    let hidden = HIDDEN.load(Ordering::Relaxed);
    HIDDEN.store(hidden_after(reason, hidden, hidden_now), Ordering::Relaxed);
}

/// True while the session is locked or disconnected.
pub fn hidden() -> bool {
    HIDDEN.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locking_and_disconnecting_hide_the_desktop_until_unlock() {
        let unknown = || None;
        assert!(hidden_after(WTS_SESSION_LOCK, false, unknown));
        assert!(hidden_after(WTS_REMOTE_DISCONNECT, false, unknown));
        assert!(!hidden_after(WTS_SESSION_UNLOCK, true, unknown));
        assert!(!hidden_after(5 /* logon */, false, unknown));
    }

    #[test]
    fn a_reconnect_takes_the_state_windows_reports() {
        assert!(hidden_after(WTS_REMOTE_CONNECT, true, || Some(true)), "back on the lock screen");
        assert!(!hidden_after(WTS_REMOTE_CONNECT, true, || Some(false)), "resumed unlocked: no unlock will follow");
        assert!(!hidden_after(WTS_CONSOLE_CONNECT, true, || Some(false)));
        assert!(hidden_after(WTS_REMOTE_CONNECT, true, || None), "Windows cannot say: keep what we had");
    }
}
