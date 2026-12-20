//! The notification area ("system tray") while Explorer's taskbar is hidden.
//!
//! Apps add, change and remove their tray icons with `Shell_NotifyIcon`, which sends a `WM_COPYDATA` (`dwData` 1) to
//! the first top-level `Shell_TrayWnd` it finds. While Explorer's taskbar is hidden (the Helios takeover, the hub's
//! Helios mode, Xbox mode), Helios registers a hidden, topmost `Shell_TrayWnd` of its own so it is found first. It
//! reads every message and then forwards it, unchanged, to Explorer's tray, and answers the app with Explorer's own
//! result. Explorer therefore keeps the complete set of icons, Return to Windows shows them as they are, and a Helios
//! crash loses nothing: apps simply find Explorer's window again. App bar messages (`dwData` 0), icon-rectangle
//! queries (`dwData` 3), `WM_COMMAND` and every `WM_USER`+ message are forwarded the same way.
//!
//! Engaging re-broadcasts `TaskbarCreated`, which every app answers by adding its icons again (they reach Helios
//! first). Clicks are delivered the way Explorer delivers them: the icon's callback message with the mouse messages
//! and, for apps on version 3 or 4 of the protocol, `NIN_SELECT` and `WM_CONTEXTMENU` (version 4 also gets the anchor
//! point). Helios allows the app to take the foreground first, so its menu or window opens in front.
//!
//! The window carries the `HeliosTrayHost` property, and every place in Helios that looks for Explorer's taskbar
//! (the shell, `helios-guard`, the hub) skips windows that have it.
//!
//! The pure rules (message parsing, the icon model, the click messages, the Windows "show in taskbar" setting) are at
//! the top and covered by tests; the window and its thread are in `imp`.

use std::sync::Arc;

/// The window property that marks the Helios tray window.
pub const PROPERTY: &str = "HeliosTrayHost";

const SIGNATURE: u32 = 0x3475_3423;
/// `SHELLTRAYDATA`: the signature and the `NIM_*` message come before the icon data.
const NID: usize = 8;
/// Offsets inside the 32-bit `NOTIFYICONDATAW` that the shell sends on every platform.
const HWND_AT: usize = 4;
const ID_AT: usize = 8;
const FLAGS_AT: usize = 12;
const CALLBACK_AT: usize = 16;
const ICON_AT: usize = 20;
const TIP_AT: usize = 24;
const TIP_CHARS: usize = 128;
const STATE_AT: usize = 280;
const STATE_MASK_AT: usize = 284;
const VERSION_AT: usize = 800;
const GUID_AT: usize = 936;

pub const NIM_ADD: u32 = 0;
pub const NIM_MODIFY: u32 = 1;
pub const NIM_DELETE: u32 = 2;
pub const NIM_SETVERSION: u32 = 4;

pub const NIF_MESSAGE: u32 = 0x01;
pub const NIF_ICON: u32 = 0x02;
pub const NIF_TIP: u32 = 0x04;
pub const NIF_STATE: u32 = 0x08;
pub const NIF_GUID: u32 = 0x20;

pub const NIS_HIDDEN: u32 = 0x01;

const WM_CONTEXTMENU: u32 = 0x007B;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
/// `NIN_SELECT` (`WM_USER`).
const NIN_SELECT: u32 = 0x0400;
/// `NIN_KEYSELECT` (`NIN_SELECT | NINF_KEY`): the icon was chosen with Enter or Space.
const NIN_KEYSELECT: u32 = 0x0401;

/// One `Shell_NotifyIcon` call, as the shell sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMessage {
    /// `NIM_*`.
    pub message: u32,
    /// The app window that gets the callback messages (a 32-bit handle value).
    pub hwnd: u32,
    pub id: u32,
    pub flags: u32,
    pub callback: u32,
    /// The icon handle (a 32-bit handle value), valid while the app waits for the answer.
    pub icon: u32,
    pub tip: String,
    pub state: u32,
    pub state_mask: u32,
    /// `uVersion` for `NIM_SETVERSION` (it shares the field with the balloon timeout).
    pub version: u32,
    pub guid: u128,
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn wide_at(bytes: &[u8], at: usize, chars: usize) -> String {
    let Some(raw) = bytes.get(at..(at + chars * 2).min(bytes.len())) else { return String::new() };
    let units: Vec<u16> =
        raw.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).take_while(|&unit| unit != 0).collect();
    String::from_utf16_lossy(&units)
}

/// A `GUID` as Windows lays it out (three little-endian fields, then eight bytes), as `GUID::from_u128` reads it.
fn guid_at(bytes: &[u8], at: usize) -> Option<u128> {
    let raw = bytes.get(at..at + 16)?;
    let data1 = u32::from_le_bytes(raw[0..4].try_into().ok()?);
    let data2 = u16::from_le_bytes(raw[4..6].try_into().ok()?);
    let data3 = u16::from_le_bytes(raw[6..8].try_into().ok()?);
    let data4 = u64::from_be_bytes(raw[8..16].try_into().ok()?);
    Some((u128::from(data1) << 96) | (u128::from(data2) << 80) | (u128::from(data3) << 64) | u128::from(data4))
}

/// Reads a `SHELLTRAYDATA` block (`WM_COPYDATA`, `dwData` 1). `None` for anything else or a block too short to
/// hold the fixed fields; fields past the end of a short block read as empty.
pub fn parse(bytes: &[u8]) -> Option<TrayMessage> {
    if u32_at(bytes, 0)? != SIGNATURE {
        return None;
    }
    let message = u32_at(bytes, 4)?;
    let nid = bytes.get(NID..)?;
    Some(TrayMessage {
        message,
        hwnd: u32_at(nid, HWND_AT)?,
        id: u32_at(nid, ID_AT)?,
        flags: u32_at(nid, FLAGS_AT)?,
        callback: u32_at(nid, CALLBACK_AT)?,
        icon: u32_at(nid, ICON_AT)?,
        tip: wide_at(nid, TIP_AT, TIP_CHARS),
        state: u32_at(nid, STATE_AT).unwrap_or(0),
        state_mask: u32_at(nid, STATE_MASK_AT).unwrap_or(0),
        version: u32_at(nid, VERSION_AT).unwrap_or(0),
        guid: guid_at(nid, GUID_AT).unwrap_or(0),
    })
}

/// How an icon is identified: by its GUID when the app uses one (`NIF_GUID`), else by window and id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TrayKey {
    Guid(u128),
    Window(u32, u32),
}

impl TrayMessage {
    pub fn key(&self) -> TrayKey {
        if self.flags & NIF_GUID != 0 && self.guid != 0 {
            TrayKey::Guid(self.guid)
        } else {
            TrayKey::Window(self.hwnd, self.id)
        }
    }
}

/// An icon's pixels: straight-alpha BGRA, as the shell's other icons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayIcon {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// One icon in the notification area.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayItem {
    pub key: TrayKey,
    pub hwnd: u32,
    pub id: u32,
    pub callback: u32,
    pub version: u32,
    pub tip: String,
    pub icon: Option<Arc<TrayIcon>>,
    pub hidden: bool,
    /// The process that owns `hwnd`, allowed to take the foreground when the icon is clicked.
    pub process: u32,
    /// That process's executable, for the Windows "show in taskbar" setting.
    pub exe: Option<String>,
    /// Windows shows this icon on the taskbar rather than in the overflow (Settings > Personalization > Taskbar).
    pub promoted: bool,
}

impl TrayItem {
    /// What a screen reader and the tooltip call the icon: its tip, else the app's file name.
    pub fn label(&self) -> String {
        let tip = self.tip.trim();
        if !tip.is_empty() {
            return tip.lines().next().unwrap_or(tip).to_string();
        }
        self.exe
            .as_deref()
            .and_then(|exe| std::path::Path::new(exe).file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Notification icon".into())
    }
}

/// The icons Helios knows, in the order they were added (like Explorer).
#[derive(Debug, Default)]
pub struct TrayModel {
    items: Vec<TrayItem>,
}

impl TrayModel {
    // Explorer may already hold an icon when our TaskbarCreated broadcast repopulates Helios.
    fn should_collect(&self, message: &TrayMessage, answer: Option<bool>) -> bool {
        message.message != NIM_ADD
            || match answer {
                Some(true) => true,
                Some(false) => !self.items.iter().any(|item| item.key == message.key()),
                None => false,
            }
    }

    pub fn items(&self) -> &[TrayItem] {
        &self.items
    }

    /// Applies one message. `icon` is the decoded `hIcon` when the message carries `NIF_ICON` (`None` when the handle
    /// was null or unreadable); `process` and `exe` identify the window's owner for a new icon. A `NIM_MODIFY` for an
    /// icon Helios never saw adds it (it was added before Helios was listening). Returns whether anything changed.
    pub fn apply(
        &mut self,
        message: &TrayMessage,
        icon: Option<TrayIcon>,
        process: u32,
        exe: Option<String>,
        promoted: bool,
    ) -> bool {
        let key = message.key();
        let index = self.items.iter().position(|item| item.key == key);
        match message.message {
            NIM_ADD | NIM_MODIFY => {
                let index_was_new = index.is_none();
                let index = match index {
                    Some(index) => index,
                    None => {
                        self.items.push(TrayItem {
                            key,
                            hwnd: message.hwnd,
                            id: message.id,
                            callback: 0,
                            version: 0,
                            tip: String::new(),
                            icon: None,
                            hidden: false,
                            process,
                            exe: exe.clone(),
                            promoted,
                        });
                        self.items.len() - 1
                    }
                };
                let item = &mut self.items[index];
                let before = item.clone();
                // GUIDs survive an application restart. The callback address, ID and
                // protocol belong to the registration, not to the persistent GUID.
                if message.message == NIM_ADD {
                    item.id = message.id;
                    item.version = 0;
                    item.callback = 0;
                    item.hidden = false;
                } else if process != 0 && item.process != process {
                    // A GUID modify replaces only fields named in its flags.
                    item.id = message.id;
                    item.version = 0;
                }
                if message.hwnd != 0 {
                    if process != 0 && (item.hwnd != message.hwnd || item.process != process) {
                        // Another window took over the icon (an app restarted and kept its GUID): it is the owner now.
                        item.process = process;
                        item.exe = exe;
                        item.promoted = promoted;
                    }
                    item.hwnd = message.hwnd;
                }
                if message.flags & NIF_MESSAGE != 0 {
                    item.callback = message.callback;
                }
                if message.flags & NIF_TIP != 0 {
                    item.tip = message.tip.clone();
                }
                if message.flags & NIF_STATE != 0 {
                    let state = u32::from(item.hidden) * NIS_HIDDEN;
                    let state = (state & !message.state_mask) | (message.state & message.state_mask);
                    item.hidden = state & NIS_HIDDEN != 0;
                }
                if message.flags & NIF_ICON != 0 {
                    match icon {
                        Some(icon) if item.icon.as_deref() != Some(&icon) => item.icon = Some(Arc::new(icon)),
                        Some(_) => {}
                        None => item.icon = None,
                    }
                }
                index_was_new || *item != before
            }
            NIM_DELETE => index.map(|index| self.items.remove(index)).is_some(),
            NIM_SETVERSION => match index {
                Some(index) if self.items[index].version != message.version => {
                    self.items[index].version = message.version;
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// Drops icons whose window is gone (the app exited without removing them, as Explorer does on hover).
    pub fn retain_live(&mut self, alive: impl Fn(u32) -> bool) -> bool {
        let before = self.items.len();
        self.items.retain(|item| alive(item.hwnd));
        self.items.len() != before
    }

    /// Re-reads the "show in taskbar" setting for every icon. Returns whether any changed.
    pub fn set_promoted(&mut self, promoted: impl Fn(Option<&str>) -> bool) -> bool {
        let mut changed = false;
        for item in &mut self.items {
            let now = promoted(item.exe.as_deref());
            changed |= now != item.promoted;
            item.promoted = now;
        }
        changed
    }

    pub fn clear(&mut self) -> bool {
        let had = !self.items.is_empty();
        self.items.clear();
        had
    }
}

/// How the person used an icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    Left,
    Right,
    Double,
    /// Chosen with Enter or Space.
    Key,
    /// The pointer moved onto it (some apps refresh their tip then).
    Hover,
}

/// The callback messages (`wParam`, `lParam`) Explorer sends for `click`, for an app on protocol `version`, with
/// the anchor point `(x, y)` in screen pixels.
pub fn callback_messages(version: u32, id: u32, click: Click, x: i32, y: i32) -> Vec<(usize, isize)> {
    let events: &[u32] = match (click, version >= 3) {
        (Click::Left, true) => &[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT],
        (Click::Left, false) => &[WM_LBUTTONDOWN, WM_LBUTTONUP],
        (Click::Right, true) => &[WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU],
        (Click::Right, false) => &[WM_RBUTTONDOWN, WM_RBUTTONUP],
        (Click::Double, _) => &[WM_LBUTTONDBLCLK, WM_LBUTTONUP],
        (Click::Key, true) => &[NIN_KEYSELECT],
        (Click::Key, false) => &[WM_LBUTTONDOWN, WM_LBUTTONUP],
        (Click::Hover, _) => &[WM_MOUSEMOVE],
    };
    events
        .iter()
        .map(|&event| {
            if version >= 4 {
                let anchor = ((y as u16 as usize) << 16) | (x as u16 as usize);
                (anchor, (((id & 0xFFFF) << 16) | event) as i32 as isize)
            } else {
                (id as usize, event as isize)
            }
        })
        .collect()
}

/// Windows 11 keeps one `HKCU\Control Panel\NotifyIconSettings` entry per app icon: its executable (whose leading
/// known-folder GUID, such as `{6D809377-…}\App\app.exe`, stands for that folder) and whether the person chose to
/// show it on the taskbar (`IsPromoted`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PromotedTable {
    /// Lower-case executable paths and their setting.
    entries: Vec<(String, bool)>,
}

impl PromotedTable {
    /// `raw`: each entry's `ExecutablePath` and `IsPromoted`. `known_folder` resolves a `{GUID}` to its path.
    pub fn new(raw: impl IntoIterator<Item = (String, bool)>, known_folder: impl Fn(&str) -> Option<String>) -> Self {
        let entries = raw
            .into_iter()
            .map(|(path, promoted)| (resolve_known_folder(&path, &known_folder).to_lowercase(), promoted))
            .collect();
        Self { entries }
    }

    /// Whether the icons of `exe` show on the taskbar. Unknown apps stay in the overflow, as Windows does by default.
    pub fn promoted(&self, exe: Option<&str>) -> bool {
        let Some(exe) = exe else { return false };
        let exe = exe.to_lowercase();
        self.entries.iter().any(|(path, promoted)| *promoted && *path == exe)
    }
}

/// Replaces a leading `{GUID}` with the known folder it names.
pub fn resolve_known_folder(path: &str, known_folder: impl Fn(&str) -> Option<String>) -> String {
    if path.starts_with('{')
        && let Some(end) = path.find('}')
        && let Some(folder) = known_folder(&path[..=end])
    {
        return format!("{}{}", folder.trim_end_matches('\\'), &path[end + 1..]);
    }
    path.to_string()
}

/// The icons the bar shows, then the ones the overflow holds; hidden icons are in neither.
pub fn split(items: &[TrayItem]) -> (Vec<&TrayItem>, Vec<&TrayItem>) {
    items.iter().filter(|item| !item.hidden).partition(|item| item.promoted)
}

/// What the tray thread tells the shell.
#[derive(Debug, Clone, Default)]
pub struct TraySnapshot {
    /// Helios is the tray (Explorer's taskbar is hidden).
    pub engaged: bool,
    pub items: Vec<TrayItem>,
}

/// When the Helios tray takes over, stored as `trayIcons` in `shell-state.json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrayMode {
    /// While Explorer's taskbar is hidden.
    #[default]
    WhenTaskbarHidden,
    /// Never: tray icons stay with Explorer (reachable through *Taskbar and tray icons*).
    Off,
}

/// Engage when the taskbar has been hidden this long, so a flicker during an Explorer restart does not count.
pub const ENGAGE_AFTER_MS: u64 = 1_000;
/// Let go when the taskbar has been visible this long: longer than the 60 s *Taskbar and tray icons* peek.
pub const RELEASE_AFTER_MS: u64 = 75_000;

/// Whether the tray should be engaged, given how long Explorer's taskbar has been hidden or visible.
pub fn should_engage(mode: TrayMode, engaged: bool, hidden_for_ms: Option<u64>, visible_for_ms: Option<u64>) -> bool {
    match mode {
        TrayMode::Off => false,
        TrayMode::WhenTaskbarHidden => {
            if engaged {
                visible_for_ms.is_none_or(|ms| ms < RELEASE_AFTER_MS)
            } else {
                hidden_for_ms.is_some_and(|ms| ms >= ENGAGE_AFTER_MS)
            }
        }
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};
    use std::time::Instant;

    use futures::channel::mpsc::UnboundedSender;
    use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject,
        GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
    };
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
        RegOpenKeyExW,
    };
    use windows::Win32::UI::Shell::{KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
        DispatchMessageW, FindWindowExW, GetCursorPos, GetIconInfo, GetMessageW, GetPropW, GetWindowThreadProcessId,
        HICON, HWND_BROADCAST, HWND_TOPMOST, ICONINFO, InSendMessage, IsWindow, IsWindowVisible, KillTimer, MSG,
        MSGFLT_ALLOW, PostMessageW, RegisterClassW, RegisterWindowMessageW, SMTO_ABORTIFHUNG, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SendMessageTimeoutW, SendNotifyMessageW, SetPropW, SetTimer, SetWindowPos,
        TranslateMessage, WM_APP, WM_COMMAND, WM_COPYDATA, WM_TIMER, WM_USER, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    use windows::core::{GUID, HSTRING, PCWSTR, PWSTR, w};

    use super::{
        Click, PromotedTable, TrayIcon, TrayItem, TrayMode, TrayModel, TraySnapshot, callback_messages, parse,
        should_engage,
    };

    /// The tray thread's message-only control window, for mode changes from the shell.
    static CONTROL: AtomicIsize = AtomicIsize::new(0);
    static MODE: AtomicU8 = AtomicU8::new(0);
    const WM_MODE: u32 = WM_APP + 0x31;

    const TIMER_TICK: usize = 1;
    const TIMER_FLUSH: usize = 2;
    const TIMER_REBROADCAST: usize = 3;
    const TICK_MS: u32 = 1_000;
    const FLUSH_MS: u32 = 150;
    /// After Explorer restarts, it broadcasts `TaskbarCreated` while it is (again) the first `Shell_TrayWnd`; Helios
    /// takes the top back and broadcasts once more after this, so the re-added icons reach it.
    const REBROADCAST_MS: u32 = 1_500;
    /// At most one broadcast of Helios's own in this long, if the top keeps changing hands.
    const MIN_BROADCAST_GAP_MS: u128 = 10_000;
    /// A forwarded message waits at most this long for Explorer.
    const FORWARD_TIMEOUT_MS: u32 = 2_000;
    /// Re-read the "show in taskbar" setting at most this often.
    const PROMOTED_EVERY_MS: u128 = 5_000;

    /// `MODE` values: 0 when the taskbar is hidden, 1 off, 2 always (`HELIOS_SHELL_TRAY=always`, for checks on a PC
    /// whose taskbar stays visible).
    fn forced() -> bool {
        MODE.load(Ordering::Relaxed) == 2
    }

    fn mode_from(value: u8) -> TrayMode {
        if value == 1 { TrayMode::Off } else { TrayMode::WhenTaskbarHidden }
    }

    /// Changes when the tray engages; the thread applies it at once.
    pub fn set_mode(mode: TrayMode) {
        if forced() {
            return;
        }
        MODE.store(if mode == TrayMode::Off { 1 } else { 0 }, Ordering::Relaxed);
        let control = CONTROL.load(Ordering::Relaxed);
        if control != 0 {
            // SAFETY: posting to the tray thread's own window.
            unsafe {
                let _ = PostMessageW(Some(HWND(control as *mut c_void)), WM_MODE, WPARAM(0), LPARAM(0));
            }
        }
    }

    struct Host {
        snapshots: UnboundedSender<TraySnapshot>,
        window: Option<HWND>,
        model: TrayModel,
        hidden_since: Option<Instant>,
        visible_since: Option<Instant>,
        last_broadcast: Option<Instant>,
        flush_pending: bool,
        promoted: PromotedTable,
        promoted_read: Option<Instant>,
        owners: HashMap<u32, (u32, Option<String>)>,
        taskbar_created: u32,
    }

    thread_local! {
        static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    }

    fn with_host<T>(work: impl FnOnce(&mut Host) -> T) -> Option<T> {
        HOST.with(|host| host.try_borrow_mut().ok().and_then(|mut host| host.as_mut().map(work)))
    }

    fn property() -> HSTRING {
        HSTRING::from(super::PROPERTY)
    }

    /// Whether `window` is the Helios tray window (any Helios process's).
    pub fn is_helios_tray(window: HWND) -> bool {
        // SAFETY: reads a window property; any window handle is acceptable.
        unsafe { !GetPropW(window, &property()).is_invalid() }
    }

    /// Explorer's primary taskbar window, skipping the Helios tray window.
    pub fn explorer_tray() -> Option<HWND> {
        let mut after: Option<HWND> = None;
        for _ in 0..16 {
            // SAFETY: a class-name lookup among top-level windows.
            let next = unsafe { FindWindowExW(None, after, w!("Shell_TrayWnd"), PCWSTR::null()) }.ok()?;
            if next.is_invalid() {
                return None;
            }
            if !is_helios_tray(next) {
                return Some(next);
            }
            after = Some(next);
        }
        None
    }

    fn handle(value: u32) -> isize {
        // LongToHandle: 32-bit handle values are sign-extended.
        value as i32 as isize
    }

    /// Delivers `click` on `item` to its app, as Explorer would. `at` is the anchor in screen pixels: the icon's
    /// corner for the keyboard, otherwise (`None`) the pointer.
    pub fn activate(item: &TrayItem, click: Click, at: Option<(i32, i32)>) -> bool {
        if item.callback == 0 || item.process == 0 {
            return false;
        }
        let mut point = at.map(|(x, y)| POINT { x, y }).unwrap_or_default();
        // SAFETY: plain cursor and foreground-permission calls, then notifications to the app's own window.
        unsafe {
            if at.is_none() {
                let _ = GetCursorPos(&mut point);
            }
            let window = HWND(handle(item.hwnd) as *mut c_void);
            let mut pid = 0;
            if GetWindowThreadProcessId(window, Some(&mut pid)) == 0 || pid != item.process {
                return false;
            }
            if click != Click::Hover && item.process != 0 {
                let _ = AllowSetForegroundWindow(item.process);
            }
            let retry_until = std::time::Instant::now() + std::time::Duration::from_millis(20);
            for (wparam, lparam) in callback_messages(item.version, item.id, click, point.x, point.y) {
                loop {
                    match PostMessageW(Some(window), item.callback, WPARAM(wparam), LPARAM(lparam)) {
                        Ok(()) => break,
                        Err(error)
                            if error.code() == windows::Win32::Foundation::ERROR_NOT_ENOUGH_QUOTA.to_hresult()
                                && std::time::Instant::now() < retry_until =>
                        {
                            // Retry on the posted-message queue so button-up cannot overtake button-down.
                            std::thread::sleep(std::time::Duration::from_millis(2));
                        }
                        Err(_) => return false,
                    }
                }
            }
        }
        true
    }

    pub struct TrayThread {
        _thread: std::thread::JoinHandle<()>,
    }

    /// Starts the tray thread. It engages and lets go on its own, following Explorer's taskbar and `mode`, and sends
    /// a snapshot after each change (coalesced, at most every 150 ms).
    pub fn start(mode: TrayMode, snapshots: UnboundedSender<TraySnapshot>) -> std::io::Result<TrayThread> {
        let always = std::env::var("HELIOS_SHELL_TRAY").is_ok_and(|value| value == "always");
        MODE.store(
            if always {
                2
            } else if mode == TrayMode::Off {
                1
            } else {
                0
            },
            Ordering::Relaxed,
        );
        let thread = std::thread::Builder::new().name("helios-shell-tray".into()).spawn(move || run(snapshots))?;
        Ok(TrayThread { _thread: thread })
    }

    const CLASS: PCWSTR = w!("Shell_TrayWnd");
    const CONTROL_CLASS: PCWSTR = w!("HeliosTrayControl");

    fn run(snapshots: UnboundedSender<TraySnapshot>) {
        // SAFETY: registers this thread's window classes and runs its message loop; every window is created and
        // destroyed on this thread.
        unsafe {
            let Ok(module) = GetModuleHandleW(None) else { return };
            let instance = HINSTANCE(module.0);
            for class in [CLASS, CONTROL_CLASS] {
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: class,
                    ..Default::default()
                };
                RegisterClassW(&class);
            }
            // A hidden top-level control window (not message-only: the timers and mode changes come here).
            let Ok(control) = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CONTROL_CLASS,
                w!("Helios tray"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            ) else {
                return;
            };
            CONTROL.store(control.0 as isize, Ordering::Relaxed);
            HOST.with(|host| {
                *host.borrow_mut() = Some(Host {
                    snapshots,
                    window: None,
                    model: TrayModel::default(),
                    hidden_since: None,
                    visible_since: None,
                    last_broadcast: None,
                    flush_pending: false,
                    promoted: PromotedTable::default(),
                    promoted_read: None,
                    owners: HashMap::new(),
                    taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                })
            });
            SetTimer(Some(control), TIMER_TICK, TICK_MS, None);
            tick();
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    fn control() -> HWND {
        HWND(CONTROL.load(Ordering::Relaxed) as *mut c_void)
    }

    /// Once a second: follow Explorer's taskbar, stay the first `Shell_TrayWnd`, and drop icons of exited apps.
    fn tick() {
        let explorer = explorer_tray();
        // SAFETY: a visibility query on Explorer's window.
        let taskbar_visible = explorer.is_some_and(|bar| unsafe { IsWindowVisible(bar).as_bool() });
        let mode = mode_from(MODE.load(Ordering::Relaxed));
        let now = Instant::now();
        let (engage, release) = with_host(|host| {
            if taskbar_visible {
                host.hidden_since = None;
                host.visible_since.get_or_insert(now);
            } else {
                host.visible_since = None;
                host.hidden_since.get_or_insert(now);
            }
            let ms = |since: Option<Instant>| since.map(|at| now.duration_since(at).as_millis() as u64);
            let engaged = host.window.is_some();
            let wanted = forced() || should_engage(mode, engaged, ms(host.hidden_since), ms(host.visible_since));
            (wanted && !engaged, !wanted && engaged)
        })
        .unwrap_or((false, false));
        if release {
            disengage();
        } else if engage {
            engage_tray();
        }
        let Some(window) = with_host(|host| host.window).flatten() else { return };
        // Explorer can take the top back (it re-asserts its taskbar now and then): take it again and ask the apps
        // to add their icons once more, so none that changed meanwhile are missed.
        // SAFETY: a class-name lookup and a z-order change of our own window.
        let first = unsafe { FindWindowExW(None, None, CLASS, PCWSTR::null()) }.ok();
        if first != Some(window) {
            raise(window);
            schedule(TIMER_REBROADCAST, REBROADCAST_MS);
        }
        let changed = with_host(|host| {
            // SAFETY: validity checks on app window handles.
            let mut changed =
                host.model.retain_live(|hwnd| unsafe { IsWindow(Some(HWND(handle(hwnd) as *mut c_void))).as_bool() });
            if host.promoted_read.is_none_or(|at| at.elapsed().as_millis() >= PROMOTED_EVERY_MS) {
                host.promoted = read_promoted();
                host.promoted_read = Some(Instant::now());
                let table = host.promoted.clone();
                changed |= host.model.set_promoted(|exe| table.promoted(exe));
            }
            changed
        })
        .unwrap_or(false);
        if changed {
            changed_now();
        }
    }

    fn raise(window: HWND) {
        // SAFETY: z-order change of our own hidden window.
        unsafe {
            let _ = SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    fn schedule(id: usize, ms: u32) {
        // SAFETY: a timer on the tray thread's own control window.
        unsafe {
            SetTimer(Some(control()), id, ms, None);
        }
    }

    fn kill(id: usize) {
        // SAFETY: as above.
        unsafe {
            let _ = KillTimer(Some(control()), id);
        }
    }

    fn engage_tray() {
        // SAFETY: creates our hidden tray window on this thread and marks it; it is destroyed in `disengage`.
        let window = unsafe {
            let Ok(module) = GetModuleHandleW(None) else { return };
            let Ok(window) = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                CLASS,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(HINSTANCE(module.0)),
                None,
            ) else {
                eprintln!("helios-gpui-shell: the tray window could not be created");
                return;
            };
            let _ = SetPropW(window, &property(), Some(HANDLE(std::ptr::dangling_mut::<c_void>())));
            // Apps at a lower integrity level (sandboxed ones) can reach Explorer's tray; they can reach this one too.
            let _ = ChangeWindowMessageFilterEx(window, WM_COPYDATA, MSGFLT_ALLOW, None);
            window
        };
        raise(window);
        with_host(|host| {
            host.window = Some(window);
            host.promoted_read = None;
        });
        eprintln!("helios-gpui-shell: tray engaged (Explorer's taskbar is hidden)");
        broadcast();
        changed_now();
    }

    fn disengage() {
        let window = with_host(|host| {
            host.model.clear();
            host.window.take()
        })
        .flatten();
        if let Some(window) = window {
            // SAFETY: destroys our own window on its thread. Apps find Explorer's tray again, which kept every icon.
            unsafe {
                let _ = DestroyWindow(window);
            }
            eprintln!("helios-gpui-shell: tray released");
        }
        changed_now();
    }

    /// Asks every app to add its icons again (`TaskbarCreated`), as Explorer does after it starts.
    fn broadcast() {
        let message = with_host(|host| {
            host.last_broadcast = Some(Instant::now());
            host.taskbar_created
        })
        .unwrap_or(0);
        if message != 0 {
            // SAFETY: a non-blocking broadcast of a registered message.
            unsafe {
                let _ = SendNotifyMessageW(HWND_BROADCAST, message, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Something changed: send a snapshot soon, coalescing bursts (animated icons).
    fn changed_now() {
        let start = with_host(|host| !std::mem::replace(&mut host.flush_pending, true)).unwrap_or(false);
        if start {
            schedule(TIMER_FLUSH, FLUSH_MS);
        }
    }

    fn flush() {
        kill(TIMER_FLUSH);
        with_host(|host| {
            host.flush_pending = false;
            let snapshot = TraySnapshot { engaged: host.window.is_some(), items: host.model.items().to_vec() };
            if forced() {
                let labels: Vec<String> = snapshot
                    .items
                    .iter()
                    .map(|item| {
                        let size = item.icon.as_deref().map(|icon| (icon.width, icon.height));
                        format!(
                            "{} v{} {:?}{}",
                            item.label(),
                            item.version,
                            size,
                            if item.promoted { " *" } else { "" }
                        )
                    })
                    .collect();
                eprintln!("helios-gpui-shell: tray {} icons: {}", labels.len(), labels.join(" | "));
            }
            let _ = host.snapshots.unbounded_send(snapshot);
        });
    }

    fn owner(hwnd: u32) -> (u32, Option<String>) {
        let mut pid = 0u32;
        // SAFETY: reads the owning process id of an app window.
        unsafe { GetWindowThreadProcessId(HWND(handle(hwnd) as *mut c_void), Some(&mut pid)) };
        // Windows reuses window handles: the cached owner counts only while the same process still owns the window.
        if let Some(known) = with_host(|host| host.owners.get(&hwnd).cloned()).flatten()
            && known.0 == pid
        {
            return known;
        }
        let exe = (pid != 0).then(|| crate::win32::process_identity(pid).map(|(path, _)| path)).flatten();
        let found = (pid, exe);
        with_host(|host| {
            if host.owners.len() > 512 {
                host.owners.clear();
            }
            host.owners.insert(hwnd, found.clone());
        });
        found
    }

    fn on_tray_data(bytes: &[u8], answer: Option<bool>) {
        let Some(message) = parse(bytes) else { return };
        if !with_host(|host| host.model.should_collect(&message, answer)).unwrap_or(false) {
            return;
        }
        let icon = (message.flags & super::NIF_ICON != 0 && message.icon != 0)
            .then(|| icon_pixels(HICON(handle(message.icon) as *mut c_void)))
            .flatten();
        let adds = matches!(message.message, super::NIM_ADD | super::NIM_MODIFY);
        let (process, exe) = if adds { owner(message.hwnd) } else { (0, None) };
        let changed = with_host(|host| {
            let promoted = host.promoted.promoted(exe.as_deref());
            host.model.apply(&message, icon, process, exe, promoted)
        })
        .unwrap_or(false);
        if changed {
            changed_now();
        }
    }

    /// Sends `message` on to Explorer's tray and returns its answer; `None` when there is no Explorer.
    fn forward(message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        let explorer = explorer_tray()?;
        // SAFETY: forwards the message as it arrived. A sent `WM_COPYDATA` points at a copy the system made for this
        // thread, which it copies again for Explorer.
        unsafe {
            if InSendMessage().as_bool() || message == WM_COPYDATA {
                let mut result = 0usize;
                let sent = SendMessageTimeoutW(
                    explorer,
                    message,
                    wparam,
                    lparam,
                    SMTO_ABORTIFHUNG,
                    FORWARD_TIMEOUT_MS,
                    Some(&mut result),
                );
                (sent.0 != 0).then_some(LRESULT(result as isize))
            } else {
                PostMessageW(Some(explorer), message, wparam, lparam).ok().map(|()| LRESULT(0))
            }
        }
    }

    unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if window == control() {
            match message {
                WM_TIMER if wparam.0 == TIMER_TICK => tick(),
                WM_TIMER if wparam.0 == TIMER_FLUSH => flush(),
                WM_TIMER if wparam.0 == TIMER_REBROADCAST => {
                    kill(TIMER_REBROADCAST);
                    let due = with_host(|host| {
                        host.window.is_some()
                            && host.last_broadcast.is_none_or(|at| at.elapsed().as_millis() >= MIN_BROADCAST_GAP_MS)
                    });
                    if due == Some(true) {
                        broadcast();
                    }
                }
                WM_MODE => tick(),
                // SAFETY: default handling for everything else.
                _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
            }
            return LRESULT(0);
        }
        let taskbar_created = with_host(|host| host.taskbar_created).unwrap_or(0);
        if message == WM_COPYDATA && lparam.0 != 0 {
            // SAFETY: for a sent WM_COPYDATA, lParam is a COPYDATASTRUCT the system copied into this process, valid
            // for the duration of the call, and lpData points at cbData bytes.
            let (kind, bytes) = unsafe {
                let data = &*(lparam.0 as *const COPYDATASTRUCT);
                let bytes = if data.lpData.is_null() || data.cbData == 0 {
                    &[][..]
                } else {
                    std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize)
                };
                (data.dwData, bytes)
            };
            let result = forward(message, wparam, lparam);
            if kind == 1 {
                on_tray_data(bytes, result.map(|r| r.0 != 0));
            }
            // Explorer answers the app, so `Shell_NotifyIcon` returns exactly what it would without Helios. Without an
            // Explorer tray to answer (it is restarting) that is a failure, as it would be without Helios: the app
            // adds its icon again on Explorer's `TaskbarCreated`, so the icon is not left only in Helios' copy.
            return result.unwrap_or(LRESULT(0));
        }
        if message != 0 && message == taskbar_created {
            // Explorer restarted (or Helios itself broadcast): be the first tray again, then ask the apps once more.
            let own = with_host(|host| host.last_broadcast.is_some_and(|at| at.elapsed().as_millis() < 2_000));
            if own != Some(true) {
                raise(window);
                schedule(TIMER_REBROADCAST, REBROADCAST_MS);
            }
            return LRESULT(0);
        }
        // Commands and private messages sent to the taskbar go on to Explorer. Registered messages (0xC000 and up)
        // are broadcasts that Explorer receives itself, so forwarding them would deliver them twice.
        if (message == WM_COMMAND || (WM_USER..0xC000).contains(&message))
            && let Some(result) = forward(message, wparam, lparam)
        {
            return result;
        }
        // SAFETY: default handling for everything else.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    /// The settings Windows keeps for each tray app, read from the registry.
    fn read_promoted() -> PromotedTable {
        let mut raw = Vec::new();
        // SAFETY: registry reads into buffers sized for them; the key is closed before returning.
        unsafe {
            let mut key = HKEY::default();
            if RegOpenKeyExW(HKEY_CURRENT_USER, w!(r"Control Panel\NotifyIconSettings"), Some(0), KEY_READ, &mut key)
                .is_err()
            {
                return PromotedTable::default();
            }
            for index in 0..1024u32 {
                let mut name = [0u16; 64];
                let mut length = name.len() as u32;
                if RegEnumKeyExW(key, index, Some(PWSTR(name.as_mut_ptr())), &mut length, None, None, None, None)
                    .is_err()
                {
                    break;
                }
                let child = PCWSTR(name.as_ptr());
                let mut path = [0u16; 1024];
                let mut size = (path.len() * 2) as u32;
                if RegGetValueW(
                    key,
                    child,
                    w!("ExecutablePath"),
                    RRF_RT_REG_SZ,
                    None,
                    Some(path.as_mut_ptr().cast()),
                    Some(&mut size),
                )
                .is_err()
                {
                    continue;
                }
                let chars = (size as usize / 2).min(path.len());
                let path = String::from_utf16_lossy(&path[..chars]).trim_end_matches('\0').to_string();
                let mut promoted = 0u32;
                let mut size = 4u32;
                let _ = RegGetValueW(
                    key,
                    child,
                    w!("IsPromoted"),
                    RRF_RT_REG_DWORD,
                    None,
                    Some((&mut promoted as *mut u32).cast()),
                    Some(&mut size),
                );
                raw.push((path, promoted != 0));
            }
            let _ = RegCloseKey(key);
        }
        PromotedTable::new(raw, known_folder)
    }

    fn known_folder(braced: &str) -> Option<String> {
        let id = GUID::try_from(braced.trim_start_matches('{').trim_end_matches('}')).ok()?;
        // SAFETY: the returned string is freed with CoTaskMemFree.
        unsafe {
            let path = SHGetKnownFolderPath(&id, KNOWN_FOLDER_FLAG(0), None).ok()?;
            let text = path.to_string().ok();
            windows::Win32::System::Com::CoTaskMemFree(Some(path.0 as *const c_void));
            text
        }
    }

    fn bitmap_pixels(bitmap: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
        // SAFETY: reads a bitmap we own into a buffer sized for it.
        unsafe {
            let mut info = BITMAP::default();
            if GetObjectW(HGDIOBJ(bitmap.0), size_of::<BITMAP>() as i32, Some((&mut info as *mut BITMAP).cast())) == 0 {
                return None;
            }
            let (width, height) = (info.bmWidth.unsigned_abs(), info.bmHeight.unsigned_abs());
            if width == 0 || height == 0 || width > 256 || height > 512 {
                return None;
            }
            let mut header = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bgra = vec![0u8; (width * height * 4) as usize];
            let dc = CreateCompatibleDC(None);
            let lines = GetDIBits(dc, bitmap, 0, height, Some(bgra.as_mut_ptr().cast()), &mut header, DIB_RGB_COLORS);
            let _ = DeleteDC(dc);
            (lines == height as i32).then_some((width, height, bgra))
        }
    }

    /// Reads an icon handle (another process's, valid while its sender waits) into straight-alpha BGRA.
    fn icon_pixels(icon: HICON) -> Option<TrayIcon> {
        let mut info = ICONINFO::default();
        // SAFETY: GetIconInfo gives us copies of the icon's bitmaps, which we delete.
        unsafe { GetIconInfo(icon, &mut info).ok()? };
        let color = (!info.hbmColor.is_invalid()).then(|| bitmap_pixels(info.hbmColor)).flatten();
        let mask = (!info.hbmMask.is_invalid()).then(|| bitmap_pixels(info.hbmMask)).flatten();
        // SAFETY: the bitmaps GetIconInfo created for us.
        unsafe {
            if !info.hbmColor.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
            }
            if !info.hbmMask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
            }
        }
        match (color, mask) {
            (Some((width, height, mut bgra)), mask) => {
                if bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
                    // No alpha channel: the AND mask says which pixels are transparent.
                    let opaque = |index: usize| match &mask {
                        Some((mw, mh, bits)) if *mw == width && *mh >= height => bits[index * 4] == 0,
                        _ => true,
                    };
                    for (index, pixel) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        pixel[3] = if opaque(index) { 0xFF } else { 0 };
                    }
                }
                Some(TrayIcon { width, height, bgra })
            }
            // A monochrome icon: the mask's top half is AND, its bottom half XOR.
            (None, Some((width, double, bits))) if double >= 2 => {
                let height = double / 2;
                let half = (width * height * 4) as usize;
                let mut bgra = vec![0u8; half];
                for (index, pixel) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let and = bits[index * 4] != 0;
                    let xor = bits[half + index * 4] != 0;
                    let value = if xor { 0xFF } else { 0 };
                    *pixel = if and && !xor { [0, 0, 0, 0] } else { [value, value, value, 0xFF] };
                }
                Some(TrayIcon { width, height, bgra })
            }
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn test_icon_pixels(icon: HICON) -> Option<TrayIcon> {
        icon_pixels(icon)
    }

    #[cfg(test)]
    pub(super) fn test_dispatch(bytes: &[u8]) -> Option<super::TrayItem> {
        HOST.with(|host| {
            let (snapshots, _) = futures::channel::mpsc::unbounded();
            *host.borrow_mut() = Some(Host {
                snapshots,
                window: None,
                model: TrayModel::default(),
                hidden_since: None,
                visible_since: None,
                last_broadcast: None,
                flush_pending: true,
                promoted: PromotedTable::default(),
                promoted_read: None,
                owners: HashMap::new(),
                taskbar_created: 0,
            });
        });
        on_tray_data(bytes, Some(true));
        let item = with_host(|host| host.model.items().first().cloned()).flatten();
        HOST.with(|host| *host.borrow_mut() = None);
        item
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a `SHELLTRAYDATA` block the way shell32 does.
    pub(super) fn block(message: u32, hwnd: u32, id: u32, flags: u32, tip: &str) -> Vec<u8> {
        let mut bytes = vec![0u8; NID + 956];
        bytes[0..4].copy_from_slice(&SIGNATURE.to_le_bytes());
        bytes[4..8].copy_from_slice(&message.to_le_bytes());
        let nid = &mut bytes[NID..];
        nid[0..4].copy_from_slice(&956u32.to_le_bytes());
        nid[HWND_AT..HWND_AT + 4].copy_from_slice(&hwnd.to_le_bytes());
        nid[ID_AT..ID_AT + 4].copy_from_slice(&id.to_le_bytes());
        nid[FLAGS_AT..FLAGS_AT + 4].copy_from_slice(&flags.to_le_bytes());
        nid[CALLBACK_AT..CALLBACK_AT + 4].copy_from_slice(&0x8001u32.to_le_bytes());
        for (index, unit) in tip.encode_utf16().enumerate() {
            nid[TIP_AT + index * 2..TIP_AT + index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn shell_tray_data_is_read_at_the_shell_offsets() {
        let mut bytes = block(NIM_ADD, 0x0001_2345, 7, NIF_MESSAGE | NIF_TIP | NIF_GUID, "Discord");
        let guid = [0x78, 0x56, 0x34, 0x12, 0x34, 0x12, 0x78, 0x56, 1, 2, 3, 4, 5, 6, 7, 8];
        bytes[NID + GUID_AT..NID + GUID_AT + 16].copy_from_slice(&guid);
        bytes[NID + VERSION_AT..NID + VERSION_AT + 4].copy_from_slice(&4u32.to_le_bytes());
        let message = parse(&bytes).unwrap();
        assert_eq!(message.message, NIM_ADD);
        assert_eq!((message.hwnd, message.id, message.callback), (0x0001_2345, 7, 0x8001));
        assert_eq!(message.tip, "Discord");
        assert_eq!(message.version, 4);
        assert_eq!(message.guid, 0x1234_5678_1234_5678_0102_0304_0506_0708);
        assert_eq!(message.key(), TrayKey::Guid(0x1234_5678_1234_5678_0102_0304_0506_0708));
    }

    #[test]
    fn native_callbacks_reach_the_application_queue_in_order() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::w;
        // SAFETY: private invisible window, read only its test messages.
        unsafe {
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("tray fixture"),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let raw = h.0 as u32;
            let mut item = TrayItem {
                key: TrayKey::Window(raw, 1),
                hwnd: raw,
                id: 1,
                callback: WM_APP + 88,
                version: 4,
                tip: String::new(),
                icon: None,
                hidden: false,
                process: std::process::id(),
                exe: None,
                promoted: false,
            };
            let read = || {
                let mut m = MSG::default();
                PeekMessageW(&mut m, Some(h), WM_APP + 88, WM_APP + 88, PM_REMOVE)
                    .as_bool()
                    .then_some((m.wParam.0, m.lParam.0))
            };
            for version in [0, 3, 4] {
                item.version = version;
                for click in [Click::Left, Click::Right] {
                    assert!(activate(&item, click, Some((-50, 24))));
                    for expected in callback_messages(version, 1, click, -50, 24) {
                        assert_eq!(read(), Some(expected));
                    }
                    assert_eq!(read(), None);
                }
            }
            item.process += 1;
            assert!(!activate(&item, Click::Left, None));
            assert_eq!(read(), None);
            DestroyWindow(h).unwrap();
        }
    }

    #[test]
    fn other_blocks_and_short_blocks_are_refused_or_read_safely() {
        assert_eq!(parse(&[0u8; 4]), None, "too short");
        let mut wrong = block(NIM_ADD, 1, 1, 0, "");
        wrong[0] = 0;
        assert_eq!(parse(&wrong), None, "not a tray block");
        // An old app's block ends after the tip: the later fields read as empty.
        let short = &block(NIM_MODIFY, 9, 1, NIF_TIP, "Old app")[..NID + 280];
        let message = parse(short).unwrap();
        assert_eq!(message.tip, "Old app");
        assert_eq!((message.state, message.version, message.guid), (0, 0, 0));
        assert_eq!(message.key(), TrayKey::Window(9, 1));
    }

    fn message(kind: u32, flags: u32, tip: &str) -> TrayMessage {
        parse(&block(kind, 42, 1, flags, tip)).unwrap()
    }

    fn icon(shade: u8) -> TrayIcon {
        TrayIcon { width: 1, height: 1, bgra: vec![shade, shade, shade, 255] }
    }

    #[test]
    fn rejected_readds_fill_only_missing_tray_keys() {
        for flags in [NIF_MESSAGE, NIF_MESSAGE | NIF_GUID] {
            let mut model = TrayModel::default();
            let mut add = message(NIM_ADD, flags, "App");
            add.guid = 9;
            assert!(!model.should_collect(&add, None));
            assert!(model.should_collect(&add, Some(false)));
            assert!(model.apply(&add, None, 5, None, false));
            assert!(!model.should_collect(&add, Some(false)));
            assert!(model.should_collect(&add, Some(true)));
        }
    }

    #[test]
    fn the_model_follows_add_modify_hide_and_delete() {
        let mut model = TrayModel::default();
        assert!(model.apply(
            &message(NIM_ADD, NIF_MESSAGE | NIF_TIP | NIF_ICON, "Steam"),
            Some(icon(1)),
            5,
            None,
            false
        ));
        assert_eq!(model.items().len(), 1);
        assert_eq!(model.items()[0].label(), "Steam");
        assert_eq!(model.items()[0].callback, 0x8001);
        assert!(!model.apply(&message(NIM_MODIFY, NIF_ICON, ""), Some(icon(1)), 5, None, false), "same pixels");
        assert!(model.apply(&message(NIM_MODIFY, NIF_ICON, ""), Some(icon(2)), 5, None, false), "new pixels");
        let mut hide = message(NIM_MODIFY, NIF_STATE, "");
        (hide.state, hide.state_mask) = (NIS_HIDDEN, NIS_HIDDEN);
        assert!(model.apply(&hide, None, 5, None, false));
        assert!(model.items()[0].hidden);
        assert_eq!(split(model.items()), (vec![], vec![]), "hidden icons are in neither place");
        let mut version = message(NIM_SETVERSION, 0, "");
        version.version = 4;
        assert!(model.apply(&version, None, 5, None, false));
        assert_eq!(model.items()[0].version, 4);
        assert!(model.apply(&message(NIM_DELETE, 0, ""), None, 0, None, false));
        assert!(model.items().is_empty());
        assert!(!model.apply(&message(NIM_DELETE, 0, ""), None, 0, None, false), "already gone");
    }

    #[test]
    fn a_modify_for_an_unknown_icon_adds_it_and_dead_windows_are_dropped() {
        let mut model = TrayModel::default();
        assert!(model.apply(&message(NIM_MODIFY, NIF_TIP, "Added before Helios"), None, 5, None, false));
        assert_eq!(model.items().len(), 1);
        assert!(!model.retain_live(|_| true));
        assert!(model.retain_live(|hwnd| hwnd != 42));
        assert!(model.items().is_empty());
    }

    #[test]
    fn promoted_icons_go_on_the_bar_and_the_rest_in_the_overflow() {
        let table = PromotedTable::new(
            [
                (r"{F38BF404-1D43-42F2-9305-67DE0B28FC23}\explorer.exe".to_string(), true),
                (r"C:\Apps\Steam\steam.exe".to_string(), false),
            ],
            |id| (id == "{F38BF404-1D43-42F2-9305-67DE0B28FC23}").then(|| r"C:\Windows".to_string()),
        );
        assert!(table.promoted(Some(r"c:\windows\EXPLORER.exe")));
        assert!(!table.promoted(Some(r"C:\Apps\Steam\steam.exe")), "turned off in Settings");
        assert!(!table.promoted(Some(r"C:\New\new.exe")), "unknown apps start in the overflow");
        assert!(!table.promoted(None));

        let mut model = TrayModel::default();
        model.apply(&message(NIM_ADD, NIF_TIP, "Explorer"), None, 1, Some(r"C:\Windows\explorer.exe".into()), false);
        assert!(model.set_promoted(|exe| table.promoted(exe)));
        let (bar, overflow) = split(model.items());
        assert_eq!((bar.len(), overflow.len()), (1, 0));
    }

    #[test]
    fn known_folders_are_resolved_only_at_the_start() {
        let resolve = |id: &str| (id == "{X}").then(|| r"C:\Program Files\".to_string());
        assert_eq!(resolve_known_folder(r"{X}\App\app.exe", resolve), r"C:\Program Files\App\app.exe");
        assert_eq!(resolve_known_folder(r"{Y}\app.exe", resolve), r"{Y}\app.exe");
        assert_eq!(resolve_known_folder(r"C:\app.exe", resolve), r"C:\app.exe");
    }

    #[test]
    fn clicks_follow_the_protocol_version() {
        // Version 0–2: wParam is the id, lParam the mouse message.
        assert_eq!(callback_messages(0, 7, Click::Left, 10, 20), vec![(7, 0x201), (7, 0x202)]);
        assert_eq!(callback_messages(3, 7, Click::Right, 0, 0), vec![(7, 0x204), (7, 0x205), (7, 0x7B)]);
        // Version 4: wParam is the anchor, lParam the message with the id in the high word.
        let v4 = callback_messages(4, 7, Click::Left, 100, 30);
        assert_eq!(v4[0], ((30 << 16) | 100, (7 << 16) | 0x201));
        assert_eq!(v4[2].1, (7 << 16) | 0x400, "NIN_SELECT after the click");
        assert_eq!(callback_messages(4, 1, Click::Double, -1, 0)[0].0 & 0xFFFF, 0xFFFF, "negative x keeps 16 bits");
        // Enter or Space: NIN_KEYSELECT, anchored where the caller says (the icon).
        assert_eq!(callback_messages(4, 7, Click::Key, 100, 30), vec![((30 << 16) | 100, (7 << 16) | 0x401)]);
        assert_eq!(callback_messages(3, 7, Click::Key, 0, 0), vec![(7, 0x401)]);
        assert_eq!(callback_messages(0, 7, Click::Key, 0, 0), vec![(7, 0x201), (7, 0x202)], "older apps get a click");
    }

    #[test]
    fn guid_modify_preserves_unspecified_callback_and_visibility_on_owner_change() {
        let mut model = TrayModel::default();
        let mut add = message(NIM_ADD, NIF_GUID | NIF_MESSAGE | NIF_STATE, "");
        add.guid = 9;
        add.callback = 0x401;
        add.state = NIS_HIDDEN;
        add.state_mask = NIS_HIDDEN;
        model.apply(&add, None, 5, None, false);
        let mut tip = add;
        tip.message = NIM_MODIFY;
        tip.flags = NIF_GUID | NIF_TIP;
        tip.hwnd = 43;
        tip.callback = 0;
        model.apply(&tip, None, 6, None, false);
        let item = &model.items()[0];
        assert_eq!((item.process, item.hwnd, item.callback, item.hidden), (6, 43, 0x401, true));
    }

    #[test]
    fn a_guid_icon_taken_over_by_another_window_gets_its_owner() {
        let mut model = TrayModel::default();
        let mut add = message(NIM_ADD, NIF_MESSAGE | NIF_GUID, "App");
        add.guid = 9;
        assert!(model.apply(&add, None, 5, Some("old.exe".into()), false));
        // The app restarted: same GUID, a new window in a new process.
        let mut again = add.clone();
        let mut version = add.clone();
        version.message = NIM_SETVERSION;
        version.version = 4;
        assert!(model.apply(&version, None, 5, None, false));
        again.id = 81;
        again.hwnd = 43;
        assert!(model.apply(&again, None, 6, Some("new.exe".into()), true));
        let item = &model.items()[0];
        assert_eq!((item.id, item.version), (81, 0));
        assert_eq!((model.items().len(), item.hwnd, item.process), (1, 43, 6));
        assert_eq!((item.exe.as_deref(), item.promoted), (Some("new.exe"), true));
        // An ordinary update from the same window keeps the owner.
        let mut tip = again.clone();
        tip.message = NIM_MODIFY;
        tip.flags = NIF_GUID | NIF_TIP;
        model.apply(&tip, None, 0, None, false);
        assert_eq!((model.items()[0].process, model.items()[0].promoted), (6, true));
        // Windows can recycle the numeric handle too.
        assert!(model.apply(&again, None, 7, Some("replacement.exe".into()), false));
        let owner = &model.items()[0];
        assert_eq!((owner.process, owner.exe.as_deref(), owner.promoted), (7, Some("replacement.exe"), false));
    }

    #[test]
    fn the_tray_engages_after_a_second_hidden_and_lets_go_after_the_peek() {
        let auto = TrayMode::WhenTaskbarHidden;
        assert!(!should_engage(auto, false, Some(500), None), "a flicker");
        assert!(should_engage(auto, false, Some(1_000), None));
        assert!(should_engage(auto, true, None, Some(60_000)), "the tray icons peek");
        assert!(!should_engage(auto, true, None, Some(RELEASE_AFTER_MS)), "back to Windows");
        assert!(should_engage(auto, true, Some(5), None));
        assert!(!should_engage(TrayMode::Off, true, Some(10_000), None));
    }

    #[cfg(windows)]
    #[test]
    fn a_dispatched_block_carries_the_app_icon_pixels() {
        use windows::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, LoadIconW};
        // SAFETY: loads a shared stock icon (not destroyed) and copies it into an icon we own.
        let icon = unsafe { LoadIconW(None, IDI_APPLICATION).unwrap() };
        let pixels = imp::test_icon_pixels(icon).expect("stock icon reads");
        assert!(pixels.width >= 16 && pixels.bgra.len() == (pixels.width * pixels.height * 4) as usize);
        assert!(pixels.bgra.as_chunks::<4>().0.iter().any(|p| p[3] != 0), "some pixels are visible");
        let mut bytes = block(NIM_ADD, 0, 3, NIF_ICON | NIF_TIP, "Stock");
        let raw = icon.0 as isize as u32;
        bytes[NID + ICON_AT..NID + ICON_AT + 4].copy_from_slice(&raw.to_le_bytes());
        let item = imp::test_dispatch(&bytes).expect("added");
        assert_eq!(item.tip, "Stock");
        assert_eq!(item.icon.as_deref(), Some(&pixels));
    }
}
