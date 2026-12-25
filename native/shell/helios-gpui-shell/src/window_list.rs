//! Pure window-list eligibility and task identity policies. The style rules are adapted from WinRust
//! (`common/src/window_list.rs`, revision add12935f1c4b4f7d405cd7da0ca944e11c37f74), under its MIT license.
//!
//! Copyright (c) 2026 Lemxy. Full upstream MIT notice: `../assets/WinRust-LICENSE.txt`.

const APPWINDOW: u32 = 0x0004_0000;
const TOOLWINDOW: u32 = 0x0000_0080;
const NOACTIVATE: u32 = 0x0800_0000;
const APP_FRAME: u32 = 0x0008_0000 | 0x0002_0000; // WS_SYSMENU | WS_MINIMIZEBOX

/// Windows asking for their own taskbar button may be owned or titleless. An ordinary untitled helper is not an app.
pub fn listed(owned: bool, titled: bool, ex: u32, style: u32) -> bool {
    let explicit = ex & APPWINDOW != 0;
    let tool = ex & TOOLWINDOW != 0;
    (!owned || explicit)
        && (!tool || (explicit && ex & NOACTIVATE == 0))
        && (titled || explicit || style & APP_FRAME == APP_FRAME)
}

/// The nearest eligible task in the owner chain, not necessarily its root owner. Only a limited walk is needed;
/// a disappearing or malformed/cyclic chain returns no match and callers can use the existing root-owner fallback.
pub fn nearest_task<T: Copy + Eq>(
    start: T,
    mut eligible: impl FnMut(T) -> bool,
    mut owner: impl FnMut(T) -> Option<T>,
) -> Option<T> {
    let mut current = start;
    for _ in 0..32 {
        if eligible(current) {
            return Some(current);
        }
        let next = owner(current)?;
        if next == current {
            return None;
        }
        current = next;
    }
    None
}

/// Stable display label for an untitled but legitimate app window, using the existing process identity.
pub fn fallback_title<'a>(exe: &'a str, app_id: Option<&'a str>) -> &'a str {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or_default();
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    if (stem.is_empty() || stem.eq_ignore_ascii_case("ApplicationFrameHost"))
        && let Some(id) = app_id.filter(|id| !id.is_empty())
    {
        // AUMID's package family is less ambiguous than its frequent "!App" suffix.
        let family = id.split('!').next().unwrap_or(id);
        let friendly = family.split_once('_').map_or(family, |(name, _)| name);
        if !friendly.is_empty() {
            return friendly;
        }
    }
    if stem.is_empty() { "Application" } else { stem }
}

pub fn update_switcher_title(title: &mut String, observed: &[u16], fallback: &str) -> bool {
    if observed.is_empty() {
        if title == fallback {
            return false;
        }
        title.clear();
        title.push_str(fallback);
        return true;
    }
    // Compare the displayed lossy text without allocating; an unpaired surrogate must compare equal to the existing
    // replacement character. The title may transition back from the fallback on a subsequent successful read.
    let changed = !char::decode_utf16(observed.iter().copied())
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .eq(title.chars());
    if changed {
        *title = String::from_utf16_lossy(observed);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_untitled_real_apps_but_not_untitled_helpers() {
        assert!(listed(false, false, APPWINDOW, 0));
        assert!(listed(false, false, 0, APP_FRAME));
        assert!(!listed(false, false, 0, 0));
        assert!(!listed(false, false, 0, 0x8000_0000)); // Popup splash
        assert!(!listed(false, false, 0, 0x0008_0000)); // System menu alone is not an app frame.
        assert!(listed(false, true, 0, 0));
    }

    #[test]
    fn owns_a_button_only_when_explicit_and_never_uses_tool_overlays() {
        assert!(listed(true, true, APPWINDOW, 0));
        assert!(!listed(true, true, 0, APP_FRAME));
        assert!(!listed(false, true, TOOLWINDOW, APP_FRAME));
        assert!(listed(false, true, TOOLWINDOW | APPWINDOW, 0));
        assert!(!listed(false, true, TOOLWINDOW | APPWINDOW | NOACTIVATE, APP_FRAME));
    }

    #[test]
    fn active_owned_app_stays_its_own_task_even_with_a_modal_dialog() {
        // 1: independent root app, 2: owned APPWINDOW, 3: modal dialog owned by 2.
        let owner = |id| match id {
            3 => Some(2),
            2 => Some(1),
            _ => None,
        };
        let eligible = |id| id == 1 || id == 2;
        assert_eq!(nearest_task(3, eligible, owner), Some(2));
        assert_eq!(nearest_task(2, eligible, owner), Some(2));
        assert_eq!(nearest_task(1, eligible, owner), Some(1));
        // Bounded and fail-closed in the face of unexpected native ownership data.
        assert_eq!(nearest_task(1, |_| false, |id| Some(3 - id)), None);
        assert_eq!(nearest_task(1, |_| false, |_| Some(1)), None);
    }

    #[test]
    fn titleless_label_uses_process_identity_and_updates_only_when_visible_text_changes() {
        assert_eq!(fallback_title(r"C:\Tools\MyApp.exe", None), "MyApp");
        assert_eq!(
            fallback_title(r"C:\Windows\ApplicationFrameHost.exe", Some("Microsoft.Calculator_foo!App")),
            "Microsoft.Calculator"
        );
        let mut title = "Report".to_owned();
        assert!(update_switcher_title(&mut title, &[], "MyApp"));
        assert_eq!(title, "MyApp");
        assert!(!update_switcher_title(&mut title, &[], "MyApp"));
        assert!(update_switcher_title(&mut title, &[0x0041], "MyApp"));
        assert_eq!(title, "A");
    }
}
