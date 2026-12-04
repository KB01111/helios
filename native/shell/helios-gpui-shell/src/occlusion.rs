//! Whether the desktop can be seen. Mirrors `Helios.Library.DesktopFeel.Occluded`, so the shell and the hub stop
//! their continuous work (live sampling, particles, animated backdrops) under the same conditions.

/// A rectangle as Windows reports it: left, top, right, bottom.
pub type Rect = (i32, i32, i32, i32);

/// True when a maximized or full-screen window covers the monitor the desktop is on, or the desktop itself is
/// minimized. `window` is the foreground window (None when there is none, or it is the shell itself); `work_area` is
/// the monitor minus any taskbar.
pub fn occluded(
    window: Option<Rect>,
    window_maximized: bool,
    monitor: Rect,
    work_area: Rect,
    desktop_minimized: bool,
) -> bool {
    if desktop_minimized {
        return true;
    }
    let Some((left, top, right, bottom)) = window else { return false };
    if right <= left || bottom <= top {
        return false;
    }
    let covers = |r: Rect| left <= r.0 && top <= r.1 && right >= r.2 && bottom >= r.3;
    covers(monitor) || (window_maximized && covers(work_area))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Rect = (0, 0, 2560, 1440);
    const WORK: Rect = (0, 0, 2560, 1392);

    #[test]
    fn a_full_screen_game_covers_the_desktop() {
        assert!(occluded(Some(MONITOR), false, MONITOR, WORK, false));
    }

    #[test]
    fn a_spanning_window_can_cover_the_monitor_with_its_center_elsewhere() {
        assert!(occluded(Some((0, 0, 6000, 1440)), false, MONITOR, WORK, false));
        assert!(occluded(Some((0, 0, 6000, 1392)), true, MONITOR, WORK, false));
    }

    #[test]
    fn a_maximized_window_covers_it_through_its_invisible_borders() {
        assert!(occluded(Some((-8, -8, 2568, 1400)), true, MONITOR, WORK, false));
        // The same rectangle without the maximized state (a big window someone dragged) still leaves the desktop.
        assert!(!occluded(Some((-8, -8, 2568, 1400)), false, MONITOR, WORK, false));
    }

    #[test]
    fn ordinary_windows_and_other_monitors_leave_it_visible() {
        assert!(!occluded(Some((200, 200, 1400, 1000)), false, MONITOR, WORK, false));
        assert!(!occluded(Some((2560, 0, 5120, 1440)), true, MONITOR, WORK, false));
        assert!(!occluded(None, false, MONITOR, WORK, false));
        assert!(!occluded(Some((10, 10, 10, 10)), true, MONITOR, WORK, false));
    }

    #[test]
    fn a_minimized_desktop_is_occluded() {
        assert!(occluded(None, false, MONITOR, WORK, true));
    }
}
