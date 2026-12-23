//! The Windows key. A lone Win opens Apps when the shell is presented as the desktop. Digits select dock entries. Clipboard and capture use the supervised island when available,
//! and with `winKey: "windows"` in `shell-state.json` Helios never touches the key.
//!
//! A low-level keyboard hook on a thread of its own sees the key. Its callback only updates a small state machine and,
//! on a lone tap, swallows the real Win release and posts to its thread, which then injects a harmless key followed
//! by the Win release (a key between Win's press and release is what keeps Start closed) and tells the shell. The
//! callback never waits on anything, so typing is never delayed and Windows has no reason to drop the hook.

use serde::{Deserialize, Serialize};

/// What a lone Win tap does, stored as `winKey` in `shell-state.json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WinKeyMode {
    /// Always the Windows Start menu.
    Windows,
    /// Workspace overview while Explorer's taskbar is hidden; Start otherwise.
    WhenTaskbarHidden,
    #[default]
    Desktop,
    /// Always workspace overview.
    Always,
}

impl WinKeyMode {
    pub fn is_desktop(&self) -> bool {
        *self == Self::Desktop
    }
}

pub const VK_LWIN: u32 = 0x5B;
pub const VK_RWIN: u32 = 0x5C;

/// What the hook should do with one key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Let it through.
    Pass,
    /// A lone Win tap ended: swallow this release, keep Start closed and open the workspace overview.
    Tap,
}

/// Tracks whether the Win key went down and up with nothing else in between.
#[derive(Debug, Default)]
pub struct TapDetector {
    win_down: Option<u32>,
    chorded: bool,
    /// Other keys that are down right now, so Shift held before Win makes Win+Shift a chord even when no repeat of
    /// Shift arrives while Win is down.
    held: Vec<u32>,
}

impl TapDetector {
    /// Feeds one physical key event. Injected input (including Helios's own) never reaches this.
    pub fn key(&mut self, vk: u32, down: bool) -> Verdict {
        let is_win = vk == VK_LWIN || vk == VK_RWIN;
        match (is_win, down) {
            (true, true) => {
                match self.win_down {
                    None => {
                        self.win_down = Some(vk);
                        self.chorded = !self.held.is_empty();
                    }
                    // The other Win key going down while one is held is a chord.
                    Some(held) if held != vk => self.chorded = true,
                    // Auto-repeat of a held Win is not a new press.
                    Some(_) => {}
                }
                Verdict::Pass
            }
            (true, false) => {
                let lone = self.win_down == Some(vk) && !self.chorded;
                // Releasing either Win key ends the gesture; a held other Win key makes it a chord.
                let other_win_held = self.win_down.is_some_and(|held| held != vk);
                self.win_down = None;
                self.chorded = false;
                if lone && !other_win_held { Verdict::Tap } else { Verdict::Pass }
            }
            (false, true) => {
                if self.win_down.is_some() {
                    self.chorded = true;
                }
                if !self.held.contains(&vk) {
                    self.held.push(vk);
                }
                Verdict::Pass
            }
            (false, false) => {
                self.held.retain(|&key| key != vk);
                Verdict::Pass
            }
        }
    }

    /// Drops held keys that are no longer down. A release the hook never saw (one made on the secure desktop, for
    /// example after Ctrl+Alt+Del) would otherwise turn every later Win tap into a chord.
    pub fn forget_released(&mut self, still_down: impl Fn(u32) -> bool) {
        self.held.retain(|&key| still_down(key));
        if self.win_down.is_some_and(|vk| !still_down(vk)) {
            self.win_down = None;
            self.chorded = false;
        }
    }
}

/// Whether a tap should go to Helios right now.
static PRESENTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_presented(presented: bool) {
    PRESENTED.store(presented, std::sync::atomic::Ordering::Release);
}

fn takes_tap(mode: WinKeyMode, taskbar_visible: bool, desktop: bool) -> bool {
    match mode {
        WinKeyMode::Windows => false,
        WinKeyMode::Desktop => desktop,
        WinKeyMode::WhenTaskbarHidden => !taskbar_visible,
        WinKeyMode::Always => true,
    }
}

#[cfg(windows)]
pub use hook::start;

#[cfg(windows)]
mod hook {
    use super::{TapDetector, Verdict, WinKeyMode, takes_tap};
    use std::cell::RefCell;
    use std::io;
    use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetMessageW, HC_ACTION, IsWindowVisible, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
        MSG, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_KEYUP,
        WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    const WM_TAP: u32 = WM_APP + 0x57;

    struct HookState {
        detector: TapDetector,
        mode: WinKeyMode,
        thread: u32,
        digits: [bool; 9],
        actions: [bool; 2],
    }

    thread_local! {
        static STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
    }

    /// Starts the hook thread. Each tap sends the window that was in front, like the Quick Access hotkey does. Returns
    /// once the hook is installed, or the reason it could not be.
    pub fn start(mode: WinKeyMode, taps: futures::channel::mpsc::UnboundedSender<(isize, usize)>) -> io::Result<()> {
        if mode == WinKeyMode::Windows {
            return Ok(());
        }
        let (installed, outcome) = std::sync::mpsc::sync_channel::<io::Result<()>>(1);
        std::thread::Builder::new().name("helios-shell-winkey".into()).spawn(move || {
            // SAFETY: the hook, its callback and the message loop all live on this thread.
            unsafe {
                STATE.with(|cell| {
                    *cell.borrow_mut() = Some(HookState {
                        detector: TapDetector::default(),
                        mode,
                        digits: [false; 9],
                        actions: [false; 2],
                        thread: GetCurrentThreadId(),
                    })
                });
                let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
                let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(callback), module, 0) {
                    Ok(hook) => {
                        let _ = installed.send(Ok(()));
                        hook
                    }
                    Err(error) => {
                        let _ = installed.send(Err(error.into()));
                        return;
                    }
                };
                let mut message = MSG::default();
                while GetMessageW(&mut message, None, 0, 0).as_bool() {
                    if message.message == WM_TAP {
                        let foreground = GetForegroundWindow().0 as isize;
                        if message.lParam.0 != 0 {
                            send(&[(0xFF, false), (0xFF, true)]);
                            if message.lParam.0 > 0 {
                                let _ = taps.unbounded_send((foreground, message.lParam.0 as usize));
                            }
                            continue;
                        }
                        // A key between Win's press and release keeps Start closed; then release Win as the user did.
                        send(&[(0xFF, false), (0xFF, true), (message.wParam.0 as u16, true)]);
                        let _ = taps.unbounded_send((foreground, 0));
                    }
                }
                let _ = UnhookWindowsHookEx(hook);
            }
        })?;
        outcome.recv().unwrap_or_else(|_| Err(io::Error::other("the Win key hook thread ended before installing")))
    }

    unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 && lparam.0 != 0 {
            // SAFETY: Windows passes a KBDLLHOOKSTRUCT for keyboard hooks.
            let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let injected = event.flags.0 & LLKHF_INJECTED.0 != 0;
            let message = wparam.0 as u32;
            let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
            let up = message == WM_KEYUP || message == WM_SYSKEYUP;
            if !injected && (down || up) {
                let swallow = STATE.with(|cell| {
                    let mut state = cell.borrow_mut();
                    let state = state.as_mut()?;
                    if down {
                        // SAFETY: reads the asynchronous key state, which already reflects every earlier event.
                        let held = |vk: u32| unsafe { GetAsyncKeyState(vk as i32) } < 0;
                        state.detector.forget_released(held);
                        let win_held = state.detector.win_down.is_some();
                        for (flag, vk) in
                            state.actions.iter_mut().zip([0x56, 0x53]).chain(state.digits.iter_mut().zip(0x31..))
                        {
                            // A swallowed key may look released to GetAsyncKeyState on repeat.
                            if *flag && (vk != event.vkCode || !win_held) && !held(vk) {
                                *flag = false;
                            }
                        }
                    }
                    // Taking the tap swallows Win's release and sends it again afterwards; when the window in front is
                    // elevated, Windows silently drops that input and Win would stay held, so Start keeps the tap there.
                    let plain_win = state.detector.win_down.is_some() && state.detector.held.is_empty();
                    let workspace = state.detector.win_down.is_some()
                        && matches!(state.detector.held.as_slice(), [0x11 | 0xA2 | 0xA3]);
                    let shift_win = state.detector.win_down.is_some()
                        && matches!(state.detector.held.as_slice(), [0x10 | 0xA0 | 0xA1]);
                    let verdict = state.detector.key(event.vkCode, down);
                    if matches!(event.vkCode, 0x56 | 0x53) {
                        let index = usize::from(event.vkCode == 0x53);
                        if state.actions[index] {
                            state.actions[index] = down;
                            return Some(());
                        }
                        if down
                            && (if index == 0 { plain_win } else { shift_win })
                            && owns_keys(state.mode)
                            && crate::win32::input_reaches(unsafe { GetForegroundWindow() })
                            && crate::pixelperch::post_action(index + 1)
                        {
                            state.actions[index] = true;
                            unsafe {
                                let _ = PostThreadMessageW(state.thread, WM_TAP, WPARAM(0), LPARAM(-1));
                            }
                            return Some(());
                        }
                    }
                    if (0x31..=0x39).contains(&event.vkCode) {
                        let index = (event.vkCode - 0x31) as usize;
                        if state.digits[index] {
                            state.digits[index] = down;
                            return Some(());
                        }
                        if down
                            && (plain_win || workspace)
                            && owns_keys(state.mode)
                            && crate::win32::input_reaches(unsafe { GetForegroundWindow() })
                        {
                            unsafe {
                                PostThreadMessageW(
                                    state.thread,
                                    WM_TAP,
                                    WPARAM(0),
                                    LPARAM(index as isize + if workspace { 10 } else { 1 }),
                                )
                                .ok()?;
                            }
                            state.digits[index] = true;
                            return Some(());
                        }
                    }
                    if verdict != Verdict::Tap
                        || !owns_keys(state.mode)
                        // SAFETY: reads the foreground window handle.
                        || !crate::win32::input_reaches(unsafe { GetForegroundWindow() })
                    {
                        return None;
                    }
                    // SAFETY: posting to this same thread's queue; handled after the callback returns.
                    unsafe {
                        PostThreadMessageW(state.thread, WM_TAP, WPARAM(event.vkCode as usize), LPARAM(0)).ok()?;
                    }
                    Some(())
                });
                if swallow.is_some() {
                    return LRESULT(1);
                }
            }
        }
        // SAFETY: passes every other event on unchanged.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    fn owns_keys(mode: WinKeyMode) -> bool {
        takes_tap(
            mode,
            mode == WinKeyMode::WhenTaskbarHidden && taskbar_visible(),
            super::PRESENTED.load(std::sync::atomic::Ordering::Acquire),
        )
    }

    fn taskbar_visible() -> bool {
        // SAFETY: a window lookup and a visibility query.
        crate::tray::explorer_tray().is_some_and(|bar| unsafe { IsWindowVisible(bar).as_bool() })
    }

    fn send(keys: &[(u16, bool)]) {
        let inputs: Vec<INPUT> = keys
            .iter()
            .map(|&(vk, up)| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: 0,
                        dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            })
            .collect();
        // SAFETY: a well-formed INPUT array.
        unsafe {
            SendInput(&inputs, size_of::<INPUT>() as i32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lone_tap_is_a_tap() {
        let mut keys = TapDetector::default();
        assert_eq!(keys.key(VK_LWIN, true), Verdict::Pass);
        assert_eq!(keys.key(VK_LWIN, true), Verdict::Pass, "auto-repeat");
        assert_eq!(keys.key(VK_LWIN, false), Verdict::Tap);
    }

    #[test]
    fn any_chord_goes_to_windows() {
        let mut keys = TapDetector::default();
        keys.key(VK_LWIN, true);
        keys.key(0x4C, true); // L: Win+L locks
        keys.key(0x4C, false);
        assert_eq!(keys.key(VK_LWIN, false), Verdict::Pass);
        // And the next lone tap is a tap again.
        keys.key(VK_RWIN, true);
        assert_eq!(keys.key(VK_RWIN, false), Verdict::Tap);
    }

    #[test]
    fn a_key_held_before_win_still_counts_once_win_is_down() {
        let mut keys = TapDetector::default();
        keys.key(0x10, true); // Shift held first, then Win: Shift's repeat arrives while Win is down.
        keys.key(VK_LWIN, true);
        keys.key(0x10, true);
        assert_eq!(keys.key(VK_LWIN, false), Verdict::Pass);
    }

    #[test]
    fn a_key_held_before_win_is_a_chord_without_a_repeat() {
        let mut keys = TapDetector::default();
        keys.key(0x10, true); // Shift down, then Win down and up with no further Shift event.
        keys.key(VK_LWIN, true);
        assert_eq!(keys.key(VK_LWIN, false), Verdict::Pass);
        keys.key(0x10, false);
        keys.key(VK_LWIN, true);
        assert_eq!(keys.key(VK_LWIN, false), Verdict::Tap, "Shift is up again");
    }

    #[test]
    fn a_release_the_hook_missed_is_forgotten() {
        let mut keys = TapDetector::default();
        keys.key(0x11, true); // Ctrl's release happened on the secure desktop.
        keys.forget_released(|_| false);
        keys.key(VK_LWIN, true);
        assert_eq!(keys.key(VK_LWIN, false), Verdict::Tap);
    }

    #[test]
    fn missing_win_release_cannot_capture_an_ordinary_letter() {
        let mut keys = TapDetector::default();
        keys.key(VK_RWIN, true);
        keys.forget_released(|_| false);
        assert_eq!(keys.win_down, None);
        assert_eq!(keys.key(0x56, true), Verdict::Pass);
    }

    #[test]
    fn both_win_keys_together_are_a_chord() {
        let mut keys = TapDetector::default();
        keys.key(VK_LWIN, true);
        keys.key(VK_RWIN, true);
        assert_eq!(keys.key(VK_RWIN, false), Verdict::Pass);
        // And in the other release order.
        keys.key(VK_LWIN, true);
        keys.key(VK_RWIN, true);
        assert_eq!(keys.key(VK_LWIN, false), Verdict::Pass);
    }

    #[test]
    fn the_mode_decides_who_gets_the_tap() {
        assert!(takes_tap(WinKeyMode::default(), true, true));
        assert!(!takes_tap(WinKeyMode::default(), false, false));
        assert!(!takes_tap(WinKeyMode::Windows, false, true));
        assert!(takes_tap(WinKeyMode::WhenTaskbarHidden, false, true));
        assert!(!takes_tap(WinKeyMode::WhenTaskbarHidden, true, true), "with a taskbar, Start belongs to Windows");
        assert!(takes_tap(WinKeyMode::Always, true, true));
        assert_eq!(serde_json::to_string(&WinKeyMode::WhenTaskbarHidden).unwrap(), "\"whenTaskbarHidden\"");
    }
}
