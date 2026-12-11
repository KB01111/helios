//! The keyboard-layout pill: when the input language changes (Win+Space, Alt+Shift, a click in Windows' own
//! switcher), the shell says which one is now active, as the taskbar's input indicator would. The shell window is a
//! shell hook window (`RegisterShellHookWindow`), so Windows sends it `HSHELL_LANGUAGE` with the new layout; the
//! window's subclass (`zorder.rs`) forwards it here.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

/// A layout as the pill shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The language code, upper case: `SV`, `EN`.
    pub short: String,
    /// The language in the display language: "Swedish (Sweden)".
    pub name: String,
}

static LAYOUTS: OnceLock<UnboundedSender<isize>> = OnceLock::new();
/// The `SHELLHOOK` message's number (registered at run time).
static SHELL_HOOK: AtomicU32 = AtomicU32::new(0);
const HSHELL_LANGUAGE: usize = 8;

pub fn subscribe() -> Option<UnboundedReceiver<isize>> {
    let (sender, receiver) = unbounded();
    LAYOUTS.set(sender).ok().map(|()| receiver)
}

/// The language identifier of a keyboard layout handle (its low word).
pub fn language_of(layout: isize) -> u16 {
    (layout as usize & 0xFFFF) as u16
}

/// From the window's subclass: `true` when the message was the shell hook (handled here).
pub fn on_message(message: u32, wparam: usize, lparam: isize) -> bool {
    let hook = SHELL_HOOK.load(Ordering::Relaxed);
    if hook == 0 || message != hook {
        return false;
    }
    // The high bit marks a window that went full screen; only the code matters here.
    if wparam & 0x7FFF == HSHELL_LANGUAGE
        && let Some(layouts) = LAYOUTS.get()
    {
        let _ = layouts.unbounded_send(lparam);
    }
    true
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use std::sync::atomic::Ordering;

    use windows::Win32::Foundation::HWND;
    use windows::Win32::Globalization::{
        GetLocaleInfoEx, LCIDToLocaleName, LOCALE_SISO639LANGNAME, LOCALE_SLOCALIZEDDISPLAYNAME,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, RegisterShellHookWindow, RegisterWindowMessageW,
    };
    use windows::core::{PCWSTR, w};

    use super::{Layout, SHELL_HOOK, language_of};

    /// Makes the shell window a shell hook window, so it hears of input language changes.
    pub fn register(hwnd: HWND) {
        // SAFETY: registers our own window for shell notifications.
        unsafe {
            let message = RegisterWindowMessageW(w!("SHELLHOOK"));
            if message != 0 && RegisterShellHookWindow(hwnd).as_bool() {
                SHELL_HOOK.store(message, Ordering::Relaxed);
            } else {
                eprintln!("helios-gpui-shell: no shell hook, so no keyboard-layout pill");
            }
        }
    }

    /// The layout of the window the person is typing in.
    pub fn current() -> isize {
        // SAFETY: plain queries; a missing foreground window gives thread 0, this thread's own layout.
        unsafe {
            let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
            GetKeyboardLayout(thread).0 as isize
        }
    }

    fn locale_text(locale: PCWSTR, kind: u32) -> Option<String> {
        let mut buffer = [0u16; 128];
        // SAFETY: the buffer outlives the call; its length is passed with it.
        let length = unsafe { GetLocaleInfoEx(locale, kind, Some(&mut buffer)) };
        (length > 1).then(|| String::from_utf16_lossy(&buffer[..length as usize - 1]))
    }

    /// The pill's text for a layout; `None` for a language Windows cannot name.
    pub fn describe(layout: isize) -> Option<Layout> {
        let mut name = [0u16; 85];
        // SAFETY: the buffer outlives the call.
        let length = unsafe { LCIDToLocaleName(u32::from(language_of(layout)), Some(&mut name), 0) };
        if length <= 1 {
            return None;
        }
        let locale = PCWSTR(name.as_ptr());
        Some(Layout {
            short: locale_text(locale, LOCALE_SISO639LANGNAME)?.to_uppercase(),
            name: locale_text(locale, LOCALE_SLOCALIZEDDISPLAYNAME)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_handle_carries_its_language_in_the_low_word() {
        assert_eq!(language_of(0x041D_041D), 0x041D, "Swedish");
        assert_eq!(language_of(0xF020_0409_u32 as i32 as isize), 0x0409, "US English with a variant layout");
    }

    #[test]
    fn only_the_shell_hook_language_code_is_forwarded() {
        // Before registration no message is the shell hook.
        assert!(!on_message(0xC123, HSHELL_LANGUAGE, 0x0409_0409));
    }

    #[cfg(windows)]
    #[test]
    fn names_layouts() {
        let swedish = describe(0x041D_041D).expect("Swedish has a name");
        assert_eq!(swedish.short, "SV");
        let english = describe(0x0409_0409).expect("English has a name");
        assert_eq!(english.short, "EN");
        eprintln!("{swedish:?} {english:?} current {:?}", describe(current()));
    }
}
