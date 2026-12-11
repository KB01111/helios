//! The notification center: the toasts Windows is holding, read with `UserNotificationListener`.
//!
//! Windows keeps drawing toasts itself; Helios never suppresses them. With Explorer's taskbar hidden there is no
//! bell to reach the history, so the Helios bar gets one: a count, a list, dismiss and clear all. Reading needs the
//! Helios package's identity and the `userNotificationListener` capability, and the person's consent, which Windows
//! asks for once (and Settings > Privacy > Notifications can change). A development build without a package, or a
//! refused consent, shows why and offers Windows' own notification center instead.

/// Whether Helios may read the toasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Allowed,
    /// Not asked yet.
    Unspecified,
    Denied,
    /// No package identity (a development build) or no listener on this Windows.
    Unavailable,
}

/// One toast in the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub id: u32,
    pub app: String,
    /// The app's AppUserModelID, to open it from the list (`shell:AppsFolder\<id>`); empty when Windows does not say.
    pub aumid: String,
    pub title: String,
    pub body: String,
    /// When it arrived, in seconds since the Unix epoch.
    pub time: i64,
}

/// Newest first; toasts with no text at all are left out.
pub fn arrange(mut toasts: Vec<Toast>) -> Vec<Toast> {
    toasts.retain(|toast| !toast.title.trim().is_empty() || !toast.body.trim().is_empty());
    toasts.sort_by(|a, b| b.time.cmp(&a.time).then(b.id.cmp(&a.id)));
    toasts
}

/// How long ago, as the list shows it: `now`, `5 min`, `3 h`, `2 d`.
pub fn ago(time: i64, now: i64) -> String {
    let seconds = (now - time).max(0);
    match seconds {
        0..60 => "now".into(),
        60..3_600 => format!("{} min", seconds / 60),
        3_600..86_400 => format!("{} h", seconds / 3_600),
        _ => format!("{} d", seconds / 86_400),
    }
}

/// Windows `DateTime` (100 ns ticks since 1601) to Unix seconds.
pub fn unix_seconds(ticks: i64) -> i64 {
    ticks / 10_000_000 - 11_644_473_600
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use futures::channel::mpsc::UnboundedSender;
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
    use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification};

    use super::{Access, Toast, arrange, unix_seconds};

    fn listener() -> Option<UserNotificationListener> {
        UserNotificationListener::Current().ok()
    }

    fn access_of(status: UserNotificationListenerAccessStatus) -> Access {
        match status {
            UserNotificationListenerAccessStatus::Allowed => Access::Allowed,
            UserNotificationListenerAccessStatus::Denied => Access::Denied,
            _ => Access::Unspecified,
        }
    }

    /// Whether Helios may read the toasts, without asking.
    pub fn access() -> Access {
        match listener().map(|l| l.GetAccessStatus()) {
            Some(Ok(status)) => access_of(status),
            _ => Access::Unavailable,
        }
    }

    /// Asks the person (once; Windows remembers the answer). Windows wants the request made on the UI thread, so call
    /// this there; the answer it returns waits for the person, so run that on a worker.
    pub fn request_access() -> impl FnOnce() -> Access + Send + 'static {
        let request = listener().map(|listener| listener.RequestAccessAsync());
        move || match request {
            None => Access::Unavailable,
            Some(Ok(op)) => op.join().map(access_of).unwrap_or_else(|_| access()),
            Some(Err(_)) => access(),
        }
    }

    fn read(toast: &UserNotification) -> Option<Toast> {
        let id = toast.Id().ok()?;
        let info = toast.AppInfo().ok();
        let app = info
            .as_ref()
            .and_then(|info| info.DisplayInfo().ok())
            .and_then(|display| display.DisplayName().ok())
            .map(|name| name.to_string())
            .unwrap_or_default();
        let aumid = info.and_then(|info| info.AppUserModelId().ok()).map(|id| id.to_string()).unwrap_or_default();
        let time = toast.CreationTime().map(|t| unix_seconds(t.UniversalTime)).unwrap_or(0);
        let texts: Vec<String> = toast
            .Notification()
            .and_then(|n| n.Visual())
            .and_then(|visual| visual.GetBinding(&KnownNotificationBindings::ToastGeneric()?))
            .and_then(|binding| binding.GetTextElements())
            .map(|elements| elements.into_iter().filter_map(|text| text.Text().ok()).map(|t| t.to_string()).collect())
            .unwrap_or_default();
        let mut texts = texts.into_iter().filter(|t| !t.trim().is_empty());
        let title = texts.next().unwrap_or_default();
        let body = texts.collect::<Vec<_>>().join("\n");
        Some(Toast { id, app, aumid, title, body, time })
    }

    /// The toasts Windows holds, newest first; empty without access.
    pub fn toasts() -> Vec<Toast> {
        let Some(listener) = listener() else { return Vec::new() };
        if listener.GetAccessStatus().ok() != Some(UserNotificationListenerAccessStatus::Allowed) {
            return Vec::new();
        }
        let Ok(list) = listener.GetNotificationsAsync(NotificationKinds::Toast).and_then(|op| op.join()) else {
            return Vec::new();
        };
        arrange(list.into_iter().filter_map(|toast| read(&toast)).collect())
    }

    /// Removes these toasts from Windows' history (they leave Windows' notification center too). Only the toasts the
    /// center shows, never the whole history, which can hold toasts it leaves out. `false` when any stays.
    pub fn dismiss(ids: &[u32]) -> bool {
        let Some(listener) = listener() else { return false };
        // Every id is tried, even after one fails.
        ids.iter().filter(|&&id| listener.RemoveNotification(id).is_err()).count() == 0
    }

    /// Asks Windows to say when a toast arrives or leaves. `false` when it will not (then the shell reads the history
    /// when the bell opens, and once a minute while the desktop is visible).
    pub fn watch(changes: UnboundedSender<()>) -> bool {
        let Some(listener) = listener() else { return false };
        if listener.GetAccessStatus().ok() != Some(UserNotificationListenerAccessStatus::Allowed) {
            return false;
        }
        let handler = TypedEventHandler::new(move |_, _| {
            let _ = changes.unbounded_send(());
            Ok(())
        });
        let watching = listener.NotificationChanged(&handler).is_ok();
        // The registration lives as long as the process (the shell never stops listening), and so does the listener
        // it was made on.
        std::mem::forget(listener);
        watching
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(id: u32, title: &str, time: i64) -> Toast {
        Toast { id, app: "App".into(), aumid: String::new(), title: title.into(), body: String::new(), time }
    }

    #[test]
    fn toasts_are_newest_first_and_empty_ones_dropped() {
        let arranged = arrange(vec![toast(1, "old", 10), toast(2, "", 30), toast(3, "new", 20), toast(4, "tie", 20)]);
        let ids: Vec<u32> = arranged.iter().map(|t| t.id).collect();
        assert_eq!(ids, [4, 3, 1]);
    }

    #[test]
    fn ages_read_short() {
        assert_eq!(ago(100, 130), "now");
        assert_eq!(ago(0, 300), "5 min");
        assert_eq!(ago(0, 3 * 3_600 + 5), "3 h");
        assert_eq!(ago(0, 2 * 86_400), "2 d");
        assert_eq!(ago(500, 100), "now", "a clock that went back");
    }

    #[test]
    fn windows_ticks_convert_to_unix_seconds() {
        // 2026-01-01T00:00:00Z.
        assert_eq!(unix_seconds(134_116_992_000_000_000), 1_767_225_600);
    }

    #[cfg(windows)]
    #[test]
    fn a_build_without_a_package_reports_the_listener_unavailable_or_answers() {
        // Read-only: never asks for access.
        let access = access();
        eprintln!("notification access: {access:?}");
        if access != Access::Allowed {
            assert!(toasts().is_empty());
        }
    }
}
