#![cfg(windows)]

// Only the private fixture HWND is ever tagged. This exercises the shipped binary
// without hiding Explorer, installing hooks or moving any existing window.
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HWND, RECT, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

#[path = "../../parking.rs"]
mod parking;

#[test]
fn crash_recovers_without_taskbar_takeover() {
    const CHILD: &str = "HELIOS_WINDOW_GUARD_FIXTURE";
    // SAFETY: parent owns the invisible test window through guard completion.
    unsafe {
        if let Ok(value) = std::env::var(CHILD) {
            let (raw, parent) = value.split_once(',').unwrap();
            let h = HWND(raw.parse::<usize>().unwrap() as *mut _);
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            assert_eq!(pid, parent.parse::<u32>().unwrap());
            let mut title = [0u16; 64];
            let n = GetWindowTextW(h, &mut title);
            assert_eq!(String::from_utf16_lossy(&title[..n as usize]), "Helios isolated watcher fixture");
            assert!(!IsWindowVisible(h).as_bool());
            let owner = std::process::id();
            let name = format!(r"Local\HeliosTaskbarGuard.Ack.{owner}.123");
            let wide = HSTRING::from(&name);
            let ack = CreateEventW(None, true, false, PCWSTR(wide.as_ptr())).unwrap();
            let _guard = Command::new(env!("CARGO_BIN_EXE_helios-guard"))
                .args(["--watch-windows", &owner.to_string(), "--ack", &name])
                .spawn()
                .unwrap();
            assert_eq!(WaitForSingleObject(ack, 5000), WAIT_OBJECT_0);
            CloseHandle(ack).unwrap();
            assert!(parking::park(h, owner));
            let mut r = RECT::default();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                GetWindowRect(h, &mut r).unwrap();
                if r.right < GetSystemMetrics(SM_XVIRTUALSCREEN) {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            std::process::exit(42);
        }
        let h = CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Helios isolated watcher fixture"),
            WS_POPUP,
            63,
            71,
            200,
            90,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let bounds = || {
            let mut r = RECT::default();
            GetWindowRect(h, &mut r).unwrap();
            r
        };
        let before = bounds();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash_recovers_without_taskbar_takeover"])
            .env(CHILD, format!("{},{}", h.0 as usize, std::process::id()))
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            if let Some(status) = child.try_wait().unwrap() {
                assert_eq!(status.code(), Some(42));
                if parking::owner(h) == 0 {
                    break;
                }
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("guard did not release its window");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(bounds(), before);
        DestroyWindow(h).unwrap();
    }
}
