//! Overlay focus restoration and Windows Focus (`Windows.UI.Shell.FocusSessionManager`), which silences notification banners while it runs. The
//! bell and the notification center follow it, wherever it is turned on (the Clock app, Settings, Windows' own
//! notification center). Starting and ending a session is a Limited Access Feature
//! (`com.microsoft.windows.focussessionmanager.1`, refused without Microsoft's unlock token), so the notification
//! center opens Windows' settings to change it instead.

/// Return to the control that opened an overlay if it survived the layout change.
/// A removed control must never become the keyboard target.
pub fn return_target<T>(previous: Option<T>, rendered: impl FnOnce(&T) -> bool, fallback: impl FnOnce() -> T) -> T {
    previous.filter(rendered).unwrap_or_else(fallback)
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use futures::channel::mpsc::UnboundedSender;
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Shell::FocusSessionManager;

    fn manager() -> Option<FocusSessionManager> {
        if !FocusSessionManager::IsSupported().unwrap_or(false) {
            return None;
        }
        FocusSessionManager::GetDefault().ok()
    }

    /// Whether Focus is on; `None` when this Windows has no Focus.
    pub fn active() -> Option<bool> {
        manager()?.IsFocusActive().ok()
    }

    /// Says when Focus turns on or off (from anywhere). `false` when Windows will not. Read [`active`] after this, so a
    /// change while registering is not missed.
    pub fn watch(changes: UnboundedSender<bool>) -> bool {
        let Some(manager) = manager() else { return false };
        let handler = TypedEventHandler::new(move |sender: windows::core::Ref<FocusSessionManager>, _| {
            if let Some(manager) = sender.as_ref() {
                let _ = changes.unbounded_send(manager.IsFocusActive().unwrap_or(false));
            }
            Ok(())
        });
        let watching = manager.IsFocusActiveChanged(&handler).is_ok();
        if watching {
            // The registration lives as long as the process, and so does the manager it was made on.
            std::mem::forget(manager);
        }
        watching
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn closing_an_overlay_preserves_a_live_target_or_uses_the_launcher() {
        let restore = |previous| super::return_target(previous, |id| *id != "removed", || "launcher");
        assert_eq!(restore(Some("files")), "files");
        assert_eq!(restore(Some("removed")), "launcher");
        assert_eq!(restore(None), "launcher");
    }

    #[test]
    fn reads_focus_on_this_pc() {
        eprintln!("focus active={:?}", super::active());
    }
}

/// Only the launch belonging to this summon may clear its return target.
pub fn clear_summon_if_current(from: &mut Option<isize>, current: &mut u64, launched: u64) {
    if *current == launched {
        *from = None;
        *current = current.wrapping_add(1);
    }
}

#[cfg(test)]
mod summon_tests {
    #[test]
    fn an_earlier_launch_completion_cannot_clear_a_newer_summon() {
        let mut from = Some(42);
        let mut generation = 12;
        super::clear_summon_if_current(&mut from, &mut generation, 11);
        assert_eq!((from, generation), (Some(42), 12));
        super::clear_summon_if_current(&mut from, &mut generation, 12);
        assert_eq!((from, generation), (None, 13));
    }
}
