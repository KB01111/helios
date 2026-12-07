//! Whether anyone can see this session at all. Locked (Win+L, a timeout), switched away (Fast User Switching) or
//! disconnected (Remote Desktop), the desktop counts as occluded, so the vitals card, Now playing's progress and the
//! dock's window scans stop exactly as they do behind a full-screen game.
//!
//! The shell window registers for `WM_WTSSESSION_CHANGE`; the window subclass in `zorder.rs` forwards it here.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};

static HIDDEN: AtomicBool = AtomicBool::new(false);

const WTS_CONSOLE_CONNECT: u32 = 1;
const WTS_CONSOLE_DISCONNECT: u32 = 2;
const WTS_REMOTE_CONNECT: u32 = 3;
const WTS_REMOTE_DISCONNECT: u32 = 4;
const WTS_SESSION_LOCK: u32 = 7;
const WTS_SESSION_UNLOCK: u32 = 8;

/// The session's visibility after a `WM_WTSSESSION_CHANGE` reason code, or `None` when the code does not change it.
/// A reconnect does not make it visible by itself: a reconnected session shows the lock screen until unlocked, and
/// Windows sends an unlock then.
pub fn hidden_after(reason: u32, hidden: bool) -> bool {
    match reason {
        WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => true,
        WTS_SESSION_UNLOCK => false,
        WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => hidden,
        _ => hidden,
    }
}

pub fn register(hwnd: HWND) {
    // SAFETY: registers our own window for this session's notifications; it is unregistered with the window.
    unsafe {
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
    }
}

pub fn on_session_change(reason: u32) {
    let hidden = HIDDEN.load(Ordering::Relaxed);
    HIDDEN.store(hidden_after(reason, hidden), Ordering::Relaxed);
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
        assert!(hidden_after(WTS_SESSION_LOCK, false));
        assert!(hidden_after(WTS_REMOTE_DISCONNECT, false));
        assert!(hidden_after(WTS_REMOTE_CONNECT, true), "a reconnect lands on the lock screen");
        assert!(!hidden_after(WTS_SESSION_UNLOCK, true));
        assert!(!hidden_after(5 /* logon */, false));
    }
}
