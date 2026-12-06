//! The Quick Access shortcut: parsed from `shell-state.json` (`quickAccessShortcut`, GPUI's `alt-space` form) into
//! a `RegisterHotKey` modifier set and virtual-key code, so the palette opens from any app. Parsing is pure and
//! tested; the registration thread lives in `win32::start_hotkey`.

/// `RegisterHotKey` modifier bits.
pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;

/// The default shortcut. Alt+Space is what launchers on Windows use; the window menu it replaces stays on
/// Alt+Space in apps whenever Helios's shortcut is set to something else or turned off.
pub const DEFAULT: &str = "alt-space";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
}

fn virtual_key(key: &str) -> Option<u32> {
    let key = key.to_ascii_lowercase();
    if let [c] = key.as_bytes() {
        return match c {
            b'a'..=b'z' => Some(u32::from(c.to_ascii_uppercase())),
            b'0'..=b'9' => Some(u32::from(*c)),
            b'`' => Some(0xC0),
            b'-' => Some(0xBD),
            b'=' => Some(0xBB),
            b'[' => Some(0xDB),
            b']' => Some(0xDD),
            b'\\' => Some(0xDC),
            b';' => Some(0xBA),
            b'\'' => Some(0xDE),
            b',' => Some(0xBC),
            b'.' => Some(0xBE),
            b'/' => Some(0xBF),
            _ => None,
        };
    }
    if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok())
        && (1..=24).contains(&n)
    {
        return Some(0x70 + n - 1);
    }
    Some(match key.as_str() {
        "space" => 0x20,
        "enter" => 0x0D,
        "tab" => 0x09,
        "backspace" => 0x08,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        _ => return None,
    })
}

fn is_function_key(vk: u32) -> bool {
    (0x70..=0x87).contains(&vk)
}

/// Splits `ctrl-alt-space` into modifiers and key; `ctrl--` is Ctrl and the minus key.
fn split(spec: &str) -> (Vec<&str>, &str) {
    let spec = spec.trim();
    if let Some(prefix) = spec.strip_suffix("--") {
        return (prefix.split('-').filter(|p| !p.is_empty()).collect(), "-");
    }
    match spec.rsplit_once('-') {
        Some((modifiers, key)) => (modifiers.split('-').collect(), key),
        None => (Vec::new(), spec),
    }
}

/// Parses a shortcut. It needs Ctrl, Alt or Win (Shift alone would swallow typing), except for F-keys.
pub fn parse(spec: &str) -> Result<Hotkey, String> {
    let (parts, key) = split(spec);
    let mut modifiers = 0;
    for part in parts {
        modifiers |= match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => MOD_CONTROL,
            "alt" => MOD_ALT,
            "shift" => MOD_SHIFT,
            "win" | "super" | "cmd" | "platform" | "meta" => MOD_WIN,
            other => return Err(format!("unknown modifier \"{other}\"")),
        };
    }
    let vk = virtual_key(key).ok_or_else(|| format!("unknown key \"{key}\""))?;
    if modifiers & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0 && !is_function_key(vk) {
        return Err("add Ctrl, Alt or Win, or use an F-key".into());
    }
    Ok(Hotkey { modifiers, vk })
}

/// The same shortcut in GPUI's keystroke syntax, for the in-window binding.
pub fn keystroke(spec: &str) -> Option<String> {
    let hotkey = parse(spec).ok()?;
    let (_, key) = split(spec);
    let mut out = String::new();
    for (bit, name) in [(MOD_CONTROL, "ctrl-"), (MOD_ALT, "alt-"), (MOD_SHIFT, "shift-"), (MOD_WIN, "win-")] {
        if hotkey.modifiers & bit != 0 {
            out.push_str(name);
        }
    }
    out.push_str(&key.to_ascii_lowercase());
    Some(out)
}

/// How the shortcut is written in hints: `Alt+Space`.
pub fn label(spec: &str) -> String {
    let Ok(hotkey) = parse(spec) else { return spec.to_string() };
    let (_, key) = split(spec);
    let mut parts: Vec<String> = [(MOD_CONTROL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift"), (MOD_WIN, "Win")]
        .iter()
        .filter(|(bit, _)| hotkey.modifiers & bit != 0)
        .map(|(_, name)| name.to_string())
        .collect();
    let mut chars = key.chars();
    let key = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    };
    parts.push(key);
    parts.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modifiers_and_keys() {
        assert_eq!(parse("alt-space"), Ok(Hotkey { modifiers: MOD_ALT, vk: 0x20 }));
        assert_eq!(parse("Ctrl-Shift-K"), Ok(Hotkey { modifiers: MOD_CONTROL | MOD_SHIFT, vk: 0x4B }));
        assert_eq!(parse("win-alt-1"), Ok(Hotkey { modifiers: MOD_WIN | MOD_ALT, vk: 0x31 }));
        assert_eq!(parse("ctrl--"), Ok(Hotkey { modifiers: MOD_CONTROL, vk: 0xBD }));
        assert_eq!(parse("f13"), Ok(Hotkey { modifiers: 0, vk: 0x7C }));
        assert_eq!(parse(" super-pagedown "), Ok(Hotkey { modifiers: MOD_WIN, vk: 0x22 }));
    }

    #[test]
    fn rejects_shortcuts_that_would_eat_typing_or_do_not_exist() {
        assert!(parse("space").is_err());
        assert!(parse("shift-a").is_err());
        assert!(parse("hyper-space").is_err());
        assert!(parse("ctrl-f25").is_err());
        assert!(parse("ctrl-banana").is_err());
        assert!(parse("").is_err());
    }

    #[test]
    fn writes_gpui_keystrokes_and_labels() {
        assert_eq!(keystroke("Alt-Space").as_deref(), Some("alt-space"));
        assert_eq!(keystroke("shift-ctrl-k").as_deref(), Some("ctrl-shift-k"));
        assert_eq!(keystroke("super-alt-p").as_deref(), Some("alt-win-p"));
        assert_eq!(keystroke("nope"), None);
        assert_eq!(label("alt-space"), "Alt+Space");
        assert_eq!(label("ctrl-shift-k"), "Ctrl+Shift+K");
        assert_eq!(label("ctrl--"), "Ctrl+-");
    }
}
