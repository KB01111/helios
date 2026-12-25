//! Low-level Alt+Tab input. The hook thread owns the physical key sequence; GPUI owns the picker.

use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};

use futures::channel::mpsc::UnboundedSender;
use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Threading::{GetCurrentThreadId, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_LMENU, VK_LWIN, VK_MENU, VK_RETURN, VK_RIGHT,
    VK_RMENU, VK_RWIN, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetMessageW, HC_ACTION, IsWindow, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN,
    LLKHF_INJECTED, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};
use windows::core::{BOOL, HRESULT, HSTRING, s, w};

#[derive(Clone, Copy)]
pub enum Gesture {
    Start { origin: isize, backward: bool },
    Step { backward: bool },
    Close,
    Commit,
    Cancel,
}

pub struct Gate {
    pub enabled: AtomicBool,
    pub active: AtomicU64,
    pub latest: AtomicU64,
    pub picker: isize,
    gaming_claim: HSTRING,
    xbox_active: Option<unsafe extern "system" fn() -> BOOL>,
}

impl Gate {
    pub fn new(picker: isize, sid: &str) -> Self {
        Self {
            enabled: AtomicBool::new(false),
            active: AtomicU64::new(0),
            latest: AtomicU64::new(0),
            picker,
            gaming_claim: HSTRING::from(format!(r"Local\HeliosGamingSwitcher-{sid}")),
            xbox_active: xbox_query(),
        }
    }

    pub fn owns_input(&self) -> bool {
        self.enabled.load(SeqCst) && self.desktop_has_priority()
    }

    pub fn desktop_has_priority(&self) -> bool {
        // WinUI keeps this object open for Gaming Mode even if its own picker setting is disabled. Neither
        // process inherits it, and GPUI never keeps a handle alive, so closing/crashing the hub releases it.
        // SAFETY: the name is NUL-terminated; every successful open is closed before returning.
        unsafe {
            match OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, &self.gaming_claim) {
                Ok(handle) => {
                    let _ = CloseHandle(handle);
                    false
                }
                Err(error) => {
                    error.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
                        && !self.xbox_active.is_some_and(|query| query().as_bool())
                }
            }
        }
    }

    pub fn abandon(&self, id: u64) {
        let _ = self.active.compare_exchange(id, 0, SeqCst, SeqCst);
    }
}

fn xbox_query() -> Option<unsafe extern "system" fn() -> BOOL> {
    // Same optional Windows export as WinUI's XboxMode. Keep the system module loaded for the process lifetime.
    // SAFETY: the DLL is searched in System32 only; the symbol's ABI matches the WinUI declaration.
    unsafe {
        let module =
            LoadLibraryExW(w!("api-ms-win-gaming-experience-l1-1-0.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        GetProcAddress(module, s!("IsGamingFullScreenExperienceActive")).map(|symbol| {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn() -> BOOL>(symbol)
        })
    }
}

struct Keyboard {
    gate: Arc<Gate>,
    events: UnboundedSender<(u64, Gesture)>,
    consumed: HashSet<u16>,
}

impl Keyboard {
    fn key(&mut self, vk: u16, pressed: bool, alt: bool) -> bool {
        if !pressed && self.consumed.remove(&vk) {
            return true;
        }
        let active = self.gate.active.load(SeqCst);
        if active == 0 {
            if pressed && self.consumed.contains(&vk) {
                // The held-key autorepeat of a key the gesture already swallowed (Enter after a commit, Escape,
                // Tab) isn't a fresh gesture and must not reach the newly selected app.
                return true;
            }
            if !pressed || vk != VK_TAB.0 || !alt || [VK_CONTROL, VK_LWIN, VK_RWIN].into_iter().any(down) {
                return false;
            }
            if !self.gate.owns_input() {
                return false;
            }
            // SAFETY: reads the current foreground and checks the HWND of the prepared picker.
            let origin = unsafe { GetForegroundWindow() };
            if origin.is_invalid()
                || !unsafe { IsWindow(Some(HWND(self.gate.picker as *mut _))) }.as_bool()
                || crate::switcher::fullscreen(origin)
                || !crate::win32::input_reaches(origin)
                || !crate::win32::has_switch_target(origin)
            {
                return false;
            }
            let id = self.gate.latest.fetch_add(1, SeqCst) + 1;
            self.gate.active.store(id, SeqCst);
            return self.send(id, Gesture::Start { origin: origin.0 as isize, backward: down(VK_SHIFT) }, Some(vk));
        }
        if !self.gate.owns_input() {
            return self.send(active, Gesture::Cancel, None);
        }
        match (VIRTUAL_KEY(vk), pressed) {
            (VK_LMENU, false) if !down(VK_RMENU) => self.send(active, Gesture::Commit, None),
            (VK_RMENU, false) if !down(VK_LMENU) => self.send(active, Gesture::Commit, None),
            (VK_MENU, false) => self.send(active, Gesture::Commit, None),
            (VK_TAB, true) if alt && !down(VK_CONTROL) => {
                self.send(active, Gesture::Step { backward: down(VK_SHIFT) }, Some(vk))
            }
            (VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN, true) if alt && !down(VK_CONTROL) => {
                self.send(active, Gesture::Step { backward: matches!(VIRTUAL_KEY(vk), VK_LEFT | VK_UP) }, Some(vk))
            }
            (VK_DELETE, true) if alt && !down(VK_CONTROL) => {
                if self.consumed.contains(&vk) {
                    true
                } else {
                    self.send(active, Gesture::Close, Some(vk))
                }
            }
            (VK_RETURN, true) => self.send(active, Gesture::Commit, Some(vk)),
            (VK_ESCAPE, true) => self.send(active, Gesture::Cancel, Some(vk)),
            _ => false,
        }
    }

    fn send(&mut self, id: u64, event: Gesture, consume: Option<u16>) -> bool {
        if matches!(event, Gesture::Cancel | Gesture::Commit) {
            self.gate.abandon(id);
        }
        if self.events.unbounded_send((id, event)).is_err() {
            self.gate.abandon(id);
            return false;
        }
        if let Some(vk) = consume {
            self.consumed.insert(vk);
        }
        consume.is_some()
    }
}

thread_local! {
    static KEYBOARD: RefCell<Option<Keyboard>> = const { RefCell::new(None) };
}

const WM_MISSED_ALT_RELEASE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 41;

pub struct Hook(u32);

impl Hook {
    pub fn queue_missed_release(&self, id: u64) -> bool {
        // SAFETY: integer-only private message to the hook thread's queue.
        unsafe { PostThreadMessageW(self.0, WM_MISSED_ALT_RELEASE, WPARAM(id as usize), LPARAM(0)).is_ok() }
    }

    pub fn start(gate: Arc<Gate>, events: UnboundedSender<(u64, Gesture)>) -> io::Result<Self> {
        let (ready, result) = std::sync::mpsc::sync_channel::<io::Result<u32>>(1);
        std::thread::Builder::new().name("helios-desktop-alt-tab".into()).spawn(move || {
            // SAFETY: the queue, hook and message loop live on this thread.
            unsafe {
                let mut message = MSG::default();
                let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
                let module = GetModuleHandleW(None).ok().map(|module| HINSTANCE(module.0));
                let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(callback), module, 0) {
                    Ok(hook) => hook,
                    Err(error) => {
                        let _ = ready.send(Err(error.into()));
                        return;
                    }
                };
                KEYBOARD.set(Some(Keyboard { gate, events, consumed: HashSet::new() }));
                if ready.send(Ok(GetCurrentThreadId())).is_ok() {
                    while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                        if message.message == WM_MISSED_ALT_RELEASE {
                            let id = message.wParam.0 as u64;
                            // Serialize the synthesis on the same thread that
                            // queues physical steps/commits. A GPUI timer must
                            // never overtake a pending keyboard step.
                            KEYBOARD.with_borrow_mut(|state| {
                                if let Some(keyboard) = state.as_mut()
                                    && let Some(release) = crate::switcher_layout::take_missed_release(
                                        &keyboard.gate.active,
                                        id,
                                        down(VK_MENU),
                                        || keyboard.gate.owns_input(),
                                    )
                                {
                                    use crate::switcher_layout::MissedRelease;
                                    let gesture = match release {
                                        MissedRelease::Commit => Gesture::Commit,
                                        MissedRelease::Cancel => Gesture::Cancel,
                                    };
                                    // The matching token is already consumed. The same producer
                                    // preserves ordering with queued physical key events.
                                    let _ = keyboard.events.unbounded_send((id, gesture));
                                }
                            });
                        }
                    }
                }
                let _ = UnhookWindowsHookEx(hook);
            }
        })?;
        result.recv().map_err(io::Error::other)?.map(Self)
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the thread published this ID after creating its queue.
        unsafe {
            let _ = PostThreadMessageW(self.0, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn callback(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && data.0 != 0 {
        // SAFETY: this keyboard-hook message carries a valid KBDLLHOOKSTRUCT until the callback returns.
        let key = unsafe { &*(data.0 as *const KBDLLHOOKSTRUCT) };
        let pressed = matches!(message.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let released = matches!(message.0 as u32, WM_KEYUP | WM_SYSKEYUP);
        if key.flags.0 & LLKHF_INJECTED.0 == 0
            && (pressed || released)
            && KEYBOARD.with_borrow_mut(|state| {
                state
                    .as_mut()
                    .is_some_and(|state| state.key(key.vkCode as u16, pressed, key.flags.0 & LLKHF_ALTDOWN.0 != 0))
            })
        {
            return LRESULT(1);
        }
    }
    // SAFETY: forward the original message untouched.
    unsafe { CallNextHookEx(None, code, message, data) }
}

pub fn down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: reads an asynchronous key state. In the hook, callers only query other keys.
    (unsafe { GetAsyncKeyState(i32::from(key.0)) }) < 0
}

fn input(key: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                ..Default::default()
            },
        },
    }
}

pub fn suppress_alt_menu() {
    if down(VK_MENU) {
        // SAFETY: a harmless key pair, sent outside the hook.
        unsafe {
            SendInput(&[input(VIRTUAL_KEY(0xFF), false), input(VIRTUAL_KEY(0xFF), true)], size_of::<INPUT>() as i32);
        }
    }
}

pub fn replay_tab(backward: bool) {
    let add_alt = !down(VK_MENU);
    let add_shift = backward && !down(VK_SHIFT);
    let mut keys = Vec::with_capacity(6);
    if add_alt {
        keys.push(input(VK_LMENU, false));
    }
    if add_shift {
        keys.push(input(VK_SHIFT, false));
    }
    keys.extend([input(VK_TAB, false), input(VK_TAB, true)]);
    if add_shift {
        keys.push(input(VK_SHIFT, true));
    }
    if add_alt {
        keys.push(input(VK_LMENU, true));
    }
    // SAFETY: well-formed key pairs; injected input is passed through by both Helios hooks.
    unsafe {
        SendInput(&keys, size_of::<INPUT>() as i32);
    }
}
