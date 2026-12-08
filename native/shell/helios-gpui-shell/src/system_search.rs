//! What Quick Access finds beyond apps, windows and projects, as the Start menu's search would: Windows Settings
//! pages by name (`ms-settings:` URIs) and the files Windows lists as recent (`shell:Recent`).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One Windows Settings page Quick Access can open directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsPage {
    pub title: &'static str,
    pub uri: &'static str,
    /// Synonyms people type for the page, searched below the title.
    pub keywords: &'static str,
}

const fn page(title: &'static str, uri: &'static str, keywords: &'static str) -> SettingsPage {
    SettingsPage { title, uri, keywords }
}

/// Documented `ms-settings:` pages (learn.microsoft.com, "Launch the Windows Settings app"). Most exist on every
/// Windows 11 PC; a few depend on the edition or the hardware (Remote Desktop needs Pro or better; pen, touchpad,
/// mobile hotspot). Where a page is missing, Settings opens on its nearest page or its home, and a URI Windows
/// refuses outright is reported like any other failed open.
/// Windows' own Shut Down Windows dialog (sleep, restart, shut down, sign out, switch user), as Alt+F4 on the desktop
/// opens it.
pub const SHUT_DOWN_DIALOG: &str = "shell:::{3080F90D-D7AD-11D9-BD98-0000947B0257}";

pub const SETTINGS_PAGES: &[SettingsPage] = &[
    page("Display", "ms-settings:display", "screen resolution scale monitor brightness hdr night light"),
    page("Night light", "ms-settings:nightlight", "blue light warm color evening"),
    page("Sound", "ms-settings:sound", "audio speaker output input microphone volume"),
    page("Volume mixer", "ms-settings:apps-volume", "per app volume sound mixer"),
    page("Notifications", "ms-settings:notifications", "toast alerts do not disturb"),
    page("Focus", "ms-settings:focus", "do not disturb focus assist quiet hours"),
    page("Power & battery", "ms-settings:powersleep", "sleep battery saver energy power mode screen timeout"),
    page("Battery saver", "ms-settings:batterysaver", "energy saver power"),
    page("Storage", "ms-settings:storagesense", "disk space cleanup storage sense drive"),
    page("Multitasking", "ms-settings:multitasking", "snap windows alt tab virtual desktops"),
    page("Clipboard", "ms-settings:clipboard", "copy paste history"),
    page("Remote Desktop", "ms-settings:remotedesktop", "rdp remote access"),
    page("About", "ms-settings:about", "pc name specs windows version system info rename"),
    page("Bluetooth & devices", "ms-settings:bluetooth", "pair headphones mouse keyboard controller"),
    page("Printers & scanners", "ms-settings:printers", "printer scanner print"),
    page("Mouse", "ms-settings:mousetouchpad", "pointer cursor speed scroll buttons"),
    page("Touchpad", "ms-settings:devices-touchpad", "trackpad gestures"),
    page("AutoPlay", "ms-settings:autoplay", "usb removable media"),
    page("Wi-Fi", "ms-settings:network-wifi", "wireless network internet wlan"),
    page("Network & internet", "ms-settings:network-status", "ethernet connection internet adapter"),
    page("VPN", "ms-settings:network-vpn", "virtual private network"),
    page("Proxy", "ms-settings:network-proxy", "network proxy"),
    page("Mobile hotspot", "ms-settings:network-mobilehotspot", "tethering share internet"),
    page("Airplane mode", "ms-settings:network-airplanemode", "flight mode radios"),
    page("Background", "ms-settings:personalization-background", "wallpaper desktop picture"),
    page("Colors", "ms-settings:colors", "accent dark mode light mode theme"),
    page("Themes", "ms-settings:themes", "theme cursor icons"),
    page("Lock screen", "ms-settings:lockscreen", "lock screen picture spotlight"),
    page("Fonts", "ms-settings:fonts", "typeface font"),
    page("Start", "ms-settings:personalization-start", "start menu"),
    page("Taskbar", "ms-settings:taskbar", "taskbar explorer tray"),
    page("Installed apps", "ms-settings:appsfeatures", "uninstall programs remove apps features"),
    page("Default apps", "ms-settings:defaultapps", "open with file association browser"),
    page("Startup apps", "ms-settings:startupapps", "startup boot login launch"),
    page("Optional features", "ms-settings:optionalfeatures", "windows features add capability"),
    page("Your info", "ms-settings:yourinfo", "account profile picture microsoft account"),
    page("Sign-in options", "ms-settings:signinoptions", "password pin windows hello face fingerprint"),
    page("Email & accounts", "ms-settings:emailandaccounts", "mail calendar accounts work school"),
    page("Date & time", "ms-settings:dateandtime", "clock time zone"),
    page("Language & region", "ms-settings:regionlanguage", "language region locale keyboard"),
    page("Typing", "ms-settings:typing", "spelling autocorrect touch keyboard"),
    page("Gaming", "ms-settings:gaming-gamebar", "game bar xbox"),
    page("Game Mode", "ms-settings:gaming-gamemode", "gaming performance"),
    page("Captures", "ms-settings:gaming-gamedvr", "game recording clips screenshots"),
    page("Accessibility", "ms-settings:easeofaccess", "ease of access a11y"),
    page("Text size", "ms-settings:easeofaccess-display", "bigger text scale font size"),
    page("Narrator", "ms-settings:easeofaccess-narrator", "screen reader"),
    page("Magnifier", "ms-settings:easeofaccess-magnifier", "zoom"),
    page("Contrast themes", "ms-settings:easeofaccess-highcontrast", "high contrast"),
    page("Privacy & security", "ms-settings:privacy", "permissions"),
    page("Location", "ms-settings:privacy-location", "gps location privacy"),
    page("Camera privacy", "ms-settings:privacy-webcam", "webcam camera permission"),
    page("Microphone privacy", "ms-settings:privacy-microphone", "mic permission"),
    page("Windows Security", "ms-settings:windowsdefender", "antivirus defender firewall"),
    page("Windows Update", "ms-settings:windowsupdate", "updates patch upgrade"),
    page("Recovery", "ms-settings:recovery", "reset this pc advanced startup"),
    page("Activation", "ms-settings:activation", "license product key"),
    page("For developers", "ms-settings:developers", "developer mode sideload"),
];

/// A file Windows lists as recently opened: a shortcut in `shell:Recent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFile {
    /// The name shown, which is the shortcut's name without `.lnk` (usually the file name, extension included).
    pub name: String,
    /// The shortcut itself. Opening it opens the file, the way Explorer's Recent list does.
    pub link: PathBuf,
    pub modified: SystemTime,
}

impl RecentFile {
    /// The icon cache key for this file: one icon per file type, not per file, because recent files come and go and the
    /// icon cache lives as long as the shell. The type comes from the name, since every entry's link is a `.lnk`.
    /// Programs, shortcuts, icons and anything without an extension (folders, mostly) carry their own pictures, so
    /// they keep one each, under `recent:` keys that `forget_icons_of_gone_files` clears once the file leaves the list.
    pub fn icon_key(&self) -> String {
        let extension =
            Path::new(&self.name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        match extension.as_str() {
            "exe" | "lnk" | "url" | "ico" | "" => format!("recent:{}", self.link.display()),
            _ => format!("recent-type:{extension}"),
        }
    }
}

/// Drops the per-file icons (`recent:` keys) of files that are no longer in `files`, so a long-running shell does not
/// keep a picture for every program and folder that ever passed through the list. A dropped icon that comes back is
/// simply loaded again.
pub fn forget_icons_of_gone_files<V>(icons: &mut std::collections::HashMap<String, V>, files: &[RecentFile]) {
    let current: std::collections::HashSet<String> = files.iter().map(RecentFile::icon_key).collect();
    icons.retain(|key, _| !key.starts_with("recent:") || current.contains(key));
}

/// `%APPDATA%\Microsoft\Windows\Recent`, the folder behind `shell:Recent`.
pub fn recent_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| PathBuf::from(appdata).join(r"Microsoft\Windows\Recent"))
}

/// The newest `limit` shortcuts in `dir`, newest first. Anything unreadable is skipped.
pub fn recent_files(dir: &Path, limit: usize) -> Vec<RecentFile> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<RecentFile> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let link = entry.path();
            if !link.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
                return None;
            }
            let name = link.file_stem()?.to_string_lossy().trim().to_string();
            if name.is_empty() {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some(RecentFile { name, link, modified })
        })
        .collect();
    files.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.cmp(&b.name)));
    files.truncate(limit);
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::time::Duration;

    #[test]
    fn settings_pages_are_unique_well_formed_uris() {
        let mut uris = HashSet::new();
        let mut titles = HashSet::new();
        for page in SETTINGS_PAGES {
            assert!(page.uri.starts_with("ms-settings:") && page.uri.len() > "ms-settings:".len(), "{}", page.uri);
            assert!(!page.uri.contains(char::is_whitespace), "{}", page.uri);
            assert!(uris.insert(page.uri), "duplicate {}", page.uri);
            assert!(titles.insert(page.title), "duplicate {}", page.title);
        }
    }

    #[test]
    fn settings_pages_are_found_by_what_people_type() {
        let best = |query: &str| {
            SETTINGS_PAGES
                .iter()
                .filter_map(|page| {
                    let title = crate::palette::score(query, page.title);
                    let keywords = crate::palette::score(query, page.keywords).map(|s| s.saturating_sub(250));
                    title.max(keywords).map(|score| (score, page.title))
                })
                .max_by_key(|(score, _)| *score)
                .map(|(_, title)| title)
        };
        assert_eq!(best("wallpaper"), Some("Background"));
        assert_eq!(best("uninstall"), Some("Installed apps"));
        assert_eq!(best("bluetooth"), Some("Bluetooth & devices"));
        assert_eq!(best("dark mode"), Some("Colors"));
        assert_eq!(best("display"), Some("Display"));
    }

    #[test]
    fn recent_files_are_the_newest_shortcuts_first() {
        let dir = std::env::temp_dir().join(format!("helios-recent-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemTime::now();
        for (name, age) in [("report.docx.lnk", 30), ("photo.png.lnk", 10), ("notes.txt.lnk", 20), ("desktop.ini", 0)] {
            let path = dir.join(name);
            std::fs::write(&path, b"x").unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(now - Duration::from_secs(age)).unwrap();
        }
        let files = recent_files(&dir, 2);
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["photo.png", "notes.txt"], "desktop.ini is not a shortcut; only the newest two");
        assert_eq!(files[0].link, dir.join("photo.png.lnk"));
        assert!(recent_files(&dir.join("missing"), 5).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_files_share_an_icon_per_type() {
        let file = |name: &str| RecentFile {
            name: name.into(),
            link: PathBuf::from(format!(r"C:\Recent\{name}.lnk")),
            modified: SystemTime::UNIX_EPOCH,
        };
        assert_eq!(file("report.docx").icon_key(), "recent-type:docx");
        assert_eq!(file("Notes.DOCX").icon_key(), file("report.docx").icon_key(), "one entry for every Word file");
        // Their own pictures: one each.
        assert_eq!(file("setup.exe").icon_key(), r"recent:C:\Recent\setup.exe.lnk");
        assert_eq!(file("Downloads").icon_key(), r"recent:C:\Recent\Downloads.lnk");
    }

    #[test]
    fn icons_of_files_that_left_the_list_are_forgotten() {
        let file = |name: &str| RecentFile {
            name: name.into(),
            link: PathBuf::from(format!(r"C:\Recent\{name}.lnk")),
            modified: SystemTime::UNIX_EPOCH,
        };
        let mut icons: std::collections::HashMap<String, u8> = [
            (file("Downloads").icon_key(), 1),
            (file("Projects").icon_key(), 2),
            (file("report.docx").icon_key(), 3),
            ("notepad".to_string(), 4),
        ]
        .into();
        forget_icons_of_gone_files(&mut icons, &[file("Projects")]);
        let mut keys: Vec<&str> = icons.keys().map(String::as_str).collect();
        keys.sort();
        // The shared per-type icon and other kinds of keys (apps) are not the recent list's to clear.
        assert_eq!(keys, ["notepad", r"recent-type:docx", r"recent:C:\Recent\Projects.lnk"]);
    }
}
