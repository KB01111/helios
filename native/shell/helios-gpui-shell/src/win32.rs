//! Windows plumbing the shell needs beyond what GPUI does: window styles, DWM, the user's SID and data folder,
//! launching, power actions, locale, system counters, running windows and app icons.
//!
//! Every call here is a documented Win32 or shell API; nothing hooks into other processes. Anything slow (COM
//! enumeration, icon extraction) runs on a worker thread, never on GPUI's thread.

use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, HWND, LPARAM, LocalFree, MAX_PATH, RECT, SIZE, WPARAM};
use windows::Win32::Globalization::{GetDateFormatEx, GetLocaleInfoEx, LOCALE_STIMEFORMAT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CLOAKED, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    GetDIBits, GetObjectW, HGDIOBJ,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenIntegrityLevel, TokenUser,
};
use windows::Win32::Storage::EnhancedStorage::PKEY_Link_TargetParsingPath;
use windows::Win32::Storage::Packaging::Appx::{GetApplicationUserModelId, GetCurrentPackageFamilyName};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetSystemTimes, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2, IShellItemImageFactory,
    KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderItem, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, EnumWindows, GA_ROOTOWNER,
    GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    IsZoomed, MSG, OBJID_WINDOW, PostMessageW, PostThreadMessageW, SC_MONITORPOWER, SM_CXSCREEN, SM_CYSCREEN,
    SPI_GETCLIENTAREAANIMATION, SPI_GETDESKWALLPAPER, SW_RESTORE, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, ShowWindowAsync, SystemParametersInfoW, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_HOTKEY, WM_QUIT, WM_SYSCOMMAND, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};

#[path = "window_list.rs"]
mod window_list;
use window_list::update_switcher_title;

fn wide_to_string(text: PWSTR) -> String {
    // SAFETY: callers pass a NUL-terminated string returned by Windows.
    unsafe { text.to_string().unwrap_or_default() }
}

/// The string SID of the user running this process, for example `S-1-5-21-…`.
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: standard token query; every handle and buffer is released before returning.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut length = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut length);
        let mut buffer = vec![0u8; length as usize];
        let ok = GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), length, &mut length);
        let _ = CloseHandle(token);
        ok?;
        let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let sid = wide_to_string(text);
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(sid)
    }
}

/// The mandatory integrity level of a process (its label's last sub-authority: 0x2000 medium, 0x3000 high), or `None`
/// when its token cannot be read.
fn integrity_level(process: HANDLE) -> Option<u32> {
    // SAFETY: standard token query; the token handle is closed and the buffer outlives every read of it.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut length = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut length);
        let mut buffer = vec![0u8; length as usize];
        let ok = GetTokenInformation(token, TokenIntegrityLevel, Some(buffer.as_mut_ptr().cast()), length, &mut length);
        let _ = CloseHandle(token);
        ok.ok()?;
        let label = &*(buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>());
        let count = *GetSidSubAuthorityCount(label.Label.Sid);
        Some(*GetSidSubAuthority(label.Label.Sid, u32::from(count.checked_sub(1)?)))
    }
}

/// Whether keyboard input this process synthesizes reaches `hwnd`. Windows drops `SendInput` aimed at a window of a
/// higher integrity level (an elevated app) without reporting it, so the caller must ask first. A process whose level
/// cannot be read is treated as higher: from a normal process that is almost always why.
pub fn input_reaches(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    // SAFETY: plain window and process queries; the process handle is closed before returning.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return true;
        }
        let Some(ours) = integrity_level(GetCurrentProcess()) else {
            return false;
        };
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let theirs = integrity_level(process);
        let _ = CloseHandle(process);
        theirs.is_some_and(|theirs| theirs <= ours)
    }
}

/// A security descriptor that grants the pipe to the current user only, like Helios Core's.
pub struct PipeSecurity {
    descriptor: PSECURITY_DESCRIPTOR,
    attributes: SECURITY_ATTRIBUTES,
}

// The descriptor is immutable after creation and only read by CreateNamedPipeW.
unsafe impl Send for PipeSecurity {}
unsafe impl Sync for PipeSecurity {}

impl PipeSecurity {
    pub fn current_user() -> io::Result<Self> {
        let sddl = HSTRING::from(format!("D:P(A;;GA;;;{})", current_user_sid()?));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `sddl` is NUL-terminated; the descriptor is freed in Drop.
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut descriptor, None)? };
        Ok(Self {
            descriptor,
            attributes: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: BOOL(0),
            },
        })
    }

    /// For `ServerOptions::create_with_security_attributes_raw`. Valid while `self` lives.
    pub fn as_raw(&self) -> *mut c_void {
        (&self.attributes as *const SECURITY_ATTRIBUTES).cast_mut().cast()
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(Some(HLOCAL(self.descriptor.0))) };
    }
}

/// Where `theme.json` and `shell-state.json` live: the hub's own data folder, so both read the same files.
/// Inside the MSIX that is the package's LocalState. Unpackaged, it is the installed hub's LocalState when there is one,
/// else `%LOCALAPPDATA%\HeliosLauncher`, the same fallback the hub uses. `--data-dir` or `HELIOS_DATA_DIR` overrides all.
pub fn data_dir(explicit: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = explicit.or_else(|| std::env::var_os("HELIOS_DATA_DIR").map(PathBuf::from)) {
        return dir;
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    if let Some(family) = package_family_name() {
        return local.join("Packages").join(family).join("LocalState");
    }
    // Unpackaged (the usual case for the shell): share the installed hub's folder so both read one theme.json.
    hub_local_state(&local.join("Packages")).unwrap_or_else(|| local.join("HeliosLauncher"))
}

/// The packaged hub's identity name; its family name adds `_<publisher hash>`.
const HUB_PACKAGE_NAME: &str = "KB01111.HeliosLauncher_";

/// `<Packages>\KB01111.HeliosLauncher_<hash>\LocalState` when the hub is installed (the first by name if a
/// development and a release package are both present).
fn hub_local_state(packages: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(packages)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(HUB_PACKAGE_NAME))
        .map(|entry| entry.path().join("LocalState"))
        .filter(|state| state.is_dir())
        .collect();
    found.sort();
    found.into_iter().next()
}

fn package_family_name() -> Option<String> {
    let mut length = 0u32;
    // SAFETY: the first call asks for the length; the second fills a buffer of that length.
    unsafe {
        let _ = GetCurrentPackageFamilyName(&mut length, None);
        if length == 0 {
            return None;
        }
        let mut buffer = vec![0u16; length as usize];
        if GetCurrentPackageFamilyName(&mut length, Some(PWSTR(buffer.as_mut_ptr()))).is_err() {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..length.saturating_sub(1) as usize]))
    }
}

/// The double-click time the person set, in milliseconds.
pub fn double_click_ms() -> u32 {
    // SAFETY: reads a system setting.
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() }
}

/// A point in the window (logical pixels, as GPUI lays out) in screen pixels.
pub fn to_screen(window: &gpui::Window, at: gpui::Point<gpui::Pixels>) -> Option<(i32, i32)> {
    let hwnd = hwnd_of(window)?;
    let scale = window.scale_factor();
    let mut point = windows::Win32::Foundation::POINT {
        x: (at.x.as_f32() * scale).round() as i32,
        y: (at.y.as_f32() * scale).round() as i32,
    };
    // SAFETY: converts a client point of the shell's own window.
    unsafe { windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut point) }.as_bool().then_some((point.x, point.y))
}

pub fn hwnd_of(window: &gpui::Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut c_void)),
        _ => None,
    }
}

/// Physical pixels between the current work area and the monitor's bottom edge.
pub fn bottom_work_area_offset(hwnd: HWND) -> i32 {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: read-only monitor query; info has the size GetMonitorInfoW expects.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            return (info.rcMonitor.bottom - info.rcWork.bottom).max(0);
        }
    }
    0
}

/// Desktop mode keeps the shell out of Alt+Tab and the taskbar (it is the desktop, not an app) and squares its
/// corners against the monitor edge; the preview window is an ordinary rounded app window. Both drop DWM's 1px
/// accent border, which otherwise draws a light line around the glass.
pub fn style_shell_window(hwnd: HWND, desktop: bool) {
    style_shell_window_only(hwnd, desktop);
    set_edge_swipes(hwnd, !desktop);
    crate::zorder::set_desktop(hwnd, desktop);
}

/// Whether Windows' own edge swipes act over the window while it fills the screen. The full-screen shell turns them
/// off and answers edge swipes itself (`edge.rs`); other apps keep them.
pub fn set_edge_swipes(hwnd: HWND, system: bool) {
    use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
    use windows::Win32::Storage::EnhancedStorage::PKEY_EdgeGesture_DisableTouchWhenFullscreen;
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Variant::VT_BOOL;
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
    let value = PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BOOL,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 { boolVal: if system { VARIANT_FALSE } else { VARIANT_TRUE } },
            }),
        },
    };
    // SAFETY: our own window's property store; a VT_BOOL value owns nothing to free.
    unsafe {
        if let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) {
            let _ = store.SetValue(&PKEY_EdgeGesture_DisableTouchWhenFullscreen, &value);
        }
    }
}

/// The styles alone, for windows whose z-order is managed elsewhere (the secondary displays' desktops).
pub fn style_shell_window_only(hwnd: HWND, desktop: bool) {
    // SAFETY: plain style and attribute updates on our own window.
    unsafe {
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if desktop {
            // The desktop is wallpaper, not a full-screen game. Standalone
            // Smooth also honors this window property when testing coverage.
            let _ = windows::Win32::UI::WindowsAndMessaging::SetPropW(
                hwnd,
                windows::core::w!("NonRudeHWND"),
                Some(HANDLE(std::ptr::dangling_mut())),
            );
            ex = (ex | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0;
        } else {
            let _ = windows::Win32::UI::WindowsAndMessaging::RemovePropW(hwnd, windows::core::w!("NonRudeHWND"));
            ex = (ex | WS_EX_APPWINDOW.0) & !WS_EX_TOOLWINDOW.0;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
        const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
        let none = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&none as *const u32).cast(), 4);
        let corners = if desktop { DWMWCP_DONOTROUND } else { DWMWCP_ROUND };
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corners as *const _ as *const c_void, 4);
    }
}

/// Clicking the shell's quick controls must not pull focus from the window the user is working in.
#[allow(dead_code)]
pub fn set_no_activate(hwnd: HWND, enabled: bool) {
    // SAFETY: style update on our own window.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let ex = if enabled { ex | WS_EX_NOACTIVATE.0 } else { ex & !WS_EX_NOACTIVATE.0 };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
    }
}

/// Opens Windows' own Shut Down Windows dialog (sleep, restart, shut down, sign out, switch user, as Alt+F4 on the
/// desktop does) through `IShellDispatch::ShutdownWindows`. Runs on a short-lived COM thread of its own, so the UI
/// thread's apartment does not matter; waits up to 2 s for the call's result.
pub fn shut_down_dialog() -> io::Result<()> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{IShellDispatch, Shell};
    let (done, result) = std::sync::mpsc::sync_channel::<windows::core::Result<()>>(1);
    std::thread::Builder::new().name("helios-shut-down-dialog".into()).spawn(move || {
        // SAFETY: COM is initialized on this thread for the call and uninitialized after it.
        unsafe {
            let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let outcome = CoCreateInstance::<_, IShellDispatch>(&Shell, None, CLSCTX_INPROC_SERVER)
                .and_then(|shell| shell.ShutdownWindows());
            let _ = done.send(outcome);
            if initialized {
                CoUninitialize();
            }
        }
    })?;
    match result.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(outcome) => outcome.map_err(io::Error::other),
        // Still working: the dialog is on its way.
        Err(_) => Ok(()),
    }
}

/// Opens a file, folder, URL, protocol or `shell:AppsFolder\…` target. `verb` is `None` for the default action
/// or `Some("runas")` to run elevated (Windows shows its own consent prompt).
pub fn shell_open(
    target: impl AsRef<std::ffi::OsStr>,
    verb: Option<&str>,
    parameters: Option<&str>,
    directory: Option<&Path>,
) -> io::Result<()> {
    // From the OS string itself: a file name with an unpaired surrogate must reach Windows unchanged.
    let target = HSTRING::from(target.as_ref());
    let verb = verb.map(HSTRING::from);
    let parameters = parameters.map(HSTRING::from);
    let directory = directory.map(|d| HSTRING::from(d.as_os_str()));
    let pcw = |s: &Option<HSTRING>| s.as_ref().map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr()));
    // SAFETY: all strings outlive the call.
    let result = unsafe { ShellExecuteW(None, pcw(&verb), &target, pcw(&parameters), pcw(&directory), SW_SHOWNORMAL) };
    // ShellExecute reports success as a value above 32.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!("ShellExecute returned {}", result.0 as usize)))
    }
}

/// Opens Settings in the WinUI 3 hub. Protocol activation starts the hub if it is closed, and the hub's
/// single-instance redirect brings an open one forward, so this works with or without the pipe.
pub fn open_hub_settings(page: Option<&str>) -> io::Result<()> {
    let uri = match page {
        Some(page) if page.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => {
            format!("helios-launcher://settings/{page}")
        }
        _ => "helios-launcher://settings".to_string(),
    };
    shell_open(&uri, None, None, None)
}

pub fn lock() -> io::Result<()> {
    // SAFETY: no arguments.
    unsafe { LockWorkStation().map_err(io::Error::other) }
}

/// Turns the displays off (they wake on input). Posted, so a slow monitor driver never stalls the shell.
pub fn display_off(hwnd: HWND) {
    // SAFETY: a standard system command to our own window, which passes it to DefWindowProc.
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
    }
}

/// Local hour and minute.
pub fn local_time() -> (u32, u32) {
    // SAFETY: no arguments.
    let now = unsafe { GetLocalTime() };
    (u32::from(now.wHour), u32::from(now.wMinute))
}

pub fn local_month() -> crate::clock::Month {
    // SAFETY: GetLocalTime takes no arguments.
    let now = unsafe { GetLocalTime() };
    crate::clock::Month::new(now.wYear, now.wMonth, now.wDay, now.wDayOfWeek)
}

/// Today's date in the user's language, for example `fredag, 4 december`.
pub fn localized_date() -> String {
    let mut buffer = [0u16; 128];
    // SAFETY: a null locale name means the user default; the buffer length is passed with it.
    let length = unsafe {
        GetDateFormatEx(PCWSTR::null(), Default::default(), None, w!("dddd, d MMMM"), Some(&mut buffer), PCWSTR::null())
    };
    if length <= 1 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize - 1])
}

/// Whether the user's time format is 24-hour (`H` rather than `h`).
pub fn uses_24_hour_clock() -> bool {
    let mut buffer = [0u16; 80];
    // SAFETY: as above.
    let length = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_STIMEFORMAT, Some(&mut buffer)) };
    if length <= 1 {
        return true;
    }
    String::from_utf16_lossy(&buffer[..length as usize - 1]).contains('H')
}

/// CPU busy share between two calls, and memory in use. One instance per sampler.
#[derive(Default)]
pub struct Vitals {
    last: Option<(u64, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VitalsSample {
    pub cpu: f32,
    pub memory: f32,
    pub memory_used_gb: f32,
    pub memory_total_gb: f32,
}

impl Vitals {
    pub fn sample(&mut self) -> Option<VitalsSample> {
        let (mut idle, mut kernel, mut user) = Default::default();
        // SAFETY: out-pointers to locals.
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()? };
        let ticks =
            |t: windows::Win32::Foundation::FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        let (idle, total) = (ticks(idle), ticks(kernel) + ticks(user)); // Kernel time includes idle time.
        let cpu = match self.last.replace((idle, total)) {
            Some((last_idle, last_total)) if total > last_total => {
                1.0 - (idle - last_idle) as f32 / (total - last_total) as f32
            }
            _ => 0.0,
        };
        let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: dwLength is set as the API requires.
        unsafe { GlobalMemoryStatusEx(&mut memory).ok()? };
        let gb = |bytes: u64| bytes as f32 / (1024.0 * 1024.0 * 1024.0);
        Some(VitalsSample {
            cpu: cpu.clamp(0.0, 1.0),
            memory: memory.dwMemoryLoad as f32 / 100.0,
            memory_used_gb: gb(memory.ullTotalPhys - memory.ullAvailPhys),
            memory_total_gb: gb(memory.ullTotalPhys),
        })
    }
}

/// One top-level app window, as Alt+Tab would list it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub exe: String,
    pub app_id: Option<String>,
    pub title: String,
    pub focused: bool,
    pub minimized: bool,
}

/// Cheap eligibility check shared by the dock's scan and the input hook's preflight.
fn task_slot(hwnd: HWND, own_pid: u32, title: &mut [u16; 256]) -> Option<(u32, usize)> {
    // SAFETY: all queries accept a stale handle; no application messages are sent to the candidate.
    unsafe {
        if crate::tiler_win32::parking::owner(hwnd) != 0
            || hwnd == windows::Win32::UI::WindowsAndMessaging::GetShellWindow()
            || !IsWindowVisible(hwnd).as_bool()
        {
            return None;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid());
        // Reject dialogs/tool overlays before any DWM or text work. The initial check assumes a title.
        if !window_list::listed(owned, true, ex, 0) {
            return None;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4).is_ok() && cloaked != 0 {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return None;
        }
        let length = GetWindowTextW(hwnd, title).max(0);
        let style =
            if length == 0 && ex & WS_EX_APPWINDOW.0 == 0 { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 } else { 0 };
        window_list::listed(owned, length > 0, ex, style).then_some((pid, length as usize))
    }
}

/// Resolve an active modal to its nearest listed app, preserving an owned APPWINDOW as its own task. Fall back to
/// the root owner if no listed ancestor exists (e.g. Helios itself or a non-task window). Never resolve icons or COM.
pub fn task_owner(window: HWND) -> HWND {
    // SAFETY: all queries accept stale/invalid HWNDs, and nearest_task bounds the ownership walk.
    unsafe {
        let own_pid = GetCurrentProcessId();
        window_list::nearest_task(
            window,
            |candidate| task_slot(candidate, own_pid, &mut [0u16; 256]).is_some(),
            |candidate| GetWindow(candidate, GW_OWNER).ok().filter(|owner| !owner.is_invalid()),
        )
        .unwrap_or_else(|| GetAncestor(window, GA_ROOTOWNER))
    }
}

/// Stops at the first viable destination. The hook never resolves process identities, icons or GPUI state.
pub fn has_switch_target(origin: HWND) -> bool {
    struct Probe {
        own_pid: u32,
        origin: HWND,
        found: bool,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: EnumWindows runs synchronously with a pointer to this probe.
        let probe = unsafe { &mut *(data.0 as *mut Probe) };
        probe.found = hwnd != probe.origin && task_slot(hwnd, probe.own_pid, &mut [0u16; 256]).is_some();
        BOOL(i32::from(!probe.found))
    }
    // SAFETY: the stack probe outlives the callback. Use the same task as the dock and switcher if a dialog has focus.
    unsafe {
        let mut probe = Probe { own_pid: GetCurrentProcessId(), origin: task_owner(origin), found: false };
        let _ = EnumWindows(Some(visit), LPARAM(&mut probe as *mut Probe as isize));
        probe.found
    }
}

/// Visible, uncloaked app windows (including titled or explicitly framed titleless apps), excluding this process.
/// The shell cloaks windows that live on another virtual desktop, so the dock and switcher follow the current desktop
/// without asking `IVirtualDesktopManager`.
pub fn task_windows() -> Vec<TaskWindow> {
    struct Scan {
        own_pid: u32,
        foreground: HWND,
        found: Vec<TaskWindow>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam is the &mut Scan passed to EnumWindows below, alive for the whole enumeration.
        let scan = unsafe { &mut *(lparam.0 as *mut Scan) };
        // SAFETY: read-only queries on a window handle Windows just gave us; a stale handle only fails them.
        unsafe {
            let mut title = [0u16; 256];
            let Some((pid, length)) = task_slot(hwnd, scan.own_pid, &mut title) else { return BOOL(1) };
            let Some((exe, app_id)) = process_identity(pid) else { return BOOL(1) };
            let app_id = app_id.or_else(|| {
                if std::path::Path::new(&exe).file_name()?.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
                    frame_app_id(hwnd)
                } else {
                    None
                }
            });
            let title = if length == 0 {
                window_list::fallback_title(&exe, app_id.as_deref()).to_owned()
            } else {
                String::from_utf16_lossy(&title[..length])
            };
            // Exactly one task owns the foreground, including independently listed owned app windows.
            let focused = scan.foreground == hwnd;
            scan.found.push(TaskWindow {
                hwnd: hwnd.0 as isize,
                pid,
                exe,
                app_id,
                title,
                focused,
                minimized: IsIconic(hwnd).as_bool(),
            });
        }
        BOOL(1)
    }
    // SAFETY: the callback only touches `scan`, which outlives EnumWindows.
    unsafe {
        let mut scan =
            Scan { own_pid: GetCurrentProcessId(), foreground: task_owner(GetForegroundWindow()), found: Vec::new() };
        let _ = EnumWindows(Some(visit), LPARAM(&mut scan as *mut Scan as isize));
        scan.found
    }
}

impl TaskWindow {
    pub fn switchable(&self) -> bool {
        let hwnd = HWND(self.hwnd as *mut c_void);
        // SAFETY: no arguments or a window handle. Match the process as HWNDs can be reused.
        task_slot(hwnd, unsafe { GetCurrentProcessId() }, &mut [0u16; 256]).is_some_and(|(pid, _)| pid == self.pid)
    }

    /// Refresh only the selected switcher window. Eligibility probes for the
    /// other windows continue to avoid title allocations.
    pub fn refresh_switcher_details(&mut self) -> bool {
        let hwnd = HWND(self.hwnd as *mut c_void);
        let mut title = [0u16; 256];
        // SAFETY: GetCurrentProcessId has no arguments; task_slot validates this HWND and PID.
        let Some((pid, length)) = task_slot(hwnd, unsafe { GetCurrentProcessId() }, &mut title) else { return false };
        if pid != self.pid {
            return false;
        }
        // SAFETY: IsIconic queries only a window handle and accepts stale handles.
        let minimized = unsafe { IsIconic(hwnd).as_bool() };
        let fallback = window_list::fallback_title(&self.exe, self.app_id.as_deref());
        let changed_title = update_switcher_title(&mut self.title, &title[..length], fallback);
        let changed = changed_title || self.minimized != minimized;
        self.minimized = minimized;
        changed
    }

    /// Ask just this top-level window to close. The application can prompt,
    /// cancel or minimize to the tray without blocking the shell's UI thread.
    pub fn request_close(&self) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::WM_CLOSE;
        if !self.switchable() {
            return false;
        }
        let Some(hwnd) = self.live_handle() else { return false };
        // SAFETY: this is a validated task HWND. WM_CLOSE carries no pointers.
        unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() }
    }

    /// Validate the stored HWND before using it, including after a coalesced window event.
    pub fn live_handle(&self) -> Option<HWND> {
        let hwnd = HWND(self.hwnd as *mut c_void);
        let mut pid = 0;
        // SAFETY: these queries accept stale window handles and fail for a destroyed window.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            (pid == self.pid && IsWindowVisible(hwnd).as_bool()).then_some(hwnd)
        }
    }
}

/// Brings the shell window forward, restoring it if minimized.
pub fn present_window(hwnd: HWND) {
    crate::zorder::raise();
    // SAFETY: plain window management calls on our own HWND.
    let activated = unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd).as_bool()
    };
    if !activated {
        // Windows refused the foreground, so no deactivation will clear the permission: drop it now, or a later click
        // on the desktop would raise it over apps.
        crate::zorder::settle(hwnd);
    }
}

/// Brings forward a dock window, restoring it if minimized.
pub fn focus_task_window(window: &TaskWindow) -> bool {
    let Some(hwnd) = window.live_handle() else { return false };
    // SAFETY: plain window management calls; a stale handle only makes them fail.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd).as_bool()
    }
}

/// The window is the foreground window (it gets the keyboard and the controller).
pub fn is_foreground(hwnd: HWND) -> bool {
    // SAFETY: no arguments; returns a handle or null.
    unsafe { GetForegroundWindow() == hwnd }
}

/// Brings the shell's own window to the front (restoring it if minimized), for the Quick Access shortcut.
/// Windows lets the process that received the hotkey take the foreground.
pub fn bring_forward(hwnd: HWND) {
    crate::zorder::raise();
    // SAFETY: window management calls on our own window.
    let activated = unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        // The desktop can still own keyboard focus after a popup closes even
        // though it has settled behind apps. Activation alone is then a no-op.
        if GetForegroundWindow() == hwnd {
            use windows::Win32::UI::WindowsAndMessaging::{
                HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
            };
            SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE).is_ok()
        } else {
            SetForegroundWindow(hwnd).as_bool()
        }
    };
    if !activated {
        // As in `present_window`: a refused activation must not leave the shell allowed to come forward.
        crate::zorder::settle(hwnd);
    }
}

/// Gives the foreground back to a window the shell was summoned from, when it still exists and is visible.
pub fn restore_foreground(hwnd: isize) {
    let hwnd = HWND(hwnd as *mut c_void);
    // SAFETY: these calls accept stale handles and fail for a destroyed window.
    unsafe {
        if IsWindow(Some(hwnd)).as_bool() && IsWindowVisible(hwnd).as_bool() {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// The Quick Access shortcut's thread. Dropping it unregisters the shortcut.
pub struct HotkeyThread {
    thread_id: u32,
}

impl Drop for HotkeyThread {
    fn drop(&mut self) {
        // SAFETY: posting WM_QUIT to our own message-loop thread.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// Returns `true` when no other app has globally registered `hotkey`, so a local in-window binding can receive it.
pub fn hotkey_available(hotkey: crate::hotkey::Hotkey) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    };
    const PROBE_ID: i32 = 0x4852; // "HR"
    // SAFETY: balanced RegisterHotKey/UnregisterHotKey pair on the calling thread with no HWND.
    unsafe {
        let modifiers = HOT_KEY_MODIFIERS(hotkey.modifiers) | MOD_NOREPEAT;
        if RegisterHotKey(None, PROBE_ID, modifiers, hotkey.vk).is_ok() {
            let _ = UnregisterHotKey(None, PROBE_ID);
            true
        } else {
            false
        }
    }
}

/// Registers a system-wide shortcut on a thread of its own (`RegisterHotKey` posts `WM_HOTKEY` to the registering
/// thread's queue) and sends the window that was in front on `pressed` for each press. Returns the registration
/// error when another app already owns the shortcut.
pub fn start_hotkey(
    hotkey: crate::hotkey::Hotkey,
    pressed: futures::channel::mpsc::UnboundedSender<isize>,
) -> io::Result<HotkeyThread> {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    };
    const ID: i32 = 0x4851; // "HQ"
    let (ready, registered) = std::sync::mpsc::channel::<io::Result<u32>>();
    std::thread::Builder::new().name("helios-shell-hotkey".into()).spawn(move || {
        // SAFETY: registration, message loop and unregistration all on this thread, as the API requires.
        unsafe {
            let modifiers = HOT_KEY_MODIFIERS(hotkey.modifiers) | MOD_NOREPEAT;
            if let Err(error) = RegisterHotKey(None, ID, modifiers, hotkey.vk) {
                let _ = ready.send(Err(io::Error::other(error)));
                return;
            }
            let _ = ready.send(Ok(GetCurrentThreadId()));
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                if message.message == WM_HOTKEY && message.wParam.0 == ID as usize {
                    let _ = pressed.unbounded_send(GetForegroundWindow().0 as isize);
                }
            }
            let _ = UnregisterHotKey(None, ID);
        }
    })?;
    let thread_id = registered.recv().map_err(io::Error::other)??;
    Ok(HotkeyThread { thread_id })
}

/// Sample only on a status request, in the shell's per-monitor DPI context.
pub fn primary_work_area_matches(reserve: [i32; 4]) -> Option<bool> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: monitor queries only, with an initialized MONITORINFO.
    unsafe {
        let primary = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(primary, &mut info).as_bool().then(|| work_area_matches(info.rcMonitor, info.rcWork, reserve))
    }
}

fn work_area_matches(m: RECT, w: RECT, [top, bottom, left, right]: [i32; 4]) -> bool {
    w.left < w.right
        && w.top < w.bottom
        && w.top - m.top >= top
        && m.bottom - w.bottom >= bottom
        && w.left - m.left >= left
        && m.right - w.right >= right
}

#[test]
fn active_work_area_requires_the_reserved_edge_and_allows_other_app_bars() {
    let m = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
    let w = RECT { top: 60, bottom: 1040, ..m };
    assert!(work_area_matches(m, w, [60, 0, 0, 0]));
    assert!(!work_area_matches(m, w, [0, 60, 0, 0]));
    assert!(!work_area_matches(m, RECT { top: 1040, ..w }, [0; 4]));
}

/// Moves the full-screen shell onto the primary display when Windows made another display primary. True when it moved.
pub fn move_to_primary(shell: HWND) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
        MonitorFromWindow,
    };
    use windows::Win32::UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos};
    // SAFETY: window and monitor queries, and a move of our own window that never activates it.
    unsafe {
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if MonitorFromWindow(shell, MONITOR_DEFAULTTONEAREST) == primary {
            return false;
        }
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(primary, &mut info).as_bool() {
            return false;
        }
        let r = info.rcMonitor;
        SetWindowPos(shell, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_NOZORDER)
            .is_ok()
    }
}

/// True when the shell's desktop cannot be seen: it is minimized, or the foreground window is maximized or full
/// screen on the shell's monitor (see `crate::occlusion`). Cheap: a handful of window queries.
pub fn desktop_occluded(shell: HWND) -> bool {
    if crate::session::hidden() {
        return true; // Locked or disconnected: nobody can see it.
    }
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
    let rect = |r: RECT| (r.left, r.top, r.right, r.bottom);
    // SAFETY: plain window queries; a stale or null handle only makes them fail.
    unsafe {
        if IsIconic(shell).as_bool() {
            return true;
        }
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let monitor = MonitorFromWindow(shell, MONITOR_DEFAULTTONEAREST);
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        let foreground = GetForegroundWindow();
        let mut window = RECT::default();
        let other = !foreground.is_invalid()
            && foreground != shell
            && {
                let mut class = [0u16; 32];
                let len = GetClassNameW(foreground, &mut class) as usize;
                let class = &class[..len];
                class != w!("Progman").as_wide() && class != w!("WorkerW").as_wide()
            }
            && GetWindowRect(foreground, &mut window).is_ok();
        crate::occlusion::occluded(
            other.then(|| rect(window)),
            other && IsZoomed(foreground).as_bool(),
            rect(info.rcMonitor),
            rect(info.rcWork),
            false,
        )
    }
}

pub fn animations_enabled() -> bool {
    let mut enabled = BOOL(1);
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL to the supplied pointer.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    enabled.as_bool()
}

/// The primary display's size in physical pixels (the shell is per-monitor DPI aware).
pub fn primary_screen_pixels() -> (u32, u32) {
    // SAFETY: plain metric queries.
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    (width.max(640) as u32, height.max(480) as u32)
}

/// The file Windows uses for the desktop wallpaper, when it uses one (not a solid color or Spotlight).
pub fn desktop_wallpaper_path() -> Option<PathBuf> {
    let mut buffer = [0u16; MAX_PATH as usize];
    // SAFETY: SPI_GETDESKWALLPAPER writes at most `uiParam` UTF-16 units (NUL included) into the buffer.
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buffer.len() as u32,
            Some(buffer.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    (len > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..len])))
}

/// Pure check for whether Explorer's taskbar is actually visible on its monitor and not covered by the shell window.
pub fn taskbar_available(
    visible: bool,
    cloaked: bool,
    tray: (i32, i32, i32, i32),
    monitor: Option<(i32, i32, i32, i32)>,
    shell_above_tray: Option<(i32, i32, i32, i32)>,
) -> bool {
    if !visible || cloaked || tray.2 <= tray.0 || tray.3 <= tray.1 {
        return false;
    }
    if let Some(mon) = monitor {
        let intersects = tray.0 < mon.2 && tray.2 > mon.0 && tray.1 < mon.3 && tray.3 > mon.1;
        if !intersects {
            return false;
        }
    }
    if let Some(shell) = shell_above_tray {
        let covered = shell.0 <= tray.0 && shell.1 <= tray.1 && shell.2 >= tray.2 && shell.3 >= tray.3;
        if covered {
            return false;
        }
    }
    true
}

/// True when `top` sits above `bottom` in the desktop Z-order.
unsafe fn window_is_above(top: HWND, bottom: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GW_HWNDNEXT;
    let mut current = top;
    for _ in 0..4096 {
        // SAFETY: read-only walk of the top-level window Z-order.
        let Ok(next) = (unsafe { GetWindow(current, GW_HWNDNEXT) }) else {
            return false;
        };
        if next.is_invalid() {
            return false;
        }
        if next == bottom {
            return true;
        }
        current = next;
    }
    false
}

/// Whether Explorer's taskbar is unobscured on screen and able to show Windows' own volume flyout.
/// Returns `false` when there is no taskbar, it is hidden/cloaked/off-screen, or the fullscreen shell covers it.
pub fn explorer_taskbar_visible(shell: Option<HWND>) -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow};
    let rect = |r: RECT| (r.left, r.top, r.right, r.bottom);
    // SAFETY: plain read-only Win32 and DWM queries on system/own window handles.
    unsafe {
        let Some(tray) = crate::tray::explorer_tray() else {
            return false;
        };
        let visible = IsWindowVisible(tray).as_bool();
        let mut cloaked = 0u32;
        let is_cloaked =
            DwmGetWindowAttribute(tray, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4).is_ok() && cloaked != 0;
        let mut tray_rect = RECT::default();
        if GetWindowRect(tray, &mut tray_rect).is_err() {
            return false;
        }
        let monitor = MonitorFromWindow(tray, MONITOR_DEFAULTTONULL);
        if monitor.is_invalid() {
            return false;
        }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let monitor_rect = GetMonitorInfoW(monitor, &mut info).as_bool().then(|| rect(info.rcMonitor));
        let shell_above_tray = shell.and_then(|shell| {
            if !IsWindowVisible(shell).as_bool() || IsIconic(shell).as_bool() || !window_is_above(shell, tray) {
                return None;
            }
            let mut shell_rect = RECT::default();
            GetWindowRect(shell, &mut shell_rect).ok().map(|()| rect(shell_rect))
        });
        taskbar_available(visible, is_cloaked, rect(tray_rect), monitor_rect, shell_above_tray)
    }
}

/// A shared frame's executable belongs to Windows. Its window property identifies
/// the packaged app even when the content process is suspended or detached.
fn frame_app_id(hwnd: HWND) -> Option<String> {
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
    // SAFETY: the property store owns its interface. Clear the returned variant and
    // release the separate string allocated by the conversion on every success.
    unsafe {
        let store = SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd).ok()?;
        let mut value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let text = PropVariantToStringAlloc(&value);
        let _ = PropVariantClear(&mut value);
        let text = text.ok()?;
        let id = wide_to_string(text);
        CoTaskMemFree(Some(text.0.cast()));
        (!id.is_empty()).then_some(id)
    }
}

pub(crate) fn process_identity(pid: u32) -> Option<(String, Option<String>)> {
    // SAFETY: limited query access; the handle is closed before returning.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; MAX_PATH as usize * 2];
        let mut length = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length);
        let mut app_id = [0u16; 256];
        let mut app_id_len = app_id.len() as u32;
        let app_id = (GetApplicationUserModelId(process, &mut app_id_len, Some(PWSTR(app_id.as_mut_ptr()))).0 == 0)
            .then(|| String::from_utf16_lossy(&app_id[..app_id_len.saturating_sub(1) as usize]));
        let _ = CloseHandle(process);
        ok.ok()?;
        Some((String::from_utf16_lossy(&buffer[..length as usize]), app_id))
    }
}

/// A WinEvent hook for window show, hide, destroy and foreground changes, delivered on the installing thread's
/// message loop (GPUI's), out of context so nothing is injected into other processes. The callback only pokes
/// `notify`; the dock coalesces bursts and rescans once.
pub struct WindowEvents {
    hooks: Vec<HWINEVENTHOOK>,
}

static WINDOW_EVENT_SINK: std::sync::OnceLock<futures::channel::mpsc::UnboundedSender<bool>> =
    std::sync::OnceLock::new();
/// Set while `refresh_windows` skipped a scan because a maximized/full-screen window occluded the desktop.
/// Only then does a foreground window move/restore poke a rescan, avoiding wakeups during normal drags.
static WINDOW_SCAN_SKIPPED: AtomicBool = AtomicBool::new(false);

pub fn set_window_scan_skipped(skipped: bool) {
    WINDOW_SCAN_SKIPPED.store(skipped, Ordering::Relaxed);
}

impl WindowEvents {
    pub fn install(notify: futures::channel::mpsc::UnboundedSender<bool>) -> Self {
        let _ = WINDOW_EVENT_SINK.set(notify);
        unsafe extern "system" fn on_event(
            _hook: HWINEVENTHOOK,
            event: u32,
            hwnd: HWND,
            id_object: i32,
            id_child: i32,
            _thread: u32,
            _time: u32,
        ) {
            if id_object != OBJID_WINDOW.0 || id_child != 0 {
                return;
            }
            if event == EVENT_SYSTEM_FOREGROUND {
                crate::switcher::record_foreground(hwnd);
            }
            if event == EVENT_OBJECT_LOCATIONCHANGE
                && (!WINDOW_SCAN_SKIPPED.load(Ordering::Relaxed) || unsafe { GetForegroundWindow() } != hwnd)
            {
                return;
            }
            if event == EVENT_SYSTEM_MOVESIZEEND && !WINDOW_SCAN_SKIPPED.load(Ordering::Relaxed) {
                return;
            }
            if let Some(sink) = WINDOW_EVENT_SINK.get() {
                let _ = sink.unbounded_send(event == EVENT_OBJECT_DESTROY);
            }
        }
        // SAFETY: the callback is a plain function that only sends on a channel; hooks are removed in Drop.
        let hooks = unsafe {
            [
                (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT),
                (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS),
                (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS),
                // DESTROY, SHOW and HIDE are consecutive. Ignore the shell's own object events.
                (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS),
                (
                    EVENT_OBJECT_LOCATIONCHANGE,
                    EVENT_OBJECT_LOCATIONCHANGE,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                ),
            ]
            .into_iter()
            .map(|(min, max, flags)| SetWinEventHook(min, max, None, Some(on_event), 0, 0, flags))
            .filter(|hook| !hook.is_invalid())
            .collect()
        };
        const _: () =
            assert!(EVENT_OBJECT_SHOW == EVENT_OBJECT_DESTROY + 1 && EVENT_OBJECT_HIDE == EVENT_OBJECT_SHOW + 1);
        Self { hooks }
    }
}

impl Drop for WindowEvents {
    fn drop(&mut self) {
        for hook in self.hooks.drain(..) {
            // SAFETY: hooks installed above.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    }
}

/// An entry of the Start menu's app list (`shell:AppsFolder`): Win32 shortcuts and packaged apps alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// The AppsFolder parsing name: an AppUserModelID or a known-folder path. Launch with `shell:AppsFolder\{id}`.
    pub id: String,
    pub name: String,
    /// The file a shortcut points at, when there is one (for Run as administrator and Open file location).
    pub target: Option<String>,
    /// What to open instead of the AppsFolder entry: a workspace's folder or site, or an app the Start menu lacks.
    pub launch: Option<String>,
}

impl AppEntry {
    pub fn launch_uri(&self) -> String {
        match &self.launch {
            Some(launch) => launch.clone(),
            None => format!(r"shell:AppsFolder\{}", self.id),
        }
    }
}

/// Runs `work` on a fresh single-threaded COM apartment, as shell extensions expect.
pub fn with_sta<T>(work: impl FnOnce() -> T) -> T {
    // SAFETY: balanced with CoUninitialize when initialization succeeded.
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let result = work();
    if initialized {
        // SAFETY: matches the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    result
}

/// Lists the apps folder. Call inside [`with_sta`] on a worker thread: it can take a few hundred milliseconds.
pub fn app_label(name: &str) -> String {
    name.split_whitespace()
        .map(|word| {
            if word.eq_ignore_ascii_case("xbox") {
                "Xbox"
            } else if word.eq_ignore_ascii_case("xbox®") {
                "Xbox®"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn app_names_preserve_acronyms_and_brand_spelling() {
    assert_eq!(app_label(" XBOX   Game Bar "), "Xbox Game Bar");
    assert_eq!(app_label("XBOX® PC"), "Xbox® PC");
    assert_eq!(app_label("OBS Studio • VS Code"), "OBS Studio • VS Code");
}

pub fn list_apps() -> Vec<AppEntry> {
    let mut apps = Vec::new();
    // SAFETY: COM calls with owned interface pointers; strings are freed with CoTaskMemFree.
    unsafe {
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else {
            return apps;
        };
        let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return apps };
        loop {
            let mut batch: [Option<IShellItem>; 32] = Default::default();
            let mut fetched = 0u32;
            if items.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            for item in batch.into_iter().take(fetched as usize).flatten() {
                let read = |kind| {
                    item.GetDisplayName(kind).ok().map(|text| {
                        let value = wide_to_string(text);
                        CoTaskMemFree(Some(text.0 as *const c_void));
                        value
                    })
                };
                let (Some(name), Some(id)) = (read(SIGDN_NORMALDISPLAY), read(SIGDN_PARENTRELATIVEPARSING)) else {
                    continue;
                };
                let target = item.cast::<IShellItem2>().ok().and_then(|item| {
                    let text = item.GetString(&PKEY_Link_TargetParsingPath).ok()?;
                    let value = wide_to_string(text);
                    CoTaskMemFree(Some(text.0 as *const c_void));
                    (!value.is_empty()).then_some(value)
                });
                let name = app_label(&name);
                apps.push(AppEntry { id, name, target, launch: None });
            }
        }
    }
    apps
}

/// A straight-alpha BGRA icon, `size`×`size` or smaller.
pub struct IconPixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// The icon of a shell item (`shell:AppsFolder\…` or a file path), from the shell's own image factory, so
/// packaged apps get their tile logo and Win32 apps their executable icon. Call inside [`with_sta`].
pub fn shell_icon(parsing_name: &str, size: i32) -> Option<IconPixels> {
    let name = HSTRING::from(parsing_name);
    // SAFETY: COM calls with owned interfaces; the bitmap and DC are released before returning.
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&name, None).ok()?;
        let bitmap = factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let object = HGDIOBJ(bitmap.0);
        let mut info = BITMAP::default();
        let pixels = if GetObjectW(object, size_of::<BITMAP>() as i32, Some((&mut info as *mut BITMAP).cast())) == 0 {
            None
        } else {
            let (width, height) = (info.bmWidth.unsigned_abs(), info.bmHeight.unsigned_abs());
            let mut header = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // Top-down rows.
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
            (lines == height as i32).then(|| {
                // Icons without an alpha channel come back fully transparent; treat them as opaque.
                if bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
                    bgra.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 0xFF);
                }
                IconPixels { width, height, bgra }
            })
        };
        let _ = DeleteObject(object);
        pixels
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn switcher_title_only_redraws_when_displayed_lossy_text_changes() {
        let malformed = [0x0041, 0xD800, 0x0042];
        let mut title = String::from_utf16_lossy(&malformed);
        assert!(!super::update_switcher_title(&mut title, &malformed, "Application"));
        assert!(!super::update_switcher_title(&mut title, &[0x0041, 0xDC00, 0x0042], "Application"));
        assert!(!super::update_switcher_title(&mut title, &[0x0041, 0xFFFD, 0x0042], "Application"));
        assert!(super::update_switcher_title(&mut title, &[0x0041, 0xD83D, 0xDE80, 0x0042], "Application"));
        assert_eq!(title, "A🚀B");
        assert!(!super::update_switcher_title(&mut title, &[0x0041, 0xD83D, 0xDE80, 0x0042], "Application"));
        assert!(super::update_switcher_title(&mut title, &[0x0041, 0x0042], "Application"));
        assert_eq!(title, "AB");
        assert!(!super::update_switcher_title(&mut title, &[0x0041, 0x0042], "Application"));
    }

    #[test]
    fn reads_this_process_integrity_level() {
        // SAFETY: the pseudo-handle of this process.
        let level = super::integrity_level(unsafe { super::GetCurrentProcess() });
        // At least low (0x1000): a test runner is a normal or elevated process. The Win key check relies on this read.
        assert!(level.is_some_and(|level| level >= 0x1000), "{level:?}");
    }

    #[test]
    fn finds_the_installed_hub_folder() {
        let root = std::env::temp_dir().join(format!("helios-packages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Other.App_abc").join("LocalState")).unwrap();
        assert_eq!(hub_local_state(&root), None);
        std::fs::create_dir_all(root.join("KB01111.HeliosLauncher_xyz")).unwrap();
        assert_eq!(hub_local_state(&root), None, "no LocalState yet");
        std::fs::create_dir_all(root.join("KB01111.HeliosLauncher_xyz").join("LocalState")).unwrap();
        assert_eq!(hub_local_state(&root), Some(root.join("KB01111.HeliosLauncher_xyz").join("LocalState")));
        std::fs::remove_dir_all(&root).unwrap();
    }
    use super::*;

    #[test]
    fn reads_the_user_sid_and_builds_a_descriptor() {
        assert!(current_user_sid().unwrap().starts_with("S-1-"));
        assert!(!PipeSecurity::current_user().unwrap().as_raw().is_null());
    }

    #[test]
    fn the_data_dir_honors_an_override() {
        assert_eq!(data_dir(Some(PathBuf::from(r"C:\x"))), PathBuf::from(r"C:\x"));
    }

    #[test]
    fn samples_vitals() {
        let mut vitals = Vitals::default();
        let first = vitals.sample().unwrap();
        assert!(first.memory > 0.0 && first.memory <= 1.0 && first.memory_total_gb > 0.0);
    }

    #[test]
    fn taskbar_availability_respects_visibility_cloaking_bounds_and_fullscreen_shell() {
        let monitor = (0, 0, 1920, 1080);
        let tray = (0, 1032, 1920, 1080);
        // Normal uncovered taskbar on screen.
        assert!(taskbar_available(true, false, tray, Some(monitor), None));
        // Windowed shell above taskbar does not cover it.
        assert!(taskbar_available(true, false, tray, Some(monitor), Some((160, 60, 1760, 1020))));
        // Fullscreen shell above taskbar covers it -> Explorer flyout unavailable.
        assert!(!taskbar_available(true, false, tray, Some(monitor), Some(monitor)));
        // Hidden, cloaked, empty, or off-screen taskbar -> unavailable.
        assert!(!taskbar_available(false, false, tray, Some(monitor), None));
        assert!(!taskbar_available(true, true, tray, Some(monitor), None));
        assert!(!taskbar_available(true, false, (0, 1080, 1920, 1080), Some(monitor), None));
        assert!(!taskbar_available(true, false, (0, 1080, 1920, 1128), Some(monitor), None));
    }
}
