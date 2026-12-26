//! The Win32 half of the tiling controller (`tiler.rs`): one thread that owns tiling for the session.
//!
//! - **One tiler.** It runs only while it holds `Local\HeliosTiler`, the mutex the hub's tiler takes too, so the
//!   legacy WinUI tiler and this one are never active together. While the hub holds it, this thread waits on it
//!   and starts the moment it is free (or abandoned by a hub that crashed).
//! - **Events** come from out-of-context WinEvent hooks (show, hide, destroy, cloak, minimize, foreground and the
//!   end of a user's move), delivered on this thread's message loop; nothing is injected into other processes.
//!   Display and work-area changes arrive as broadcasts to a hidden, never-shown window.
//! - **Shortcuts** are `RegisterHotKey` chords with Ctrl+Alt+Win, which Windows does not use. A chord another app
//!   already owns is left to it and reported, never taken over; Win+ chords Windows owns are never touched.
//! - **Moves** use `SetWindowPos` with `SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE`, so a hung app cannot stall the thread
//!   and focus is never stolen. Each move is checked 250 ms later.
//!
//! Hooks and hot keys exist only while tiling is on; turned off, the thread sleeps in `MsgWaitForMultipleObjects`.
//!
//! The overlay (`tile_overlay.rs`) lives on this thread too. While it glides or fades, the wait's timeout is one
//! frame; at rest it adds nothing to the wait. Window moves during a drag are watched only for the dragged window's
//! process, and only until the drag ends.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedSender;
use helios_tiling::journal;
use helios_tiling::policy::Candidate;
use helios_tiling::saved::{self, SavedLayouts};
use helios_tiling::template::Role;
use helios_tiling::{Direction, Rect, WindowId};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, LRESULT, RECT, WAIT_ABANDONED_0, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromRect, MonitorFromWindow,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId, GetCurrentThreadId, ReleaseMutex};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{ASSOCF_IS_PROTOCOL, ASSOCSTR_EXECUTABLE, AssocQueryStringW};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY,
    EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART,
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
    GetWindowPlacement, GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, MSG, MsgWaitForMultipleObjects, OBJID_WINDOW, PBT_APMRESUMEAUTOMATIC, PM_NOREMOVE,
    PM_REMOVE, PeekMessageW, PostThreadMessageW, QS_ALLINPUT, RegisterClassW, SPI_SETWORKAREA, SW_RESTORE,
    SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER,
    SetForegroundWindow, SetWindowPlacement, SetWindowPos, ShowWindowAsync, TranslateMessage, WINDOW_EX_STYLE,
    WINDOW_STYLE, WINDOWPLACEMENT, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_HOTKEY, WM_POWERBROADCAST, WM_QUIT, WM_SETTINGCHANGE, WM_USER, WNDCLASSW, WPF_RESTORETOMAXIMIZED,
    WS_CAPTION, WS_CHILD, WS_DISABLED, WS_EX_APPWINDOW, WS_EX_DLGMODALFRAME, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_THICKFRAME,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

use crate::tile_overlay::Overlay;
use crate::tiler::{Command, Desk, Display, Event, Status, Tiler};

/// The mutex both tilers take; whoever holds it tiles.
pub const MUTEX_NAME: &str = r"Local\HeliosTiler";
/// How long after a move its result is checked.
const VERIFY_AFTER: Duration = Duration::from_millis(250);
/// A window that was not ready to tile when it appeared (no title yet, styles still changing) gets one more look.
const RECHECK_AFTER: Duration = Duration::from_millis(500);
/// Display changes come in bursts; lay out once they settle.
const DISPLAYS_SETTLE: Duration = Duration::from_millis(400);
/// How long stopping waits for the posted restores to land before handing the session to the hub.
const RESTORE_SETTLE: Duration = Duration::from_millis(500);
const WAKE: u32 = WM_APP + 1;

#[path = "../../parking.rs"]
pub(crate) mod parking;

pub enum Request {
    Switch(u64, Option<String>),
    MoveWindow { window: WindowId, pid: u32, from: Option<String>, to: Option<String> },
    SwapWindows(WindowId, u32, WindowId, u32),
    TaskbarGuard(bool),
    ReleaseWindows,
    AdoptPreview(Option<String>),
    GuardDraining(bool),
    RemoveWorkspaces(Vec<String>),
    Enable,
    Stop(u64),
    Gaps(String),
    Roles(Vec<(Role, Option<String>)>),
    Command(Command),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    WorkspaceChanged,
    SwitchRejected {
        sequence: u64,
        requested: Option<String>,
        active: Option<String>,
    },
    Status(Status),
    Notice(String),
    /// The hub's tiler holds the session; this one waits for it.
    WaitingForHub(bool),
    /// Shortcuts another app already owns, as hints write them.
    ShortcutsTaken(Vec<String>),
    /// A shortcut asked for a command the Store has to prepare (a workspace template needs its apps resolved).
    Requested(Command),
    /// A request to stop tiling was handled: the windows are back, the hooks and shortcuts are gone, and the session
    /// mutex is released. Sent whether or not this session was tiling, so a caller can wait for it.
    Stopped(u64),
}

pub fn movable_window(window: WindowId, pid: u32) -> bool {
    let desk = Win32Desk { own_pid: std::process::id(), recording: None, inactive_windows: HashMap::new() };
    pid != 0
        && process_of(hwnd(window)) == pid
        && desk.candidate(window).is_some_and(|c| helios_tiling::policy::should_park(&c))
}

pub struct TilerThread {
    worker: std::thread::JoinHandle<()>,
    thread_id: u32,
    requests: Sender<Request>,
}

impl TilerThread {
    pub fn running(&self) -> bool {
        !self.worker.is_finished()
    }

    pub fn send(&self, request: Request) {
        let _ = self.try_send(request);
    }

    pub fn try_send(&self, request: Request) -> io::Result<()> {
        self.requests.send(request).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        // SAFETY: a thread message to our own thread, after its message queue was created.
        unsafe { PostThreadMessageW(self.thread_id, WAKE, WPARAM(0), LPARAM(0)) }.map_err(io::Error::other)
    }
}

impl Drop for TilerThread {
    fn drop(&mut self) {
        // SAFETY: asks our own thread to exit through its cleanup path.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// The chords, as `RegisterHotKey` takes them, with the command each runs and its label.
pub(crate) fn shortcuts() -> Vec<(u32, u32, Command, &'static str)> {
    let base = (MOD_CONTROL | MOD_ALT | MOD_WIN).0;
    let shift = base | MOD_SHIFT.0;
    let arrows = [
        (0x25, Direction::Left, "Left"),
        (0x27, Direction::Right, "Right"),
        (0x26, Direction::Up, "Up"),
        (0x28, Direction::Down, "Down"),
    ];
    let mut list = Vec::new();
    for (vk, direction, _) in arrows {
        list.push((base, vk, Command::Focus(direction), "Ctrl+Alt+Win+Arrow"));
        list.push((shift, vk, Command::Move(direction), "Ctrl+Alt+Win+Shift+Arrow"));
    }
    list.push((base, 0xBB, Command::Grow, "Ctrl+Alt+Win+="));
    list.push((base, 0xBD, Command::Shrink, "Ctrl+Alt+Win+-"));
    list.push((base, u32::from(b'F'), Command::ToggleFloat, "Ctrl+Alt+Win+F"));
    list.push((base, 0x0D, Command::Fullscreen, "Ctrl+Alt+Win+Enter"));
    list.push((base, u32::from(b'R'), Command::Retile, "Ctrl+Alt+Win+R"));
    list.push((base, u32::from(b'C'), Command::Workspace("code".into()), "Ctrl+Alt+Win+C"));
    list
}

/// The shortcut list for Quick Access and Settings.
pub const SHORTCUTS_HELP: &str = "Ctrl+Alt+Win+Arrow moves focus, add Shift to move the window, Ctrl+Alt+Win+= and - \
     resize, F floats, Enter fills the screen, R retiles and C opens the Code workspace. Drag a window onto another \
     to swap them.";

const HOTKEY_BASE: i32 = 0x5400;

thread_local! {
    static EVENTS: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
}

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.is_invalid() {
        return;
    }
    let window = hwnd.0 as usize as WindowId;
    let event = match event {
        EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED | EVENT_SYSTEM_MINIMIZEEND => Event::Shown(window),
        EVENT_OBJECT_DESTROY => Event::Gone(window),
        EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED => Event::Hidden(window),
        EVENT_SYSTEM_MINIMIZESTART => Event::Minimized(window),
        EVENT_SYSTEM_FOREGROUND => Event::Foreground(window),
        EVENT_SYSTEM_MOVESIZESTART => Event::MoveSizeStart(window),
        EVENT_OBJECT_LOCATIONCHANGE => Event::Moving(window),
        EVENT_SYSTEM_MOVESIZEEND => Event::MoveSizeEnd(window),
        _ => return,
    };
    EVENTS.with(|events| events.borrow_mut().push_back(event));
}

unsafe extern "system" fn sink_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if matches!(message, WM_DISPLAYCHANGE | WM_DPICHANGED)
        || (message == WM_POWERBROADCAST && wparam.0 as u32 == PBT_APMRESUMEAUTOMATIC)
        || (message == WM_SETTINGCHANGE && wparam.0 == SPI_SETWORKAREA.0 as usize)
    {
        EVENTS.with(|events| events.borrow_mut().push_back(Event::DisplaysChanged));
    }
    // SAFETY: default handling for a window this thread created.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn hwnd(window: WindowId) -> HWND {
    HWND(window as usize as *mut c_void)
}

fn rect(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

/// The desktop through Win32.
struct Win32Desk {
    own_pid: u32,
    inactive_windows: HashMap<WindowId, u32>,
    /// While set, every placement is also written here (the restores when tiling stops, so they can be awaited).
    recording: Option<Vec<(WindowId, Rect)>>,
}

impl Win32Desk {
    fn monitor_key(monitor: HMONITOR) -> Option<String> {
        // SAFETY: plain monitor and device queries into stack buffers sized for them.
        unsafe {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(monitor, &mut info.monitorInfo as *mut MONITORINFO).as_bool() {
                return None;
            }
            let device = String::from_utf16_lossy(&info.szDevice[..info.szDevice.iter().position(|&c| c == 0)?]);
            let mut adapter = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            // The monitor's device interface name stays the same across sessions and docking; DISPLAYn does not.
            let interface = EnumDisplayDevicesW(PCWSTR(info.szDevice.as_ptr()), 0, &mut adapter, 1).as_bool();
            let id = &adapter.DeviceID;
            let id = String::from_utf16_lossy(&id[..id.iter().position(|&c| c == 0).unwrap_or(id.len())]);
            Some(if interface && !id.is_empty() { id } else { device })
        }
    }
}

fn can_move_window(active: Option<&str>, switching: bool, from: Option<&str>, to: Option<&str>) -> bool {
    !switching && active == from && active != to
}

#[test]
fn workspace_drop_requires_the_expected_stable_source() {
    let code = Some("code");
    let play = Some("play");
    assert!(can_move_window(None, false, None, code));
    assert!(can_move_window(code, false, code, None));
    assert!(!can_move_window(code, true, code, play));
    assert!(!can_move_window(code, false, play, None));
    assert!(!can_move_window(code, false, code, code));
}

fn process_of(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: accepts stale handles.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

fn excluded_by_style(style: u32, ex: u32) -> bool {
    // Match the task list for dual-flag app windows. Dialog and owner safety still take priority.
    style & WS_DISABLED.0 != 0
        || ex & WS_EX_DLGMODALFRAME.0 != 0
        || (ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0)
}

#[test]
fn app_window_overrides_only_the_tool_style() {
    let both = WS_EX_TOOLWINDOW.0 | WS_EX_APPWINDOW.0;
    assert!(excluded_by_style(0, WS_EX_TOOLWINDOW.0));
    assert!(!excluded_by_style(0, both));
    assert!(excluded_by_style(WS_DISABLED.0, both));
    assert!(excluded_by_style(0, both | WS_EX_DLGMODALFRAME.0));
}

impl Desk for Win32Desk {
    fn drag_pointer(&self) -> Option<(i32, i32, bool)> {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT},
            WindowsAndMessaging::GetCursorPos,
        };
        let mut p = windows::Win32::Foundation::POINT::default();
        // SAFETY: local output pointer, queried only during a user drag.
        unsafe {
            GetCursorPos(&mut p).ok()?;
            Some((p.x, p.y, GetAsyncKeyState(VK_SHIFT.0 as i32) < 0))
        }
    }
    fn windows(&self) -> Vec<WindowId> {
        unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: lparam is the Vec passed below, alive for the enumeration.
            let found = unsafe { &mut *(lparam.0 as *mut Vec<WindowId>) };
            // SAFETY: read-only query.
            if unsafe { IsWindowVisible(hwnd) }.as_bool() {
                found.push(hwnd.0 as usize as WindowId);
            }
            BOOL(1)
        }
        let mut found = Vec::new();
        // SAFETY: the callback only touches `found`.
        unsafe {
            let _ = EnumWindows(Some(visit), LPARAM(&mut found as *mut Vec<WindowId> as isize));
        }
        found
    }

    fn candidate(&self, window: WindowId) -> Option<Candidate> {
        let h = hwnd(window);
        if self.inactive_windows.get(&window).is_some_and(|&pid| pid == process_of(h)) {
            return None;
        }
        if parking::owner(h) != 0 {
            return None;
        }
        // SAFETY: read-only queries on a window handle; a stale one fails them.
        unsafe {
            if !IsWindow(Some(h)).as_bool() {
                return None;
            }
            let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
            // WinEvents also report child windows (an MDI child can look like an app window): only top-level
            // windows are placed in screen coordinates.
            if style & WS_CHILD.0 != 0 {
                return None;
            }
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
            let excluded = excluded_by_style(style, ex);
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            let visible = IsWindowVisible(h).as_bool();
            let pid = process_of(h);
            let mut class = [0u16; 128];
            let length = GetClassNameW(h, &mut class);
            let class_name = (length > 0).then(|| String::from_utf16_lossy(&class[..length as usize]));
            let frame = self.frame(window);
            let monitor = {
                let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info)
                    .as_bool()
                    .then(|| rect(info.rcMonitor))
            };
            let covers = matches!((frame, monitor), (Some(f), Some(m)) if f.x <= m.x && f.y <= m.y && f.right() >= m.right() && f.bottom() >= m.bottom());
            let identity = crate::win32::process_identity(pid);
            let helios = pid == self.own_pid || identity.as_ref().is_some_and(|(exe, _)| is_helios_executable(exe));
            let game = identity.as_ref().is_some_and(|(exe, _)| helios_tiling::policy::looks_like_game(exe));
            Some(Candidate {
                // This flag feeds only tiling policy. Alt+Tab uses win32::task_windows so a disabled
                // owner stays discoverable while its modal dialog prevents tiling and parking.
                switcher_candidate: visible && !excluded && ex & WS_EX_NOACTIVATE.0 == 0 && GetWindowTextLengthW(h) > 0,
                resizable: style & WS_THICKFRAME.0 != 0,
                maximizable: style & WS_MAXIMIZEBOX.0 != 0,
                owned,
                topmost: ex & WS_EX_TOPMOST.0 != 0,
                helios,
                game,
                privileged: !crate::win32::input_reaches(h),
                cloaked: cloaked != 0,
                minimized: IsIconic(h).as_bool(),
                // A captionless window over its whole monitor: a borderless game, a video, a presentation.
                fullscreen: covers && style & WS_CAPTION.0 != WS_CAPTION.0 && !IsZoomed(h).as_bool(),
                class_name,
            })
        }
    }

    fn frame(&self, window: WindowId) -> Option<Rect> {
        let mut bounds = RECT::default();
        // SAFETY: a DWM attribute read into a RECT; falls back to the window rect.
        unsafe {
            if DwmGetWindowAttribute(
                hwnd(window),
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut bounds as *mut RECT).cast(),
                size_of::<RECT>() as u32,
            )
            .is_err()
            {
                GetWindowRect(hwnd(window), &mut bounds).ok()?;
            }
        }
        Some(rect(bounds))
    }

    fn display_of(&self, window: WindowId) -> Option<String> {
        // SAFETY: monitor lookup for a window handle.
        Self::monitor_key(unsafe { MonitorFromWindow(hwnd(window), MONITOR_DEFAULTTONEAREST) })
    }

    fn displays(&self) -> Vec<Display> {
        unsafe extern "system" fn visit(monitor: HMONITOR, _dc: HDC, _clip: *mut RECT, lparam: LPARAM) -> BOOL {
            // SAFETY: lparam is the Vec passed below.
            let found = unsafe { &mut *(lparam.0 as *mut Vec<(bool, Display)>) };
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            // SAFETY: monitor queries for a handle Windows just gave us.
            unsafe {
                if GetMonitorInfoW(monitor, &mut info).as_bool()
                    && let Some(key) = Win32Desk::monitor_key(monitor)
                {
                    let (mut x, mut y) = (96u32, 96u32);
                    let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
                    found.push((
                        info.dwFlags & 1 != 0,
                        Display { key, work_area: rect(info.rcWork), scale: f64::from(x) / 96.0 },
                    ));
                }
            }
            BOOL(1)
        }
        let mut found: Vec<(bool, Display)> = Vec::new();
        // SAFETY: the callback only touches `found`.
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(visit), LPARAM(&mut found as *mut _ as isize));
        }
        found.sort_by_key(|(primary, _)| !primary);
        found.into_iter().map(|(_, d)| d).collect()
    }

    fn app_of(&self, window: WindowId) -> Option<String> {
        let (exe, app_id) = crate::win32::process_identity(process_of(hwnd(window)))?;
        Some(app_id.unwrap_or(exe))
    }

    fn foreground(&self) -> Option<WindowId> {
        // SAFETY: no arguments.
        let h = unsafe { GetForegroundWindow() };
        (!h.is_invalid()).then_some(h.0 as usize as WindowId)
    }

    fn place(&mut self, window: WindowId, target: Rect) {
        if let Some(log) = self.recording.as_mut() {
            log.push((window, target));
        }
        let h = hwnd(window);
        // SAFETY: window management calls that never wait on the target app (async positioning).
        unsafe {
            if IsZoomed(h).as_bool() {
                let _ = ShowWindowAsync(h, SW_RESTORE);
            }
            let mut outer = RECT::default();
            let (Ok(()), Some(frame)) = (GetWindowRect(h, &mut outer), self.frame(window)) else {
                return;
            };
            // The window rect includes invisible resize borders; the frame is what the user sees.
            let (left, top) = (frame.x - outer.left, frame.y - outer.top);
            let (right, bottom) = (outer.right - frame.right(), outer.bottom - frame.bottom());
            let _ = SetWindowPos(
                h,
                None,
                target.x - left,
                target.y - top,
                target.width + left + right,
                target.height + top + bottom,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
            );
        }
    }

    fn restore_target(&self, original: Rect) -> Rect {
        let saved = RECT { left: original.x, top: original.y, right: original.right(), bottom: original.bottom() };
        parking::visible_target(saved).map(rect).unwrap_or(original)
    }

    fn place_normal(&mut self, window: WindowId, from: Rect, to: Rect) {
        let h = hwnd(window);
        // SAFETY: reads and writes the window's placement record; a minimized window stays minimized.
        unsafe {
            let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(h, &mut placement).is_err() {
                return;
            }
            // The restore position is the outer window rect in workspace coordinates: shift each edge by the
            // difference between the two visible frames, which keeps the borders and the coordinate offset intact.
            let normal = &mut placement.rcNormalPosition;
            normal.left += to.x - from.x;
            normal.top += to.y - from.y;
            normal.right += to.right() - from.right();
            normal.bottom += to.bottom() - from.bottom();
            let _ = SetWindowPlacement(h, &placement);
        }
    }

    fn normal_frame(&self, window: WindowId) -> Option<Rect> {
        let h = hwnd(window);
        // SAFETY: read-only placement and monitor queries.
        unsafe {
            let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            GetWindowPlacement(h, &mut placement).ok()?;
            // The restore position is in workspace coordinates (relative to the work area) and includes the invisible
            // borders, which stay within the journal's tolerance.
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() {
                return None;
            }
            let normal = placement.rcNormalPosition;
            let (dx, dy) = (info.rcWork.left - info.rcMonitor.left, info.rcWork.top - info.rcMonitor.top);
            Some(rect(RECT {
                left: normal.left + dx,
                top: normal.top + dy,
                right: normal.right + dx,
                bottom: normal.bottom + dy,
            }))
        }
    }

    fn maximized_normal(&self, window: WindowId) -> Option<Rect> {
        // SAFETY: a read-only style query.
        if unsafe { IsZoomed(hwnd(window)) }.as_bool() { self.normal_frame(window) } else { None }
    }

    fn restore_maximized(&mut self, window: WindowId, normal: Rect) {
        let h = hwnd(window);
        // SAFETY: reads and writes the window's placement record; the monitor queries are read-only.
        unsafe {
            let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(h, &mut placement).is_err() {
                return;
            }
            // Un-maximizing must land on a screen that exists now: if the display it was on is gone, the nearest one
            // takes it, with the same size where it fits.
            let wanted = RECT { left: normal.x, top: normal.y, right: normal.right(), bottom: normal.bottom() };
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(MonitorFromRect(&wanted, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() {
                return;
            }
            let work = info.rcWork;
            let width = (wanted.right - wanted.left).min(work.right - work.left);
            let height = (wanted.bottom - wanted.top).min(work.bottom - work.top);
            let left = wanted.left.clamp(work.left, work.right - width);
            let top = wanted.top.clamp(work.top, work.bottom - height);
            // The restore position is in workspace coordinates, relative to the work area.
            let (dx, dy) = (work.left - info.rcMonitor.left, work.top - info.rcMonitor.top);
            placement.rcNormalPosition =
                RECT { left: left - dx, top: top - dy, right: left + width - dx, bottom: top + height - dy };
            if IsIconic(h).as_bool() {
                // Stays minimized; it comes back maximized.
                placement.showCmd = SW_SHOWMINIMIZED.0 as u32;
                placement.flags |= WPF_RESTORETOMAXIMIZED;
            } else {
                placement.showCmd = SW_SHOWMAXIMIZED.0 as u32;
            }
            let _ = SetWindowPlacement(h, &placement);
        }
    }

    fn activate(&mut self, window: WindowId) {
        // SAFETY: the hot key that asked for this gave this thread the right to set the foreground window.
        unsafe {
            let _ = SetForegroundWindow(hwnd(window));
        }
    }

    fn launch(&mut self, app: &str) {
        let target =
            if app.contains('!') && !app.contains('\\') { format!(r"shell:AppsFolder\{app}") } else { app.into() };
        if let Err(error) = crate::win32::shell_open(&target, None, None, None) {
            eprintln!("helios-gpui-shell: could not start {target}: {error}");
        }
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Helios's own processes never tile.
fn is_helios_executable(path: &str) -> bool {
    let name = path.rsplit('\\').next().unwrap_or(path).to_lowercase();
    matches!(name.as_str(), "helios.launcher.exe" | "helios-gpui-shell.exe" | "helios-guard.exe" | "helios-core.exe")
}

/// The browser Windows opens `https` links with.
pub fn default_browser() -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the buffer and its length outlive the call.
    let ok = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_EXECUTABLE,
            w!("https"),
            w!("open"),
            Some(PWSTR(buffer.as_mut_ptr())),
            &mut length,
        )
    }
    .is_ok();
    let text = String::from_utf16_lossy(&buffer[..length.saturating_sub(1) as usize]);
    (ok && !text.is_empty()).then_some(text)
}

enum DragWatch {
    Hook(HWINEVENTHOOK),
    SampleAt(Instant),
    Gone,
}

/// Fallback only if the dragged window's location hook could not be installed.
const DRAG_SAMPLE: Duration = Duration::from_millis(32);

struct Session {
    layouts: HashMap<Option<String>, Tiler>,
    retired: Vec<Tiler>,
    parked: HashMap<WindowId, Option<String>>,
    failed_parks: HashMap<WindowId, (u32, Option<String>)>,
    stop_pending: Option<u64>,
    destination: Option<String>,
    restoring: HashMap<WindowId, u32>,
    retry: Option<(Instant, u8)>,
    tiler: Tiler,
    desk: Win32Desk,
    hooks: Vec<HWINEVENTHOOK>,
    hotkeys: Vec<(i32, Command)>,
    verify_at: Option<Instant>,
    displays_at: Option<Instant>,
    rechecks: Vec<(Instant, WindowId)>,
    last_status: Option<Status>,
    saved_path: PathBuf,
    /// Layouts not yet on disk: kept until a write and rename both succeed, and retried on the next pump.
    unsaved: Option<String>,
    reports: UnboundedSender<Report>,
    overlay: Overlay,
    /// Location changes of the dragged window's process, only while a tile is dragged.
    drag_watch: Option<(WindowId, DragWatch)>,
}

impl Session {
    fn report(&self, report: Report) {
        let _ = self.reports.unbounded_send(report);
    }

    fn release_retired(&mut self) {
        self.retired.retain_mut(|tree| tree.release_available(&mut self.desk, |w| parking::owner(hwnd(w)) != 0));
    }

    fn settle_restores(&mut self) {
        let restores = self.desk.recording.take().unwrap_or_default();
        // The restores are posted (SWP_ASYNCWINDOWPOS). Wait, briefly, until they land before another
        // tiler can record a Helios tile as a window's original placement.
        let deadline = Instant::now() + RESTORE_SETTLE;
        while Instant::now() < deadline
            && restores.iter().any(|(window, target)| {
                self.desk.frame(*window).is_some_and(|frame| !journal::near(frame, *target, journal::TOLERANCE))
            })
        {
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn restore_windows(&mut self) {
        self.restoring.retain(|w, pid| {
            if !parking::parked(hwnd(*w), *pid) {
                return false;
            }
            let restored = if self.parked.contains_key(w) {
                parking::restore(hwnd(*w), *pid)
            } else {
                parking::release(hwnd(*w), *pid)
            };
            if !restored {
                return true;
            }
            // A second switch may have overtaken the return. Only re-park after
            // completion, preserving the window's real workspace membership.
            if let Some(space) = self.parked.get(w).filter(|space| **space != self.destination)
                && !Self::park(self.layouts.get(space).unwrap_or(&self.tiler), &self.desk, *w)
            {
                let pid = process_of(hwnd(*w));
                self.failed_parks.insert(*w, (pid, space.clone()));
                self.desk.inactive_windows.insert(*w, pid);
            }
            false
        });
        self.parked.retain(|w, _| parking::parked(hwnd(*w), self.desk.own_pid));
        if !self.retired.is_empty() {
            self.desk.recording = Some(Vec::new());
            self.release_retired();
            self.settle_restores();
        }
    }

    fn begin_restore(&mut self) {
        self.restore_windows();
        self.retry = (!self.restoring.is_empty()).then(|| (Instant::now() + VERIFY_AFTER, 12));
        self.acknowledge_stop();
    }

    fn acknowledge_stop(&mut self) {
        if self.restoring.is_empty()
            && let Some(generation) = self.stop_pending.take()
        {
            self.report(Report::Stopped(generation));
        }
    }

    fn release_windows(&mut self) {
        self.failed_parks.clear();
        self.desk.inactive_windows.clear();
        self.retired.extend(self.layouts.drain().map(|(_, tree)| tree));
        self.restoring.extend(self.parked.drain().map(|(w, _)| (w, self.desk.own_pid)));
        self.begin_restore();
    }

    fn remove_workspaces(&mut self, removed: &[String], gaps: &str) {
        let is_removed = |space: &Option<String>| space.as_ref().is_some_and(|id| removed.contains(id));
        if is_removed(&self.destination) {
            self.destination = None;
            if self.tiler.active() || self.layouts.contains_key(&None) {
                let work = self.layouts.remove(&None).unwrap_or_else(|| Tiler::new(SavedLayouts::default(), gaps));
                self.retired.push(self.tiler.switch_to(work));
            }
            self.tiler.set_desktop_workspace(None);
            self.restoring
                .extend(self.parked.iter().filter(|(_, space)| space.is_none()).map(|(w, _)| (*w, self.desk.own_pid)));
        }
        self.layouts.retain(|space, tree| {
            if is_removed(space) {
                self.retired.push(std::mem::take(tree));
                false
            } else {
                true
            }
        });
        self.parked.retain(|w, space| {
            if is_removed(space) {
                self.restoring.insert(*w, self.desk.own_pid);
                false
            } else {
                true
            }
        });
        self.failed_parks.retain(|w, (_, space)| {
            if is_removed(space) {
                self.desk.inactive_windows.remove(w);
                false
            } else {
                true
            }
        });
        self.begin_restore();
    }

    fn park(tree: &Tiler, desk: &Win32Desk, w: WindowId) -> bool {
        let recovery = desk.frame(w).and_then(|frame| {
            let (target, maximized) = tree.recovery_target(w, frame)?;
            if maximized && desk.maximized_normal(w).is_some() {
                return None;
            }
            let mut outer = RECT { left: target.x, top: target.y, right: target.right(), bottom: target.bottom() };
            if !maximized {
                // Convert the visible frame to outer bounds, just as Win32Desk::place does.
                let mut current = RECT::default();
                // SAFETY: read-only query for the window being parked.
                unsafe { GetWindowRect(hwnd(w), &mut current).ok()? };
                outer.left += current.left - frame.x;
                outer.top += current.top - frame.y;
                outer.right += current.right - frame.right();
                outer.bottom += current.bottom - frame.bottom();
            }
            Some((outer, maximized))
        });
        parking::park_with_recovery(hwnd(w), desk.own_pid, recovery)
    }

    fn switch(&mut self, from: Option<String>, to: Option<String>, gaps: &str) {
        if from == to {
            return;
        }
        self.destination = to.clone();
        let pid = self.desk.own_pid;
        self.parked.retain(|w, _| parking::parked(hwnd(*w), pid));
        for w in self.desk.windows() {
            if self.desk.candidate(w).is_some_and(|c| helios_tiling::policy::should_park(&c)) {
                if Self::park(&self.tiler, &self.desk, w) {
                    self.parked.insert(w, from.clone());
                } else {
                    self.failed_parks.insert(w, (process_of(hwnd(w)), from.clone()));
                }
            }
        }
        self.failed_parks.retain(|w, (pid, space)| *space != to && *pid != 0 && *pid == process_of(hwnd(*w)));
        self.desk.inactive_windows = self.failed_parks.iter().map(|(w, (pid, _))| (*w, *pid)).collect();
        self.restoring.extend(self.parked.iter().filter(|(_, space)| **space == to).map(|(w, _)| (*w, pid)));
        self.begin_restore();
        if self.tiler.active() {
            self.save();
            let mut next = self.layouts.remove(&to).unwrap_or_else(|| Tiler::new(SavedLayouts::default(), gaps));
            next.set_desktop_workspace(to.as_deref());
            self.layouts.insert(from, self.tiler.switch_to(next));
            self.rechecks.clear();
            self.stop_drag_watch();
            self.tiler.resume_workspace(&mut self.desk, gaps);
        } else {
            self.tiler.set_desktop_workspace(to.as_deref());
        }
        self.report(Report::WorkspaceChanged);
    }

    fn swap_unmanaged(&mut self, a: WindowId, pa: u32, b: WindowId, pb: u32) -> bool {
        let same_windows = || process_of(hwnd(a)) == pa && process_of(hwnd(b)) == pb;
        if !same_windows() {
            return false;
        }
        let (Some(left), Some(right)) = (self.desk.frame(a), self.desk.frame(b)) else { return false };
        self.desk.recording = Some(Vec::new());
        self.desk.place(a, right);
        self.desk.place(b, left);
        self.settle_restores();
        let landed = |desk: &Win32Desk, window, target| {
            desk.frame(window).is_some_and(|frame| journal::near(frame, target, journal::TOLERANCE))
        };
        if same_windows() && landed(&self.desk, a, right) && landed(&self.desk, b, left) {
            return true;
        }
        // Rollback goes on the same window queues after the submitted placements.
        self.desk.recording = Some(Vec::new());
        if process_of(hwnd(a)) == pa {
            self.desk.place(a, left);
        }
        if process_of(hwnd(b)) == pb {
            self.desk.place(b, right);
        }
        self.settle_restores();
        false
    }

    fn start(&mut self) {
        // SAFETY: hooks and hot keys bound to this thread, removed in `stop`.
        unsafe {
            for (min, max, flags) in [
                (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS),
                (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS),
                (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS),
                (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS),
                (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS),
            ] {
                let hook = SetWinEventHook(min, max, None, Some(on_win_event), 0, 0, flags);
                if !hook.is_invalid() {
                    self.hooks.push(hook);
                }
            }
            let mut taken = Vec::new();
            for (index, (modifiers, vk, command, label)) in shortcuts().into_iter().enumerate() {
                let id = HOTKEY_BASE + index as i32;
                if RegisterHotKey(None, id, HOT_KEY_MODIFIERS(modifiers) | MOD_NOREPEAT, vk).is_ok() {
                    self.hotkeys.push((id, command));
                } else if !taken.contains(&label) {
                    taken.push(label);
                }
            }
            if !taken.is_empty() {
                self.report(Report::ShortcutsTaken(taken.into_iter().map(str::to_owned).collect()));
            }
        }
        self.tiler.enable(&mut self.desk);
    }

    fn stop(&mut self) {
        // Bring inactive workspaces' parked windows back before tiling stops.
        self.release_windows();
        self.desk.recording = Some(Vec::new());
        self.release_retired();
        self.tiler.disable(&mut self.desk);
        self.settle_restores();
        self.show_cues();
        self.stop_drag_watch();
        // SAFETY: removing what `start` installed on this thread.
        unsafe {
            for hook in self.hooks.drain(..) {
                let _ = UnhookWinEvent(hook);
            }
            for (id, _) in self.hotkeys.drain(..) {
                let _ = UnregisterHotKey(None, id);
            }
        }
        EVENTS.with(|events| events.borrow_mut().clear());
        self.verify_at = None;
        self.displays_at = None;
        self.rechecks.clear();
        self.save();
        self.publish_status();
    }

    /// Watches the dragged window's moves until the drag ends, sampling only if the hook fails.
    fn sync_drag_watch(&mut self) -> Option<Instant> {
        let dragging = self.tiler.dragging();
        if self.drag_watch.as_ref().map(|(window, _)| *window) != dragging {
            self.stop_drag_watch();
            if let Some(window) = dragging {
                let pid = process_of(hwnd(window));
                if pid == 0 {
                    self.drag_watch = Some((window, DragWatch::Gone));
                    return None;
                }
                // SAFETY: an out-of-context hook bound to this thread, removed in `stop_drag_watch`.
                let hook = unsafe {
                    SetWinEventHook(
                        EVENT_OBJECT_LOCATIONCHANGE,
                        EVENT_OBJECT_LOCATIONCHANGE,
                        None,
                        Some(on_win_event),
                        pid,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    )
                };
                // There need not be another location event after the hook is installed.
                self.tiler.handle(Event::Moving(window), &mut self.desk);
                let watch = if hook.is_invalid() {
                    DragWatch::SampleAt(Instant::now() + DRAG_SAMPLE)
                } else {
                    DragWatch::Hook(hook)
                };
                self.drag_watch = Some((window, watch));
            }
        }
        // A modifier change alone produces no location event. Sample only while
        // dragging, with no deadline or polling once the drag ends.
        if let Some((window, DragWatch::Hook(_))) = &self.drag_watch {
            self.tiler.handle(Event::Moving(*window), &mut self.desk);
            return Some(Instant::now() + DRAG_SAMPLE);
        }
        if let Some((window, DragWatch::SampleAt(at))) = &mut self.drag_watch {
            if *at <= Instant::now() {
                if process_of(hwnd(*window)) == 0 {
                    self.drag_watch = Some((*window, DragWatch::Gone));
                    return None;
                }
                self.tiler.handle(Event::Moving(*window), &mut self.desk);
                *at = Instant::now() + DRAG_SAMPLE;
            }
            return Some(*at);
        }
        None
    }

    fn stop_drag_watch(&mut self) {
        if let Some((_, DragWatch::Hook(hook))) = self.drag_watch.take() {
            // SAFETY: removing the hook `sync_drag_watch` installed on this thread.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    }

    /// Hands the tiler's cues to the overlay and draws it; returns when the overlay next needs a frame.
    fn show_cues(&mut self) -> Option<Duration> {
        for cue in self.tiler.take_cues() {
            self.overlay.cue(cue);
        }
        self.overlay.zones(&self.tiler.drop_zones(&self.desk));
        self.overlay.tick()
    }

    /// Tells the Store (and through it the hub) when the tiling status changed.
    fn publish_status(&mut self) {
        let status = self.tiler.status(&self.desk);
        if self.last_status.as_ref() != Some(&status) {
            self.report(Report::Status(status.clone()));
            self.last_status = Some(status);
        }
    }

    /// Writes changed layouts atomically; a failed write or rename keeps them for the next try.
    fn save(&mut self) {
        if let Some(text) = self.tiler.take_saved() {
            self.unsaved = Some(text);
        }
        let Some(text) = self.unsaved.as_ref() else { return };
        let temporary = self.saved_path.with_extension("json.tmp");
        if std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, &self.saved_path)).is_ok() {
            self.unsaved = None;
        }
    }

    fn command(&mut self, command: Command) {
        if let Some(notice) = self.tiler.command(command, &mut self.desk) {
            self.report(Report::Notice(notice));
        }
    }

    /// Runs queued events and due timers; returns how long to sleep.
    fn pump(&mut self) -> Option<Duration> {
        let now = Instant::now();
        while let Some(event) = EVENTS.with(|events| events.borrow_mut().pop_front()) {
            match event {
                Event::Gone(w) => {
                    self.failed_parks.remove(&w);
                    self.desk.inactive_windows.remove(&w);
                    for tree in self.layouts.values_mut().chain(&mut self.retired) {
                        tree.destroyed(w);
                    }
                    self.tiler.handle(event, &mut self.desk);
                }
                Event::DisplaysChanged => self.displays_at = Some(now + DISPLAYS_SETTLE),
                Event::MoveSizeStart(window) => {
                    self.tiler.handle(event, &mut self.desk);
                    if self.tiler.dragging() == Some(window) {
                        // A new drag on the same window can arrive in the same batch as the previous end.
                        self.stop_drag_watch();
                    }
                }
                Event::Shown(window) => {
                    self.tiler.handle(event, &mut self.desk);
                    if self.tiler.active() && !self.tiler.tiled(window) {
                        self.rechecks.push((now + RECHECK_AFTER, window));
                    }
                }
                _ => self.tiler.handle(event, &mut self.desk),
            }
        }
        if self.displays_at.is_some_and(|at| at <= now) {
            self.displays_at = None;
            self.tiler.handle(Event::DisplaysChanged, &mut self.desk);
        }
        let due: Vec<WindowId> = self.rechecks.iter().filter(|(at, _)| *at <= now).map(|(_, w)| *w).collect();
        self.rechecks.retain(|(at, _)| *at > now);
        for window in due {
            self.tiler.handle(Event::Shown(window), &mut self.desk);
        }
        if self.verify_at.is_some_and(|at| at <= now) {
            self.verify_at = None;
            if let Some(notice) = self.tiler.verify(&mut self.desk) {
                self.report(Report::Notice(notice));
            }
        }
        if self.verify_at.is_none() && self.tiler.has_pending() {
            self.verify_at = Some(now + VERIFY_AFTER);
        }
        // A started app's wait ran out: say which role stayed empty, once.
        if self.tiler.next_deadline().is_some_and(|at| at <= now)
            && let Some(notice) = self.tiler.overdue(&self.desk)
        {
            self.report(Report::Notice(notice));
        }
        self.save();
        self.publish_status();
        let drag_sample = self.sync_drag_watch();
        let overlay = self.show_cues().map(|wait| Instant::now() + wait);
        let launches = self.tiler.next_deadline();
        [
            self.verify_at,
            self.displays_at,
            self.rechecks.iter().map(|(at, _)| *at).min(),
            overlay,
            drag_sample,
            launches,
        ]
        .into_iter()
        .flatten()
        .min()
        .map(|at| at.saturating_duration_since(Instant::now()))
    }
}

/// Starts the tiling thread, off until `Request::Enable`.
pub fn start(
    data_dir: PathBuf,
    gaps: String,
    workspace: Option<String>,
    reports: UnboundedSender<Report>,
) -> io::Result<TilerThread> {
    let (requests, inbox) = channel::<Request>();
    let (ready, started) = channel::<u32>();
    let worker = std::thread::Builder::new().name("helios-shell-tiler".into()).spawn(move || {
        // SAFETY: plain thread id query, and a peek that creates this thread's message queue before anyone is told
        // the thread id: PostThreadMessageW fails on a thread that has no queue yet.
        unsafe {
            let mut message = MSG::default();
            let _ = PeekMessageW(&mut message, None, WM_USER, WM_USER, PM_NOREMOVE);
            let _ = ready.send(GetCurrentThreadId());
        }
        run(data_dir, gaps, workspace, reports, inbox);
    })?;
    let thread_id = started.recv().map_err(io::Error::other)?;
    Ok(TilerThread { worker, thread_id, requests })
}

fn run(
    data_dir: PathBuf,
    gaps: String,
    workspace: Option<String>,
    reports: UnboundedSender<Report>,
    inbox: Receiver<Request>,
) {
    // This dedicated thread also computes the pre-tiling recovery rectangles.
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let saved_path = data_dir.join(saved::FILE_NAME);
    let saved = std::fs::read_to_string(&saved_path).map(|t| SavedLayouts::from_json(&t)).unwrap_or_default();
    // SAFETY: a process id query.
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut pending_switch: Option<(u64, Option<String>)> = None;
    let mut pending_removals = Vec::new();
    let mut current_gaps = gaps.clone();
    let mut session = Session {
        parked: HashMap::new(),
        failed_parks: HashMap::new(),
        stop_pending: None,
        layouts: HashMap::new(),
        retired: Vec::new(),
        destination: workspace.clone(),
        restoring: HashMap::new(),
        retry: None,
        tiler: Tiler::for_desktop(saved, &gaps, workspace.as_deref()),
        desk: Win32Desk { own_pid, recording: None, inactive_windows: HashMap::new() },
        hooks: Vec::new(),
        hotkeys: Vec::new(),
        verify_at: None,
        displays_at: None,
        rechecks: Vec::new(),
        last_status: None,
        saved_path,
        unsaved: None,
        reports,
        overlay: Overlay::new(),
        drag_watch: None,
    };
    // SAFETY: a named mutex this thread owns while tiling and releases on this same thread, and a hidden window
    // that only receives broadcasts; both are released before the thread ends.
    unsafe {
        let Ok(mutex) = CreateMutexW(None, false, &windows::core::HSTRING::from(MUTEX_NAME)) else {
            session.report(Report::Notice("Window tiling could not start (no session mutex).".into()));
            return;
        };
        // A previous shell may have exited before its guard finished. Never take a live shell's windows.
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
        for w in session.desk.windows() {
            let pid = parking::owner(hwnd(w));
            if pid != 0 && pid != own_pid {
                let dead = match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                    Ok(process) => {
                        let exited = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
                        let _ = CloseHandle(process);
                        exited
                    }
                    Err(e) => e.code() == windows::Win32::Foundation::ERROR_INVALID_PARAMETER.to_hresult(),
                };
                if dead {
                    session.restoring.insert(w, pid);
                }
            }
        }
        session.begin_restore();
        let class =
            WNDCLASSW { lpfnWndProc: Some(sink_proc), lpszClassName: w!("HeliosTilerSink"), ..Default::default() };
        RegisterClassW(&class);
        let sink = CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0),
            w!("HeliosTilerSink"),
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
        .ok();
        use std::os::windows::io::AsRawHandle;
        let mut watcher: Option<std::process::Child> = None;
        let mut taskbar_guard = false;
        let mut draining = false;
        let mut wanted = false;
        let mut owned = false;
        let mut waiting_reported = false;
        let mut sleep: Option<Duration> = session.retry.map(|(at, _)| at.saturating_duration_since(Instant::now()));
        'thread: loop {
            let mut handles = [mutex, HANDLE::default()];
            let waiting = !owned && (wanted || pending_switch.is_some());
            let mut count = usize::from(waiting);
            let guard_index = count;
            if let Some(child) = &watcher {
                handles[count] = HANDLE(child.as_raw_handle());
                count += 1;
            }
            let timeout = sleep.map_or(u32::MAX, |d| d.as_millis().min(u128::from(u32::MAX - 1)) as u32);
            let result = MsgWaitForMultipleObjects(Some(&handles[..count]), false, timeout, QS_ALLINPUT);
            // The mutex has the lower wait index and can mask a simultaneous watcher exit.
            if watcher.as_mut().is_some_and(|child| {
                result.0 == WAIT_OBJECT_0.0 + guard_index as u32 || !matches!(child.try_wait(), Ok(None))
            }) {
                watcher = None;
                if !taskbar_guard {
                    if let Some((sequence, requested)) = pending_switch.take() {
                        session.report(Report::SwitchRejected {
                            sequence,
                            requested,
                            active: session.destination.clone(),
                        });
                    }
                    session.remove_workspaces(&std::mem::take(&mut pending_removals), &current_gaps);
                    session.release_windows();
                    session.report(Report::WorkspaceChanged);
                    session.report(Report::Notice("Window guard exited. Restoring parked windows.".into()));
                }
            }
            if waiting && (result == WAIT_OBJECT_0 || result == WAIT_ABANDONED_0) {
                owned = true;
                if waiting_reported {
                    session.report(Report::WaitingForHub(false));
                    waiting_reported = false;
                }
                if let Some((_, to)) = pending_switch.take() {
                    session.switch(session.destination.clone(), to, &current_gaps);
                    session.remove_workspaces(&std::mem::take(&mut pending_removals), &current_gaps);
                }
                if wanted {
                    session.start();
                } else {
                    let _ = ReleaseMutex(mutex);
                    owned = false;
                }
            }
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                match message.message {
                    WM_QUIT => break 'thread,
                    WM_HOTKEY => {
                        let id = message.wParam.0 as i32;
                        match session.hotkeys.iter().find(|(h, _)| *h == id).map(|(_, c)| c.clone()) {
                            // A template needs its apps resolved by the Store, which sends them and the command back.
                            Some(command @ Command::Workspace(_)) => session.report(Report::Requested(command)),
                            Some(command) => session.command(command),
                            None => {}
                        }
                    }
                    _ => {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            }
            while let Ok(request) = inbox.try_recv() {
                if draining && matches!(request, Request::Switch(..) | Request::MoveWindow { .. }) {
                    if let Request::Switch(sequence, requested) = request {
                        session.report(Report::SwitchRejected {
                            sequence,
                            requested,
                            active: session.destination.clone(),
                        });
                    }
                    session.report(Report::Notice("Windows are still being restored. Try again shortly.".into()));
                    continue;
                }
                if matches!(request, Request::Switch(..) | Request::MoveWindow { .. })
                    && !taskbar_guard
                    && watcher.is_none()
                {
                    match crate::takeover::watch_windows() {
                        Ok(child) => watcher = Some(child),
                        Err(error) => {
                            if let Request::Switch(sequence, requested) = request {
                                session.report(Report::SwitchRejected {
                                    sequence,
                                    requested,
                                    active: session.destination.clone(),
                                });
                            }
                            session.report(Report::Notice(format!(
                                "Windows left in place. Could not start helios-guard ({error})."
                            )));
                            continue;
                        }
                    }
                }
                match request {
                    Request::TaskbarGuard(active) => taskbar_guard = active,
                    Request::AdoptPreview(to) => {
                        session.tiler.set_desktop_workspace(to.as_deref());
                        session.destination = to;
                    }
                    Request::GuardDraining(value) => {
                        draining = value;
                        if draining && let Some((sequence, requested)) = pending_switch.take() {
                            session.report(Report::SwitchRejected {
                                sequence,
                                requested,
                                active: session.destination.clone(),
                            });
                        }
                    }
                    Request::Switch(sequence, to) => {
                        if pending_switch.is_some() || (!owned && session.destination != to) {
                            pending_switch = Some((sequence, to));
                        } else if owned {
                            session.switch(session.destination.clone(), to, &current_gaps);
                        }
                    }
                    Request::MoveWindow { window: w, pid, from, to } => {
                        if !can_move_window(
                            session.destination.as_deref(),
                            pending_switch.is_some(),
                            from.as_deref(),
                            to.as_deref(),
                        ) {
                            session.report(Report::Notice("Workspace changed. Try moving the window again.".into()));
                            continue;
                        }
                        // The hub can own the session even when local tiling is disabled.
                        let temporary = !owned
                            && !wanted
                            && matches!(
                                windows::Win32::System::Threading::WaitForSingleObject(mutex, 0),
                                WAIT_OBJECT_0 | WAIT_ABANDONED_0
                            );
                        if (owned || temporary)
                            && pid != 0
                            && process_of(hwnd(w)) == pid
                            && session.desk.candidate(w).is_some_and(|c| helios_tiling::policy::should_park(&c))
                        {
                            let frame = session.desk.frame(w);
                            if Session::park(&session.tiler, &session.desk, w) {
                                let next = session
                                    .layouts
                                    .entry(to.clone())
                                    .or_insert_with(|| Tiler::new(SavedLayouts::default(), &current_gaps));
                                session.tiler.transfer_window(w, frame, next);
                                session.parked.insert(w, to);
                                session.tiler.arrange(&mut session.desk);
                                session.report(Report::WorkspaceChanged);
                            } else {
                                session.report(Report::Notice("Cannot move this window to another workspace.".into()));
                            }
                        } else {
                            session.report(Report::Notice("Cannot move this window to another workspace.".into()));
                        }
                        if temporary {
                            let _ = ReleaseMutex(mutex);
                        }
                    }
                    Request::SwapWindows(a, pa, b, pb) => {
                        if a != b
                            && pa != 0
                            && pb != 0
                            && process_of(hwnd(a)) == pa
                            && process_of(hwnd(b)) == pb
                            && [a, b].into_iter().all(|w| {
                                session.desk.candidate(w).is_some_and(|c| helios_tiling::policy::should_tile(&c))
                            })
                        {
                            let swapped = if owned {
                                session.tiler.overview_swap(a, b, &mut session.desk)
                            } else if !wanted
                                && matches!(
                                    windows::Win32::System::Threading::WaitForSingleObject(mutex, 0),
                                    WAIT_OBJECT_0 | WAIT_ABANDONED_0
                                )
                            {
                                let swapped = session.swap_unmanaged(a, pa, b, pb);
                                let _ = ReleaseMutex(mutex);
                                swapped
                            } else {
                                false
                            };
                            if !swapped {
                                session
                                    .report(Report::Notice("These windows cannot swap in the current layout.".into()));
                            }
                        } else {
                            session.report(Report::Notice("Only eligible app windows can swap.".into()));
                        }
                    }
                    Request::RemoveWorkspaces(removed) => {
                        if pending_switch.is_some() {
                            pending_removals.extend(removed);
                        } else {
                            session.remove_workspaces(&removed, &current_gaps);
                            if owned {
                                session.tiler.resume_workspace(&mut session.desk, &current_gaps);
                            }
                            session.report(Report::WorkspaceChanged);
                        }
                    }
                    Request::ReleaseWindows => {
                        pending_switch = None;
                        session.remove_workspaces(&std::mem::take(&mut pending_removals), &current_gaps);
                        session.release_windows();
                        session.report(Report::WorkspaceChanged);
                        if owned {
                            session.tiler.resume_workspace(&mut session.desk, &current_gaps);
                        }
                    }
                    Request::Enable if !wanted => {
                        wanted = true;
                        session.stop_pending = None;
                        if pending_switch.is_some() {
                            continue; // Acquire once in the wait loop and switch before enabling.
                        }
                        match windows::Win32::System::Threading::WaitForSingleObject(mutex, 0) {
                            r if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED_0 => {
                                owned = true;
                                session.start();
                            }
                            _ => {
                                session.report(Report::WaitingForHub(true));
                                waiting_reported = true;
                            }
                        }
                    }
                    Request::Enable => {}
                    Request::Stop(generation) => {
                        wanted = false;
                        // Replace any earlier stop still waiting for parked windows.
                        session.stop_pending = None;
                        if owned {
                            session.stop();
                            let _ = ReleaseMutex(mutex);
                            owned = false;
                        } else if !session.restoring.is_empty() && session.retry.is_none() {
                            session.begin_restore();
                        }
                        if waiting_reported {
                            session.report(Report::WaitingForHub(false));
                            waiting_reported = false;
                        }
                        // Even when already off, the caller needs an acknowledgement.
                        session.stop_pending = Some(generation);
                        session.acknowledge_stop();
                    }
                    Request::Gaps(gaps) => {
                        current_gaps = gaps;
                        session.tiler.set_gaps(&current_gaps, &mut session.desk)
                    }
                    Request::Roles(roles) => session.tiler.set_roles(roles),
                    Request::Command(command) => {
                        if owned {
                            session.command(command);
                        } else {
                            session.report(Report::Notice(if wanted {
                                "The hub is tiling windows in Helios mode; Helios Desktop takes over when it stops."
                                    .into()
                            } else {
                                "Window tiling is off. Turn it on from Quick Access.".into()
                            }));
                        }
                    }
                }
            }
            if let Some((at, left)) = session.retry
                && at <= Instant::now()
            {
                let before = session.restoring.len();
                session.restore_windows();
                if session.restoring.len() < before {
                    if owned {
                        session.tiler.resume_workspace(&mut session.desk, &current_gaps);
                    }
                    session.report(Report::WorkspaceChanged);
                }
                session.retry =
                    (left > 1 && !session.restoring.is_empty()).then(|| (Instant::now() + VERIFY_AFTER, left - 1));
                if session.stop_pending.is_some() {
                    if session.restoring.is_empty() {
                        session.acknowledge_stop();
                    } else if session.retry.is_none() {
                        session.report(Report::Notice("Some windows have not finished restoring.".into()));
                    }
                }
            }
            sleep = if owned { session.pump() } else { None };
            if let Some((at, _)) = session.retry {
                let wait = at.saturating_duration_since(Instant::now());
                sleep = Some(sleep.map_or(wait, |s| s.min(wait)));
            }
        }
        session.release_windows();
        let until = Instant::now() + RESTORE_SETTLE;
        while !session.restoring.is_empty() && Instant::now() < until {
            session.restore_windows();
        }
        if owned {
            session.stop();
            let _ = ReleaseMutex(mutex);
        }
        if let Some(sink) = sink {
            let _ = DestroyWindow(sink);
        }
        let _ = CloseHandle(mutex);
    }
}
