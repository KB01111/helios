//! Keeps the full-screen desktop behind every app window, the way Explorer's desktop stays behind them.
//!
//! Without this, clicking the desktop (an icon, a widget, the wallpaper) would raise the full-screen shell over every
//! open app. A window subclass rewrites each z-order change to `HWND_BOTTOM` while the shell is the desktop. The shell
//! comes to the front only when it is summoned on purpose (Quick Access from another app, the hub asking it to show):
//! [`raise`] allows that until the shell loses activation, and then it settles to the bottom again.
//!
//! In a window (`--windowed`, F11) the shell is an ordinary app and nothing here applies.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BOTTOM, MA_NOACTIVATE, PostMessageW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    WA_INACTIVE, WINDOWPOS, WM_ACTIVATE, WM_APP, WM_MOUSEACTIVATE, WM_NCDESTROY, WM_POWERBROADCAST, WM_SETTINGCHANGE,
    WM_SYSCOLORCHANGE, WM_WINDOWPOSCHANGING, WM_WTSSESSION_CHANGE,
};

/// The shell is the full-screen desktop (not the windowed preview).
static DESKTOP: AtomicBool = AtomicBool::new(false);
/// The shell was summoned to the front and may stay there until it loses activation.
static RAISED: AtomicBool = AtomicBool::new(false);
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// Counts summons, so a settle posted for an earlier one cannot undo a newer one.
static SUMMONS: AtomicUsize = AtomicUsize::new(0);

const SUBCLASS_ID: usize = 0x4845_4C5A; // "HELZ"
/// Reference data marking a window that always stays at the bottom and never activates (secondary displays).
const PINNED: usize = 1;
const WM_SETTLE: u32 = WM_APP + 0x51;

/// Where a z-order change should put the shell: `true` to force the bottom.
pub fn force_bottom(desktop: bool, raised: bool, changes_z_order: bool) -> bool {
    desktop && !raised && changes_z_order
}

/// Installs the subclass (once per window; installing again only updates it) and records the presentation. The same
/// subclass forwards session changes to `session.rs`, power status changes to `power.rs` and accessibility setting
/// changes to `access.rs`.
pub fn set_desktop(hwnd: HWND, desktop: bool) {
    DESKTOP.store(desktop, Ordering::Relaxed);
    if !desktop {
        RAISED.store(false, Ordering::Relaxed);
    }
    // SAFETY: subclassing our own window on its thread; the procedure only touches statics.
    let first = unsafe { SetWindowSubclass(hwnd, Some(subclass), SUBCLASS_ID, 0) }.as_bool()
        && !INSTALLED.swap(true, Ordering::Relaxed);
    if first {
        crate::session::register(hwnd);
    }
    if desktop {
        settle(hwnd);
    }
}

/// A desktop window that is never summoned (a secondary display's wallpaper): always at the bottom, and a click on
/// it does not activate it, so focus stays with the app the user was in.
pub fn pin_to_bottom(hwnd: HWND) {
    // SAFETY: subclassing our own window on its thread.
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(subclass), SUBCLASS_ID, PINNED);
        let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Lets the next activation bring the shell to the front (Quick Access, a hub request).
pub fn raise() {
    SUMMONS.fetch_add(1, Ordering::Relaxed);
    RAISED.store(true, Ordering::Relaxed);
}

/// Whether a settle posted during summon `posted` still applies now.
pub fn settle_applies(posted: usize, current: usize) -> bool {
    posted == current
}

/// Puts the desktop behind every other window now.
pub fn settle(hwnd: HWND) {
    RAISED.store(false, Ordering::Relaxed);
    if !DESKTOP.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: a z-order change on our own window that never activates it.
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        // The window's last message: take the subclass off, as comctl32 asks, before passing it on.
        // SAFETY: removing the subclass installed on this window with this procedure and id.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(subclass), id);
            return DefSubclassProc(hwnd, message, wparam, lparam);
        }
    }
    if data == PINNED {
        match message {
            WM_WINDOWPOSCHANGING if lparam.0 != 0 => {
                // SAFETY: Windows passes a valid WINDOWPOS for this message.
                let position = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
                if (position.flags & SWP_NOZORDER).0 == 0 {
                    position.hwndInsertAfter = HWND_BOTTOM;
                }
            }
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            _ => {}
        }
        // SAFETY: the rest of the chain handles every message as before.
        return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    }
    match message {
        WM_WINDOWPOSCHANGING if lparam.0 != 0 => {
            // SAFETY: Windows passes a valid WINDOWPOS for this message.
            let position = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
            let changes_z_order = (position.flags & SWP_NOZORDER).0 == 0;
            if force_bottom(DESKTOP.load(Ordering::Relaxed), RAISED.load(Ordering::Relaxed), changes_z_order) {
                position.hwndInsertAfter = HWND_BOTTOM;
            }
        }
        WM_ACTIVATE if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE && RAISED.load(Ordering::Relaxed) => {
            // Settle after the activation change has finished, not inside it, and only if no new summon came first.
            let summon = SUMMONS.load(Ordering::Relaxed);
            // SAFETY: posting to our own window.
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_SETTLE, WPARAM(summon), LPARAM(0));
            }
        }
        WM_WTSSESSION_CHANGE => crate::session::on_session_change(wparam.0 as u32),
        WM_POWERBROADCAST => {
            let event = wparam.0 as u32;
            // PBT_POWERSETTINGCHANGE points at a POWERBROADCAST_SETTING: a GUID, a length and that many bytes.
            let setting = if event == 0x8013 && lparam.0 != 0 {
                // SAFETY: Windows passes a valid setting block for the duration of the message.
                unsafe {
                    let length = *((lparam.0 as *const u8).add(16) as *const u32);
                    std::slice::from_raw_parts(lparam.0 as *const u8, 20 + (length as usize).min(64))
                }
            } else {
                &[][..]
            };
            crate::power::on_power_broadcast(event, setting);
        }
        // A contrast theme, Text size or system colors may have changed: the theme is adapted again.
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE => crate::access::on_settings_change(),
        _ if crate::keyboard::on_message(message, wparam.0, lparam.0) => {}
        WM_SETTLE => {
            if settle_applies(wparam.0, SUMMONS.load(Ordering::Relaxed)) {
                settle(hwnd);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: the rest of the chain (GPUI's window procedure) handles every message as before.
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::{force_bottom, settle_applies};

    #[test]
    fn a_settle_from_an_earlier_summon_is_dropped() {
        assert!(settle_applies(3, 3));
        assert!(!settle_applies(3, 4), "Quick Access was summoned again before the settle ran");
    }

    #[test]
    fn the_desktop_stays_at_the_bottom_unless_summoned() {
        assert!(force_bottom(true, false, true), "a click on the desktop must not raise it over apps");
        assert!(!force_bottom(true, true, true), "Quick Access may bring it forward");
        assert!(!force_bottom(true, false, false), "moves and resizes without a z-order change are left alone");
        assert!(!force_bottom(false, false, true), "the windowed preview is an ordinary app window");
    }
}
