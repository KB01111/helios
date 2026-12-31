//! Volatile recovery journal on the window itself. Properties vanish on HWND
//! destruction, so a recycled handle cannot inherit a restore instruction.
use windows::Win32::Foundation::{CloseHandle, WAIT_ABANDONED_0, WAIT_OBJECT_0};
use windows::Win32::Foundation::{HANDLE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MonitorFromWindow,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenProcess, PROCESS_SYNCHRONIZE, ReleaseMutex, WaitForSingleObject,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const OWNER: PCWSTR = w!("Helios.Park.Owner.v1");
const X: PCWSTR = w!("Helios.Park.X.v1");
const Y: PCWSTR = w!("Helios.Park.Y.v1");

const RESTORING: PCWSTR = w!("Helios.Park.Restoring.v1");

// Only recovery by the guard or a successor shell needs the pre-tiling outer bounds.
const ORIGINAL: [PCWSTR; 4] =
    [w!("Helios.Park.Left"), w!("Helios.Park.Top"), w!("Helios.Park.Right"), w!("Helios.Park.Bottom")];
const MAXIMIZED: PCWSTR = w!("Helios.Park.Maximized");
const RELEASING: PCWSTR = w!("Helios.Park.Releasing");
const RECOVER: PCWSTR = w!("Helios.Park.Recover");

// GetWindowRect and SetWindowPos otherwise virtualize coordinates differently in
// the shell, an unpackaged process and the recovery guard. Keep the journal physical.
struct PhysicalPixels(DPI_AWARENESS_CONTEXT);
impl PhysicalPixels {
    fn enter() -> Option<Self> {
        // SAFETY: this changes only the calling thread, restored by Drop before returning.
        let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        (!previous.0.is_null()).then_some(Self(previous))
    }
}
impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        unsafe {
            let _ = SetThreadDpiAwarenessContext(self.0);
        }
    }
}

struct Lock(HANDLE);

impl Lock {
    fn acquire() -> Option<Self> {
        // SAFETY: session-local mutex shared with the guard. Never wait on a hung process indefinitely.
        unsafe {
            let mutex = CreateMutexW(None, false, w!("Local\\HeliosParking")).ok()?;
            if matches!(WaitForSingleObject(mutex, 100), WAIT_OBJECT_0 | WAIT_ABANDONED_0) {
                return Some(Self(mutex));
            }
            let _ = CloseHandle(mutex);
            None
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: acquired on this thread.
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

#[allow(dead_code)]
pub fn owner(h: HWND) -> u32 {
    // SAFETY: integer property only.
    unsafe { GetPropW(h, OWNER).0 as usize as u32 }
}

pub fn parked(h: HWND, pid: u32) -> bool {
    // SAFETY: property values are integers and are never dereferenced.
    unsafe { pid != 0 && GetPropW(h, OWNER).0 as usize == pid as usize }
}

// Use monitor rectangles, not the virtual bounding box (which can contain gaps).
// Preserve visible placements, including maximized frames with invisible borders.
pub fn visible_target(r: RECT) -> Option<RECT> {
    let caption = RECT { bottom: r.bottom.min(r.top.saturating_add(32)), ..r };
    // SAFETY: the two monitor queries only read the supplied rectangle.
    unsafe {
        let monitor = MonitorFromRect(&caption, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        if reachable_caption(r, info.rcWork) {
            return Some(r);
        }
        fit_to_work_area(r, info.rcWork)
    }
}

// A sliver of the client area on a remaining display is not a usable drag handle.
fn reachable_caption(r: RECT, work: RECT) -> bool {
    let width = r.right.saturating_sub(r.left);
    let height = r.bottom.saturating_sub(r.top);
    let across = r.right.min(work.right).saturating_sub(r.left.max(work.left));
    let down = r.bottom.min(r.top.saturating_add(32)).min(work.bottom).saturating_sub(r.top.max(work.top));
    width > 0 && height > 0 && across >= width.min(64) && down >= height.min(16)
}

fn fit_to_work_area(r: RECT, work: RECT) -> Option<RECT> {
    let width = r.right.saturating_sub(r.left);
    let height = r.bottom.saturating_sub(r.top);
    if width <= 0 || height <= 0 || work.right <= work.left || work.bottom <= work.top {
        return None;
    }
    let left = r.left.clamp(work.left, work.right.saturating_sub(width).max(work.left));
    let top = r.top.clamp(work.top, work.bottom.saturating_sub(height).max(work.top));
    Some(RECT { left, top, right: left.saturating_add(width), bottom: top.saturating_add(height) })
}

fn move_to(h: HWND, x: i32, y: i32) -> bool {
    // SAFETY: no activation, sizing, hiding or change to the window's stacking order.
    unsafe {
        SetWindowPos(
            h,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
        )
        .is_ok()
    }
}

#[allow(dead_code)]
pub fn park(h: HWND, pid: u32) -> bool {
    park_with_recovery(h, pid, None)
}

pub fn park_with_recovery(h: HWND, pid: u32, recovery: Option<(RECT, bool)>) -> bool {
    let Some(_pixels) = PhysicalPixels::enter() else { return false };
    let Some(_lock) = Lock::acquire() else { return false };
    // SAFETY: the owner tag commits both coordinates before any move.
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() || !GetPropW(h, OWNER).0.is_null() {
            return false;
        }
        let encode = |v: i32| HANDLE(((v as isize) * 2 + 1) as *mut _);
        if let Some((original, maximized)) = recovery {
            let values = [original.left, original.top, original.right, original.bottom];
            if ORIGINAL.into_iter().zip(values).any(|(key, value)| SetPropW(h, key, Some(encode(value))).is_err())
                || SetPropW(h, MAXIMIZED, Some(encode(i32::from(maximized)))).is_err()
            {
                clear(h);
                return false;
            }
        }
        if SetPropW(h, X, Some(encode(r.left))).is_err()
            || SetPropW(h, Y, Some(encode(r.top))).is_err()
            || SetPropW(h, OWNER, Some(HANDLE(pid as usize as *mut _))).is_err()
        {
            clear(h);
            return false;
        }
        let left =
            GetSystemMetrics(SM_XVIRTUALSCREEN).saturating_sub(r.right.saturating_sub(r.left)).saturating_sub(128);
        if move_to(h, left, r.top) {
            return true;
        }
        clear(h);
        false
    }
}

fn clear(h: HWND) {
    // SAFETY: these are our private integer properties.
    unsafe {
        for key in [OWNER, RESTORING, X, Y, MAXIMIZED, RELEASING, RECOVER].into_iter().chain(ORIGINAL) {
            let _ = RemovePropW(h, key);
        }
    }
}

#[allow(dead_code)]
pub fn orphaned(h: HWND) -> Option<u32> {
    let pid = owner(h);
    (pid != 0 && can_submit(pid, std::process::id())).then_some(pid)
}

fn can_submit(issuer: u32, caller: u32) -> bool {
    if issuer == 0 {
        return true;
    }
    if issuer == caller {
        return false;
    }
    // SAFETY: the handle is used for a zero-time process-exit check and closed here.
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, issuer) {
            Ok(process) => {
                let exited = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
                let _ = CloseHandle(process);
                exited
            }
            Err(error) => error.code() == windows::Win32::Foundation::ERROR_INVALID_PARAMETER.to_hresult(),
        }
    }
}

// The guard already retries the entire enumeration. Never sleep once per
// unresponsive HWND while Explorer and the other windows wait their turn.
#[allow(dead_code)]
pub fn restore_round(h: HWND, pid: u32) -> bool {
    restore_impl(h, pid, false, false)
}

#[allow(dead_code)]
pub fn restore(h: HWND, pid: u32) -> bool {
    restore_impl(h, pid, false, true)
}

#[allow(dead_code)]
pub fn release(h: HWND, pid: u32) -> bool {
    restore_impl(h, pid, true, true)
}

fn restore_impl(h: HWND, pid: u32, release: bool, wait: bool) -> bool {
    if !parked(h, pid) {
        return true;
    }
    let Some(_pixels) = PhysicalPixels::enter() else { return false };
    let Some(_lock) = Lock::acquire() else { return false };
    if !parked(h, pid) {
        return true;
    }
    // SAFETY: matching owner implies committed coordinates.
    unsafe {
        let read = |key| (GetPropW(h, key).0 as isize >> 1) as i32;
        let (x, y) = (read(X), read(Y));
        if release && SetPropW(h, RECOVER, Some(HANDLE(pid as usize as *mut _))).is_err() {
            return false;
        }
        let recover = !GetPropW(h, MAXIMIZED).0.is_null()
            && (pid != std::process::id() || !GetPropW(h, RECOVER).0.is_null() || !GetPropW(h, RELEASING).0.is_null());
        let caller = std::process::id();
        let mut restore_issuer = GetPropW(h, RESTORING).0 as usize as u32;
        // SWP_ASYNCWINDOWPOS only queues a move. Never discard the journal
        // while a stalled owner still has its window outside the desktop.
        for _ in 0..10 {
            let mut r = RECT::default();
            if !parked(h, pid) {
                return true;
            }
            if GetWindowRect(h, &mut r).is_ok() {
                // The original position can still be visible before the queued park runs.
                // Observe the outbound move first. A successor can retry a return
                // when the original process died between tagging it and posting it.
                let outside = visible_target(r) != Some(r);
                // The owner can die between marking the HWND and dispatching its move.
                // Queue the return even if the park has not reached the target thread yet.
                if (outside || restore_issuer == 0) && can_submit(restore_issuer, caller) {
                    if SetPropW(h, RESTORING, Some(HANDLE(caller as usize as *mut _))).is_err() {
                        return false;
                    }
                    let target = visible_target(RECT {
                        left: x,
                        top: y,
                        right: x.saturating_add(r.right.saturating_sub(r.left)),
                        bottom: y.saturating_add(r.bottom.saturating_sub(r.top)),
                    });
                    if !target.is_some_and(|target| move_to(h, target.left, target.top)) {
                        let _ = RemovePropW(h, RESTORING);
                        return false;
                    }
                    restore_issuer = caller;
                    continue;
                }
                if restore_issuer != 0 && !outside {
                    if recover {
                        let [left, top, right, bottom] = ORIGINAL.map(read);
                        let maximized = read(MAXIMIZED) != 0;
                        let Some(mut normal) = visible_target(RECT { left, top, right, bottom }) else { return false };
                        let RECT { left, top, right, bottom } = normal;
                        let target_monitor = MonitorFromRect(&normal, MONITOR_DEFAULTTONEAREST);
                        let mut placement =
                            WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
                        if maximized {
                            let mut info =
                                MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                            if GetWindowPlacement(h, &mut placement).is_err()
                                || !GetMonitorInfoW(target_monitor, &mut info).as_bool()
                            {
                                return false;
                            }
                            if GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0 {
                                let dx = info.rcWork.left - info.rcMonitor.left;
                                let dy = info.rcWork.top - info.rcMonitor.top;
                                normal.left -= dx;
                                normal.right -= dx;
                                normal.top -= dy;
                                normal.bottom -= dy;
                            }
                        }
                        let release_issuer = GetPropW(h, RELEASING).0 as usize as u32;
                        if can_submit(release_issuer, caller) {
                            let posted = if maximized {
                                placement.rcNormalPosition = normal;
                                placement.flags = WPF_ASYNCWINDOWPLACEMENT;
                                placement.showCmd = SW_SHOWMAXIMIZED.0 as u32;
                                SetWindowPlacement(h, &placement)
                            } else {
                                SetWindowPos(
                                    h,
                                    None,
                                    left,
                                    top,
                                    right.saturating_sub(left),
                                    bottom.saturating_sub(top),
                                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
                                )
                            };
                            if posted.is_err() {
                                return false;
                            }
                            if SetPropW(h, RELEASING, Some(HANDLE(caller as usize as *mut _))).is_err() {
                                return false;
                            }
                            continue;
                        }
                        let landed = if maximized {
                            IsZoomed(h).as_bool()
                                && MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) == target_monitor
                                && [
                                    placement.rcNormalPosition.left,
                                    placement.rcNormalPosition.top,
                                    placement.rcNormalPosition.right,
                                    placement.rcNormalPosition.bottom,
                                ]
                                .into_iter()
                                .zip([normal.left, normal.top, normal.right, normal.bottom])
                                .all(|(actual, target)| actual.abs_diff(target) <= 24)
                        } else {
                            [r.left, r.top, r.right, r.bottom]
                                .into_iter()
                                .zip([left, top, right, bottom])
                                .all(|(actual, target)| actual.abs_diff(target) <= 24)
                        };
                        if release_issuer == 0 || !landed {
                            if !wait {
                                return false;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            continue;
                        }
                    }
                    clear(h);
                    return true;
                }
            }
            if !wait {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_sliver_or_a_hidden_caption_is_not_a_completed_restore() {
        let work = RECT { left: -1600, top: 40, right: 0, bottom: 900 };
        let r = RECT { left: -400, top: 32, right: 8, bottom: 300 };
        assert!(reachable_caption(r, work));
        assert!(!reachable_caption(RECT { left: -1, ..r }, work));
        assert!(!reachable_caption(RECT { top: 0, ..r }, work));
        assert!(reachable_caption(RECT { left: -20, right: 0, ..r }, work));
        assert!(!reachable_caption(RECT::default(), work));
    }

    #[test]
    fn detached_display_is_rebased_without_resizing_or_losing_the_title_bar() {
        let work = RECT { left: -1600, top: 40, right: 0, bottom: 900 };
        let far = RECT { left: 2000, top: 1200, right: 2450, bottom: 1500 };
        assert_eq!(fit_to_work_area(far, work), Some(RECT { left: -450, top: 600, right: 0, bottom: 900 }));
        let oversized = RECT { left: 0, top: -1500, right: 2000, bottom: -500 };
        assert_eq!(fit_to_work_area(oversized, work), Some(RECT { left: -1600, top: 40, right: 400, bottom: 1040 }));
        assert_eq!(fit_to_work_area(far, RECT::default()), None);
    }

    #[test]
    fn only_the_owner_can_restore_and_the_original_position_survives_repeat_parking() {
        // SAFETY: private, invisible fixture created and destroyed on this thread.
        unsafe {
            // Top and left app bars may occupy the old fixture coordinates.
            // Start within the actual work area so this exercises exact restore,
            // separate from the displaced-monitor case below.
            let _pixels = PhysicalPixels::enter().unwrap();
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let monitor = MonitorFromRect(&RECT::default(), MONITOR_DEFAULTTONEAREST);
            assert!(GetMonitorInfoW(monitor, &mut info).as_bool());
            let (x, y) = (info.rcWork.left, info.rcWork.top);
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("parking fixture"),
                WS_POPUP,
                x,
                y + 37,
                240,
                96,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let pid = std::process::id();
            let bounds = || {
                let mut r = RECT::default();
                GetWindowRect(h, &mut r).unwrap();
                r
            };
            let before = bounds();
            assert!(park(h, pid));
            assert!(bounds().right < GetSystemMetrics(SM_XVIRTUALSCREEN));
            assert!(!park(h, pid));
            assert!(restore(h, pid + 1));
            assert!(parked(h, pid));
            assert!(restore(h, pid));
            assert_eq!(bounds(), before);
            assert!(!parked(h, pid));
            // An app can also reposition itself before the guard inspects it.
            assert!(park(h, pid));
            assert!(move_to(h, before.left, before.top));
            assert!(release(h, pid));
            assert!(!parked(h, pid));
            // A successor process must also undo the tile, not just the off-screen move.
            let original = RECT { left: x + 53, top: y + 45, right: x + 365, bottom: y + 170 };
            assert!(park_with_recovery(h, pid + 1, Some((original, false))));
            // Simulate a process that died after setting RESTORING and before posting the move.
            SetPropW(h, RESTORING, Some(HANDLE(u32::MAX as usize as *mut _))).unwrap();
            assert!(restore(h, pid + 1));
            assert_eq!(bounds(), original);
            // Simulate a saved placement on a removed display. Both the return
            // position and pre-tile journal used to pass the left-edge check.
            let far = RECT { left: 100_000, top: 100_000, right: 100_300, bottom: 100_100 };
            assert!(park_with_recovery(h, pid + 1, Some((far, false))));
            let encoded = HANDLE(((far.left as isize) * 2 + 1) as *mut _);
            SetPropW(h, X, Some(encoded)).unwrap();
            SetPropW(h, Y, Some(encoded)).unwrap();
            assert!(restore(h, pid + 1));
            assert_eq!(visible_target(bounds()), Some(bounds()));
            assert!(!parked(h, pid + 1));
            DestroyWindow(h).unwrap();
        }
    }
}
