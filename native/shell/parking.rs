//! Volatile recovery journal on the window itself. Properties vanish on HWND
//! destruction, so a recycled handle cannot inherit a restore instruction.
use windows::Win32::Foundation::{HANDLE, HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const OWNER: PCWSTR = w!("Helios.Park.Owner.v1");
const X: PCWSTR = w!("Helios.Park.X.v1");
const Y: PCWSTR = w!("Helios.Park.Y.v1");

pub fn parked(h: HWND, pid: u32) -> bool {
    // SAFETY: property values are integers and are never dereferenced.
    unsafe { pid != 0 && GetPropW(h, OWNER).0 as usize == pid as usize }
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
    // SAFETY: the owner tag commits both coordinates before any move.
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() || !GetPropW(h, OWNER).0.is_null() {
            return false;
        }
        let encode = |v: i32| HANDLE(((v as isize) * 2 + 1) as *mut _);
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
        for key in [OWNER, X, Y] {
            let _ = RemovePropW(h, key);
        }
    }
}

pub fn restore(h: HWND, pid: u32) -> bool {
    if !parked(h, pid) {
        return true;
    }
    // SAFETY: matching owner implies committed coordinates.
    unsafe {
        let read = |key| (GetPropW(h, key).0 as isize >> 1) as i32;
        let (x, y) = (read(X), read(Y));
        if !move_to(h, x, y) {
            return false;
        }
        // SWP_ASYNCWINDOWPOS only queues a move. Never discard the journal
        // while a stalled owner still has its window outside the desktop.
        for _ in 0..10 {
            let mut r = RECT::default();
            if !parked(h, pid) {
                return true;
            }
            if GetWindowRect(h, &mut r).is_ok()
                && (r.left == x && r.top == y || r.right > GetSystemMetrics(SM_XVIRTUALSCREEN))
            {
                clear(h);
                return true;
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
    fn only_the_owner_can_restore_and_the_original_position_survives_repeat_parking() {
        // SAFETY: private, invisible fixture created and destroyed on this thread.
        unsafe {
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("parking fixture"),
                WS_POPUP,
                0,
                37,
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
            DestroyWindow(h).unwrap();
        }
    }
}
