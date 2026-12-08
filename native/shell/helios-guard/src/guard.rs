//! The Win32 side of the guard. Everything runs on one thread: a hidden top-level window receives the broadcasts
//! (`TaskbarCreated`, `WM_DISPLAYCHANGE`, `WM_ENDSESSION`) and the out-of-context WinEvent hook, while
//! `MsgWaitForMultipleObjects` waits for the owner process to end or the release event.

use crate::plan::{self, Args, Record, Rect, SavedArea};
use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{
    CloseHandle, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    ReleaseMutex, WaitForSingleObject,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_SHOW, FindWindowExW,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, KillTimer, MSG, MsgWaitForMultipleObjects, OBJID_WINDOW,
    PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT, RegisterClassW, RegisterWindowMessageW, SPI_SETWORKAREA,
    SPIF_SENDCHANGE, SW_HIDE, SW_SHOWNOACTIVATE, SetTimer, ShowWindow, SystemParametersInfoW, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WM_APP, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

const EXIT_RESTORED: i32 = 0;
const EXIT_BUSY: i32 = 3;
const EXIT_OWNER_GONE: i32 = 4;
const EXIT_SETUP_FAILED: i32 = 5;

/// A taskbar that Explorer showed again: hide it on the next message, not inside the WinEvent callback.
const WM_REHIDE: u32 = WM_APP + 1;
/// Re-apply after Explorer has finished rebuilding its bars (a restart or a display change arrives in bursts).
const TIMER_REAPPLY: usize = 1;
const REAPPLY_AFTER_RESTART_MS: u32 = 500;
const REAPPLY_AFTER_DISPLAY_MS: u32 = 900;
const LOG_LIMIT: u64 = 256 * 1024;

struct Guard {
    record: Record,
    record_path: PathBuf,
    hook: Option<HWINEVENTHOOK>,
    hook_pid: u32,
    released: bool,
}

thread_local! {
    static GUARD: RefCell<Option<Guard>> = const { RefCell::new(None) };
}

// Read by the window procedure and the WinEvent callback, which can run re-entrantly while `GUARD` is borrowed:
// `SPIF_SENDCHANGE` broadcasts `WM_SETTINGCHANGE` synchronously, to this window too.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

pub fn run(args: Args) -> i32 {
    let log_path = args.record.with_file_name("taskbar-guard.log");
    let log = |message: &str| write_log(&log_path, message);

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
    let release_name = HSTRING::from(plan::release_event_name(args.owner));
    // SAFETY: a manual-reset named event; opens the owner's if it created it first.
    let release = match unsafe { CreateEventW(None, true, false, PCWSTR(release_name.as_ptr())) } {
        Ok(handle) => handle,
        Err(error) => {
            log(&format!("cannot open the release event: {error}"));
            return EXIT_SETUP_FAILED;
        }
    };
    let window = match create_window() {
        Some(window) => window,
        None => {
            log("cannot create the message window");
            return EXIT_SETUP_FAILED;
        }
    };
    WINDOW.store(window.0 as isize, Ordering::Relaxed);
    // SAFETY: a constant string.
    TASKBAR_CREATED.store(unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }, Ordering::Relaxed);
    // A record left by a guard that was killed holds the true originals: adopt them, or they would be lost.
    let mut record =
        std::fs::read_to_string(&args.record).ok().and_then(|text| Record::from_json(&text)).unwrap_or_default();
    record.owner_pid = args.owner;
    GUARD.with(|cell| {
        *cell.borrow_mut() =
            Some(Guard { record, record_path: args.record.clone(), hook: None, hook_pid: 0, released: false });
    });
    with_guard(|guard| guard.apply());
    log(&format!("guarding for owner {}", args.owner));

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
    /// Hides every visible taskbar and expands every work area a taskbar still reserves, recording originals first.
    fn apply(&mut self) {
        for bar in tray_windows() {
            // SAFETY: plain window queries and a show command on Explorer's top-level window.
            unsafe {
                if IsWindowVisible(bar).as_bool() {
                    let _ = ShowWindow(bar, SW_HIDE);
                }
            }
        }
        let expand = plan::to_expand(&monitors());
        let mut changed = false;
        for area in &expand {
            changed |= self.record.remember(*area);
        }
        if changed || !self.record_path.exists() {
            self.save_record();
        }
        for area in expand {
            set_work_area(area.monitor);
        }
        self.rehook();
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
        for bar in tray_windows() {
            // SAFETY: shows Explorer's own bars again without taking focus.
            unsafe {
                if !IsWindowVisible(bar).as_bool() {
                    let _ = ShowWindow(bar, SW_SHOWNOACTIVATE);
                }
            }
        }
        let current: Vec<Rect> = monitors().iter().map(|m| m.monitor).collect();
        for area in plan::to_restore(&self.record.work_areas, &current) {
            set_work_area(area.work);
        }
        self.record.work_areas.clear();
        let _ = std::fs::remove_file(&self.record_path);
    }

    fn save_record(&self) {
        let temp = self.record_path.with_extension("json.tmp");
        if std::fs::write(&temp, self.record.to_json()).is_ok() {
            let _ = std::fs::rename(&temp, &self.record_path);
        }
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
    let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut c_void);
    // SAFETY: posting to our own window.
    unsafe {
        let _ = PostMessageW(Some(window), WM_REHIDE, WPARAM(0), LPARAM(0));
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let taskbar_created = TASKBAR_CREATED.load(Ordering::Relaxed);
    match message {
        WM_REHIDE => with_guard(Guard::apply),
        WM_DISPLAYCHANGE => schedule_reapply(window, REAPPLY_AFTER_DISPLAY_MS),
        WM_TIMER if wparam.0 == TIMER_REAPPLY => {
            // SAFETY: our own timer.
            unsafe {
                let _ = KillTimer(Some(window), TIMER_REAPPLY);
            }
            with_guard(Guard::apply);
        }
        WM_ENDSESSION if wparam.0 != 0 => with_guard(|guard| guard.released = true),
        _ if message != 0 && message == taskbar_created => schedule_reapply(window, REAPPLY_AFTER_RESTART_MS),
        // SAFETY: default handling for everything else.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

fn schedule_reapply(window: HWND, delay_ms: u32) {
    // SAFETY: a timer on our own window; setting it again restarts the countdown, which coalesces bursts.
    unsafe {
        SetTimer(Some(window), TIMER_REAPPLY, delay_ms, None);
    }
}

/// A hidden top-level window (not message-only: those never receive broadcasts such as `TaskbarCreated`).
fn create_window() -> Option<HWND> {
    // SAFETY: registers a class and creates a window owned by this thread.
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        let instance = HINSTANCE(module.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: w!("HeliosTaskbarGuard"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return None;
        }
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("HeliosTaskbarGuard"),
            w!("Helios taskbar guard"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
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

fn monitors() -> Vec<SavedArea> {
    unsafe extern "system" fn visit(
        monitor: HMONITOR,
        _dc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> windows::core::BOOL {
        // SAFETY: `data` is the Vec passed below, alive for the enumeration.
        let list = unsafe { &mut *(data.0 as *mut Vec<SavedArea>) };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: a monitor handle from the enumeration.
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            list.push(SavedArea { monitor: rect(info.rcMonitor), work: rect(info.rcWork) });
        }
        true.into()
    }
    let mut list: Vec<SavedArea> = Vec::new();
    // SAFETY: the callback only touches `list`.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(visit), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

fn rect(r: RECT) -> Rect {
    [r.left, r.top, r.right, r.bottom]
}

fn set_work_area(area: Rect) {
    let mut value = RECT { left: area[0], top: area[1], right: area[2], bottom: area[3] };
    // SAFETY: SPI_SETWORKAREA reads one RECT.
    unsafe {
        let _ =
            SystemParametersInfoW(SPI_SETWORKAREA, 0, Some(&mut value as *mut RECT as *mut c_void), SPIF_SENDCHANGE);
    }
}

fn write_log(path: &Path, message: &str) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LOG_LIMIT) {
        let _ = std::fs::remove_file(path);
    }
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{seconds} pid={} {message}", std::process::id());
    }
}
