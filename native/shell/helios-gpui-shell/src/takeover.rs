//! "Replace the Windows taskbar": while the shell is the full-screen desktop and `replaceTaskbar` is on, Explorer's
//! taskbars are hidden and the primary monitor's work area becomes the space between the Helios top bar and the
//! dock, so maximized apps stop below the bar and above the dock instead of under them, as under a Linux panel.
//!
//! The work is done by `helios-guard.exe` beside the shell (see `native/shell/helios-guard`): it is started with this
//! process as its owner, so a crash, a kill or an update of the shell puts the taskbar back at once. Leaving the
//! desktop (a window, F11) or turning the setting off signals its release event.

use std::io;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::core::{HSTRING, PCWSTR};

/// Physical pixels kept for the bar and the dock: their logical sizes and margins, a small gap, the display scale.
pub fn reserve(metrics: &helios_theme::Metrics, scale: f32) -> (i32, i32) {
    let gap = 8.0;
    let top = metrics.margin_top + metrics.top_bar_height + gap;
    let bottom = metrics.dock_height + metrics.dock_bottom_margin + gap;
    ((top * scale).round() as i32, (bottom * scale).round() as i32)
}

/// A running guard owned by this process.
pub struct Takeover {
    child: Option<Child>,
    release: HANDLE,
    reserve: (i32, i32),
}

impl Takeover {
    pub fn start(data_dir: &Path, reserve: (i32, i32)) -> io::Result<Self> {
        let guard = std::env::current_exe()?.with_file_name("helios-guard.exe");
        if !guard.exists() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "helios-guard.exe is not beside the shell"));
        }
        let pid = std::process::id();
        // One event per guard: a guard still finishing for an earlier takeover keeps its own signal, and a new one
        // never sees it.
        static STARTS: AtomicU32 = AtomicU32::new(0);
        let name = format!("Local\\HeliosTaskbarGuard.Release.{pid}.{}", STARTS.fetch_add(1, Ordering::Relaxed));
        let wide = HSTRING::from(name.as_str());
        // SAFETY: a fresh manual-reset named event; the guard opens the same one.
        let release = unsafe { CreateEventW(None, true, false, PCWSTR(wide.as_ptr())) }.map_err(io::Error::other)?;
        let spawned = {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            Command::new(&guard)
                .arg("--owner")
                .arg(pid.to_string())
                .arg("--record")
                .arg(data_dir.join("taskbar-guard.json"))
                .arg("--reserve")
                .arg(format!("{},{}", reserve.0, reserve.1))
                .arg("--release")
                .arg(&name)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
        };
        match spawned {
            Ok(child) => Ok(Self { child: Some(child), release, reserve }),
            Err(error) => {
                // SAFETY: closing the handle we just created.
                unsafe {
                    let _ = CloseHandle(release);
                }
                Err(error)
            }
        }
    }

    pub fn reserve(&self) -> (i32, i32) {
        self.reserve
    }

    /// True while the guard process is alive (it exits early when another guard already runs).
    pub fn running(&mut self) -> bool {
        self.child.as_mut().is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }
}

impl Drop for Takeover {
    /// Signals the guard and lets it finish on its own; it restores the taskbar within a moment. Never blocks the UI.
    /// The event stays open until the guard has exited: a guard that has not opened it yet would otherwise create a
    /// fresh, unsignaled one and never let go.
    fn drop(&mut self) {
        // SAFETY: our own event handle.
        unsafe {
            let _ = SetEvent(self.release);
        }
        let release = self.release.0 as isize;
        let child = self.child.take();
        std::thread::spawn(move || {
            if let Some(mut child) = child {
                let _ = child.wait();
            }
            // SAFETY: the handle created in `start`, closed once, after the guard is gone.
            unsafe {
                let _ = CloseHandle(HANDLE(release as *mut _));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::reserve;

    #[test]
    fn the_reserve_covers_the_bar_and_the_dock_at_the_display_scale() {
        let metrics = helios_theme::Theme::default().metrics;
        let (top, bottom) = reserve(&metrics, 1.0);
        assert_eq!(top, (metrics.margin_top + metrics.top_bar_height + 8.0) as i32);
        assert_eq!(bottom, (metrics.dock_height + metrics.dock_bottom_margin + 8.0) as i32);
        let (top_150, _) = reserve(&metrics, 1.5);
        assert_eq!(top_150, ((metrics.margin_top + metrics.top_bar_height + 8.0) * 1.5).round() as i32);
    }
}
