//! The Win32 side of the guard. Everything runs on one thread: a hidden top-level window receives the broadcasts
//! (`TaskbarCreated`, `WM_DISPLAYCHANGE`, `WM_ENDSESSION`) and the out-of-context WinEvent hook, hidden app-bar
//! windows receive Explorer's app-bar notifications, and `MsgWaitForMultipleObjects` waits for the owner process to
//! end or the release event.
//!
//! The guard is per-monitor DPI aware: a DPI-unaware process sees scaled rectangles, and app bars registered with
//! them would reserve the wrong amount of space.

use crate::plan::{self, Args, Edge, Record, Rect};
use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{
    CloseHandle, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    ReleaseMutex, WaitForSingleObject,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_TOP, ABM_GETSTATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE, ABN_POSCHANGED,
    APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_SHOW, FindWindowExW,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, KillTimer, MSG, MsgWaitForMultipleObjects, OBJID_WINDOW,
    PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT, RegisterClassW, RegisterWindowMessageW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetTimer, SetWindowPos, ShowWindowAsync, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WM_APP, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

const EXIT_RESTORED: i32 = 0;
const EXIT_BUSY: i32 = 3;
const EXIT_OWNER_GONE: i32 = 4;
const EXIT_SETUP_FAILED: i32 = 5;

/// A taskbar that Explorer showed again: hide it on the next message, not inside the WinEvent callback.
const WM_REHIDE: u32 = WM_APP + 1;
/// Explorer's notifications to the Helios app bars.
const WM_APPBAR: u32 = WM_APP + 2;
/// Re-apply after Explorer has finished rebuilding its bars (a restart or a display change arrives in bursts).
const TIMER_REAPPLY: usize = 1;
const REAPPLY_AFTER_RESTART_MS: u32 = 500;
const REAPPLY_AFTER_DISPLAY_MS: u32 = 900;
/// Another app bar moved: settle ours again once the burst of notifications is over.
const REAPPLY_AFTER_APPBAR_MS: u32 = 150;
/// Something the takeover needs failed (saving the record, registering an app bar): try again after this.
const RETRY_AFTER_FAILURE_MS: u32 = 2000;
const LOG_LIMIT: u64 = 256 * 1024;

/// One registered app bar: a hidden window Explorer knows about, and the rectangle it was last given.
struct AppBar {
    edge: Edge,
    window: HWND,
    placed: Option<Rect>,
}

struct Guard {
    record: Record,
    reserve: plan::Reserve,
    record_path: PathBuf,
    log_path: PathBuf,
    bars: Vec<AppBar>,
    hook: Option<HWINEVENTHOOK>,
    hook_pid: u32,
    released: bool,
    /// The record on disk matches `record`. Explorer is changed only once it does, so a killed guard always leaves
    /// the original state behind for the hub to restore.
    saved: bool,
}

thread_local! {
    static GUARD: RefCell<Option<Guard>> = const { RefCell::new(None) };
}

// Read by the window procedure and the WinEvent callback, which can run re-entrantly while `GUARD` is borrowed:
// app-bar messages make Explorer send notifications back to this thread before they return.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
/// Explorer restarted and forgot every app bar: register them again on the next apply.
static REREGISTER: AtomicBool = AtomicBool::new(false);

pub fn run(args: Args) -> i32 {
    let log_path = args.record.with_file_name("taskbar-guard.log");
    let log = |message: &str| write_log(&log_path, message);

    // The reserve and the monitor rectangles are physical pixels, which only a per-monitor-aware process sees.
    // SAFETY: process-wide setting, made before any window exists.
    if let Err(error) = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } {
        log(&format!("cannot become per-monitor DPI aware ({error}); a scaled display may get a wrong reserve"));
    }

    // One guard per session. A guard that is still finishing for a previous owner gets a moment to let go.
    let mutex_name = HSTRING::from(plan::MUTEX_NAME);
    // SAFETY: a named mutex in this session's namespace; the handle lives until process exit.
    let Ok(mutex) = (unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) }) else {
        log("cannot create the session mutex");
        return EXIT_SETUP_FAILED;
    };
    // SAFETY: waiting on our own handle.
    let wait = unsafe { WaitForSingleObject(mutex, 3000) };
    if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
        log("another guard is active");
        return EXIT_BUSY;
    }

    // SAFETY: opening a process by id for SYNCHRONIZE only.
    let owner = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, args.owner) }
    {
        Ok(handle) => handle,
        Err(_) => {
            log(&format!("owner {} is gone; nothing to guard", args.owner));
            return EXIT_OWNER_GONE;
        }
    };
    let release_name = HSTRING::from(args.release.as_str());
    // SAFETY: a manual-reset named event; opens the owner's if it created it first.
    let release = match unsafe { CreateEventW(None, true, false, PCWSTR(release_name.as_ptr())) } {
        Ok(handle) => handle,
        Err(error) => {
            log(&format!("cannot open the release event: {error}"));
            return EXIT_SETUP_FAILED;
        }
    };
    let Some(window) = register_class().then(|| create_window(w!("Helios taskbar guard"))).flatten() else {
        log("cannot create the message window");
        return EXIT_SETUP_FAILED;
    };
    WINDOW.store(window.0 as isize, Ordering::Relaxed);
    // SAFETY: a constant string.
    TASKBAR_CREATED.store(unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }, Ordering::Relaxed);
    // A record left by a guard that was killed holds the true original: adopt it, or it would be lost.
    let mut record =
        std::fs::read_to_string(&args.record).ok().and_then(|text| Record::from_json(&text)).unwrap_or_default();
    record.owner_pid = args.owner;
    GUARD.with(|cell| {
        *cell.borrow_mut() = Some(Guard {
            record,
            reserve: args.reserve,
            record_path: args.record.clone(),
            log_path: log_path.clone(),
            bars: Vec::new(),
            hook: None,
            hook_pid: 0,
            released: false,
            saved: false,
        });
    });
    with_guard(|guard| guard.apply());
    log(&format!("guarding for owner {} (reserve {:?})", args.owner, args.reserve));

    let handles = [owner, release];
    let reason = loop {
        // SAFETY: both handles stay open for the loop's lifetime.
        let wait = unsafe { MsgWaitForMultipleObjects(Some(&handles), false, INFINITE, QS_ALLINPUT) };
        if wait == WAIT_OBJECT_0 {
            break "the owner ended";
        }
        if wait.0 == WAIT_OBJECT_0.0 + 1 {
            break "the owner released the taskbar";
        }
        if wait.0 == WAIT_OBJECT_0.0 + 2 {
            if pump() {
                break "the session is ending";
            }
            continue;
        }
        break "the wait failed";
    };
    with_guard(|guard| guard.restore());
    log(&format!("restored: {reason}"));
    // SAFETY: our own window and handles, released once.
    unsafe {
        let _ = DestroyWindow(window);
        let _ = CloseHandle(owner);
        let _ = CloseHandle(release);
        let _ = ReleaseMutex(mutex);
    }
    EXIT_RESTORED
}

/// Dispatches queued messages. True when the session is ending and the guard should restore and leave.
fn pump() -> bool {
    let mut msg = MSG::default();
    // SAFETY: standard message pump on this thread.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    guard_released()
}

/// Runs `action` on the guard unless it is already in use further up this thread's stack (a re-entrant message);
/// every caller is idempotent, so skipping one is harmless.
fn with_guard(action: impl FnOnce(&mut Guard)) {
    GUARD.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut()
            && let Some(guard) = guard.as_mut()
        {
            action(guard);
        }
    });
}

fn guard_released() -> bool {
    GUARD.with(|cell| cell.try_borrow().is_ok_and(|guard| guard.as_ref().is_some_and(|g| g.released)))
}

impl Guard {
    /// Switches Explorer's taskbar to auto-hide (recording the original first), hides every taskbar, and keeps the
    /// Helios app bars registered where the bar and the dock are.
    fn apply(&mut self) {
        if self.record.taskbar_state.is_none() {
            self.record.taskbar_state = Some(taskbar_state());
            self.saved = false;
        }
        if !self.saved || !self.record_path.exists() {
            self.saved = self.save_record();
        }
        if !self.saved {
            write_log(&self.log_path, "cannot save the record; Explorer's taskbar is left alone until it can be");
            schedule_reapply(RETRY_AFTER_FAILURE_MS);
            return;
        }
        if let Some(target) = self.record.taskbar_state.and_then(plan::takeover_state)
            && taskbar_state() != target
        {
            set_taskbar_state(target);
            write_log(&self.log_path, &format!("taskbar state {target:#x}"));
        }
        let mut hidden = 0;
        for bar in tray_windows() {
            // SAFETY: window queries and an asynchronous show command: Explorer can be busy for a second after a state
            // change, and the guard must stay free to notice its owner ending.
            unsafe {
                if IsWindowVisible(bar).as_bool() {
                    let _ = ShowWindowAsync(bar, SW_HIDE);
                    hidden += 1;
                }
            }
        }
        if hidden > 0 {
            write_log(&self.log_path, &format!("hid {hidden} taskbar(s)"));
        }
        self.place_bars();
        self.rehook();
    }

    /// Registers, moves or removes the Helios app bars to match the reserve on the primary monitor.
    fn place_bars(&mut self) {
        if REREGISTER.swap(false, Ordering::Relaxed) {
            self.remove_bars();
        }
        let wanted = primary_monitor().map(|monitor| plan::app_bars(monitor, self.reserve)).unwrap_or_default();
        let (keep, gone): (Vec<AppBar>, Vec<AppBar>) = std::mem::take(&mut self.bars)
            .into_iter()
            .partition(|bar| wanted.iter().any(|(edge, _)| *edge == bar.edge));
        for bar in gone {
            drop_bar(bar);
        }
        self.bars = keep;
        for (edge, proposed) in wanted {
            let index = match self.bars.iter().position(|bar| bar.edge == edge) {
                Some(index) => index,
                None => match new_bar(edge) {
                    Some(bar) => {
                        self.bars.push(bar);
                        self.bars.len() - 1
                    }
                    None => {
                        // Maximized apps would cover that edge until it is registered, so keep trying.
                        write_log(&self.log_path, &format!("cannot register the {edge:?} app bar; retrying"));
                        schedule_reapply(RETRY_AFTER_FAILURE_MS);
                        continue;
                    }
                },
            };
            let bar = &mut self.bars[index];
            let thickness = proposed[3] - proposed[1];
            let mut data = appbar_data(bar.window, edge, proposed);
            // SAFETY: a registered app bar's data, read and written by the shell.
            unsafe {
                SHAppBarMessage(ABM_QUERYPOS, &mut data);
            }
            let settled = plan::settle(edge, rect(data.rc), thickness);
            if bar.placed == Some(settled) {
                continue;
            }
            data.rc = win_rect(settled);
            // SAFETY: as above; the hidden window follows the space it reserves so Explorer's checks agree.
            unsafe {
                SHAppBarMessage(ABM_SETPOS, &mut data);
                let placed = rect(data.rc);
                let _ = SetWindowPos(
                    bar.window,
                    None,
                    placed[0],
                    placed[1],
                    placed[2] - placed[0],
                    placed[3] - placed[1],
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
            write_log(&self.log_path, &format!("{edge:?} app bar at {:?}", rect(data.rc)));
            bar.placed = Some(settled);
        }
    }

    fn remove_bars(&mut self) {
        for bar in std::mem::take(&mut self.bars) {
            drop_bar(bar);
        }
    }

    /// Follows Explorer across restarts: the hook is per process.
    fn rehook(&mut self) {
        let pid = tray_windows().first().map(|&bar| window_pid(bar)).unwrap_or(0);
        if pid == self.hook_pid && self.hook.is_some() {
            return;
        }
        if let Some(hook) = self.hook.take() {
            // SAFETY: a hook we installed.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        self.hook_pid = pid;
        if pid == 0 {
            return;
        }
        // SAFETY: an out-of-context hook delivered to this thread's message loop.
        let hook = unsafe {
            SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_show), pid, 0, WINEVENT_OUTOFCONTEXT)
        };
        self.hook = (!hook.is_invalid()).then_some(hook);
    }

    fn restore(&mut self) {
        if let Some(hook) = self.hook.take() {
            // SAFETY: a hook we installed.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        self.remove_bars();
        for bar in tray_windows() {
            // SAFETY: shows Explorer's own bars again without taking focus.
            unsafe {
                if !IsWindowVisible(bar).as_bool() {
                    let _ = ShowWindowAsync(bar, SW_SHOWNOACTIVATE);
                }
            }
        }
        if let Some(original) = self.record.taskbar_state.take()
            && taskbar_state() != original
        {
            set_taskbar_state(original);
        }
        let _ = std::fs::remove_file(&self.record_path);
    }

    /// Writes the record through a temporary file. True once it is on disk.
    fn save_record(&self) -> bool {
        let temp = self.record_path.with_extension("json.tmp");
        std::fs::write(&temp, self.record.to_json()).is_ok() && std::fs::rename(&temp, &self.record_path).is_ok()
    }
}

fn new_bar(edge: Edge) -> Option<AppBar> {
    let window = create_window(w!("Helios app bar"))?;
    let mut data = appbar_data(window, edge, [0; 4]);
    data.uCallbackMessage = WM_APPBAR;
    // SAFETY: registers our own window as an app bar.
    if unsafe { SHAppBarMessage(ABM_NEW, &mut data) } == 0 {
        // SAFETY: our own window.
        unsafe {
            let _ = DestroyWindow(window);
        }
        return None;
    }
    Some(AppBar { edge, window, placed: None })
}

fn drop_bar(bar: AppBar) {
    let mut data = appbar_data(bar.window, bar.edge, [0; 4]);
    // SAFETY: unregisters and destroys our own app-bar window.
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut data);
        let _ = DestroyWindow(bar.window);
    }
}

fn appbar_data(window: HWND, edge: Edge, area: Rect) -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: window,
        uEdge: match edge {
            Edge::Top => ABE_TOP,
            Edge::Bottom => ABE_BOTTOM,
        },
        rc: win_rect(area),
        ..Default::default()
    }
}

/// `ABS_AUTOHIDE` / `ABS_ALWAYSONTOP` of Explorer's taskbar.
fn taskbar_state() -> u32 {
    let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
    // SAFETY: a read-only query.
    unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) as u32 }
}

fn set_taskbar_state(state: u32) {
    let mut data = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: tray_windows().first().copied().unwrap_or_default(),
        lParam: LPARAM(state as isize),
        ..Default::default()
    };
    // SAFETY: sets the taskbar's own state, as the taskbar settings page does.
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut data);
    }
}

unsafe extern "system" fn on_show(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if object != OBJID_WINDOW.0 || !tray_windows().contains(&hwnd) {
        return;
    }
    // SAFETY: posting to our own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), WM_REHIDE, WPARAM(0), LPARAM(0));
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let taskbar_created = TASKBAR_CREATED.load(Ordering::Relaxed);
    let main = window == main_window();
    match message {
        WM_REHIDE => with_guard(Guard::apply),
        WM_APPBAR if wparam.0 as u32 == ABN_POSCHANGED => schedule_reapply(REAPPLY_AFTER_APPBAR_MS),
        WM_APPBAR => {}
        WM_DISPLAYCHANGE if main => schedule_reapply(REAPPLY_AFTER_DISPLAY_MS),
        WM_TIMER if wparam.0 == TIMER_REAPPLY => {
            // SAFETY: our own timer.
            unsafe {
                let _ = KillTimer(Some(window), TIMER_REAPPLY);
            }
            with_guard(Guard::apply);
        }
        WM_ENDSESSION if wparam.0 != 0 => with_guard(|guard| guard.released = true),
        _ if main && message != 0 && message == taskbar_created => {
            REREGISTER.store(true, Ordering::Relaxed);
            schedule_reapply(REAPPLY_AFTER_RESTART_MS);
        }
        // SAFETY: default handling for everything else.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

fn main_window() -> HWND {
    HWND(WINDOW.load(Ordering::Relaxed) as *mut c_void)
}

fn schedule_reapply(delay_ms: u32) {
    // SAFETY: a timer on our own window; setting it again restarts the countdown, which coalesces bursts.
    unsafe {
        SetTimer(Some(main_window()), TIMER_REAPPLY, delay_ms, None);
    }
}

const CLASS: PCWSTR = w!("HeliosTaskbarGuard");

fn register_class() -> bool {
    // SAFETY: registers this process's window class once.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return false };
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: HINSTANCE(module.0),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class) != 0
    }
}

/// A hidden top-level window (not message-only: those never receive broadcasts such as `TaskbarCreated`, and an app
/// bar must be a real window).
fn create_window(title: PCWSTR) -> Option<HWND> {
    // SAFETY: creates a window of our class owned by this thread; it is never shown.
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            title,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        )
        .ok()
    }
}

/// Explorer's primary and secondary taskbars.
fn tray_windows() -> Vec<HWND> {
    let mut bars = Vec::new();
    // SAFETY: window lookups by class name.
    unsafe {
        if let Ok(primary) = FindWindowExW(None, None, w!("Shell_TrayWnd"), PCWSTR::null()) {
            bars.push(primary);
        }
        let mut after: Option<HWND> = None;
        while let Ok(next) = FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), PCWSTR::null()) {
            if next.is_invalid() || bars.contains(&next) {
                break;
            }
            bars.push(next);
            after = Some(next);
        }
    }
    bars.retain(|&bar| {
        // SAFETY: validity check.
        unsafe { IsWindow(Some(bar)).as_bool() }
    });
    bars
}

fn window_pid(window: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: writes the owning process id.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut pid));
    }
    pid
}

/// The primary monitor's full rectangle, in physical pixels.
fn primary_monitor() -> Option<Rect> {
    // SAFETY: monitor queries.
    unsafe {
        // Windows puts the primary monitor's top-left corner at (0, 0) of the virtual screen, so that point always lies on it.
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(monitor, &mut info).as_bool().then(|| rect(info.rcMonitor))
    }
}

fn rect(r: RECT) -> Rect {
    [r.left, r.top, r.right, r.bottom]
}

fn win_rect(r: Rect) -> RECT {
    RECT { left: r[0], top: r[1], right: r[2], bottom: r[3] }
}

fn write_log(path: &Path, message: &str) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LOG_LIMIT) {
        let _ = std::fs::remove_file(path);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{}.{:03} pid={} {message}", now.as_secs(), now.subsec_millis(), std::process::id());
    }
}
