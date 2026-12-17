//! Volatile recovery journal on the window itself. Properties vanish on HWND
//! destruction, so a recycled handle cannot inherit a restore instruction.
use windows::Win32::Foundation::{CloseHandle, WAIT_ABANDONED_0, WAIT_OBJECT_0};
use windows::Win32::Foundation::{HANDLE, HWND, RECT};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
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
        for key in [OWNER, RESTORING, X, Y, MAXIMIZED, RELEASING].into_iter().chain(ORIGINAL) {
            let _ = RemovePropW(h, key);
        }
    }
}

pub fn restore(h: HWND, pid: u32) -> bool {
    if !parked(h, pid) {
        return true;
    }
    let Some(_lock) = Lock::acquire() else { return false };
    if !parked(h, pid) {
        return true;
    }
    // SAFETY: matching owner implies committed coordinates.
    unsafe {
        let read = |key| (GetPropW(h, key).0 as isize >> 1) as i32;
        let (x, y) = (read(X), read(Y));
        let recover =
            !GetPropW(h, MAXIMIZED).0.is_null() && (pid != std::process::id() || !GetPropW(h, RELEASING).0.is_null());
        let mut restoring = !GetPropW(h, RESTORING).0.is_null();
        // SWP_ASYNCWINDOWPOS only queues a move. Never discard the journal
        // while a stalled owner still has its window outside the desktop.
        for _ in 0..10 {
            let mut r = RECT::default();
            if !parked(h, pid) {
                return true;
            }
            if GetWindowRect(h, &mut r).is_ok() {
                // The original position can still be visible before the queued park runs.
                // Observe the outbound move first, then queue exactly one return across retries.
                let outside = r.right <= GetSystemMetrics(SM_XVIRTUALSCREEN);
                if !restoring && outside {
                    if SetPropW(h, RESTORING, Some(HANDLE(pid as usize as *mut _))).is_err() {
                        return false;
                    }
                    if !move_to(h, x, y) {
                        let _ = RemovePropW(h, RESTORING);
                        return false;
                    }
                    restoring = true;
                    continue;
                }
                if restoring && !outside {
                    if recover {
                        let [left, top, right, bottom] = ORIGINAL.map(read);
                        let maximized = read(MAXIMIZED) != 0;
                        if GetPropW(h, RELEASING).0.is_null() {
                            if SetWindowPos(
                                h,
                                None,
                                left,
                                top,
                                right.saturating_sub(left),
                                bottom.saturating_sub(top),
                                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
                            )
                            .is_err()
                            {
                                return false;
                            }
                            if maximized {
                                let _ = ShowWindowAsync(h, SW_MAXIMIZE);
                            }
                            if SetPropW(h, RELEASING, Some(HANDLE(pid as usize as *mut _))).is_err() {
                                return false;
                            }
                            continue;
                        }
                        let landed = if maximized {
                            IsZoomed(h).as_bool()
                        } else {
                            [r.left, r.top, r.right, r.bottom]
                                .into_iter()
                                .zip([left, top, right, bottom])
                                .all(|(actual, target)| actual.abs_diff(target) <= 24)
                        };
                        if !landed {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            continue;
                        }
                    }
                    clear(h);
                    return true;
                }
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
            // A successor process must also undo the tile, not just the off-screen move.
            let original = RECT { left: 53, top: 45, right: 365, bottom: 170 };
            assert!(park_with_recovery(h, pid + 1, Some((original, false))));
            assert!(restore(h, pid + 1));
            assert_eq!(bounds(), original);
            DestroyWindow(h).unwrap();
        }
    }
}
