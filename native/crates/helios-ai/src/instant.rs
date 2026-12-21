//! Tier-0 local instant command grammar (< 5 ms, 0 LLM tokens, 100% deterministic).
//!
//! Only unambiguous, compact desktop commands match here; natural-language questions,
//! multi-clause prompts, and anything ending with `?` return `None` so they route to the LLM.

/// Top-bar workspace modes supported by Helios Desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InstantMode {
    Work,
    Play,
    Games,
}

impl InstantMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Work => "work",
            Self::Play => "play",
            Self::Games => "games",
        }
    }
}

/// Tiling layouts supported by Helios Desktop's window tiler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TilingLayout {
    Mosaic,
    Code,
    Dwindle,
    Master,
    Scrolling,
}

impl TilingLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mosaic => "mosaic",
            Self::Code => "code",
            Self::Dwindle => "dwindle",
            Self::Master => "master",
            Self::Scrolling => "scrolling",
        }
    }
}

/// Deterministic Tier-0 local command parsed without invoking any LLM API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstantCommand {
    SwitchMode { mode: InstantMode },
    SwitchWorkspace { name: String },
    SetTilingLayout { layout: TilingLayout },
    Retile,
    ToggleTiling,
    LaunchApp { app: String },
    HeliosStatus,
    HeliosDoctor,
}

impl InstantCommand {
    /// Canonical Tier-1 tool name corresponding to this instant command (for telemetry / step UI).
    pub fn tool_name(&self) -> &'static str {
        match self {
            Self::SwitchMode { .. } | Self::SwitchWorkspace { .. } => "helios_switch_workspace",
            Self::SetTilingLayout { .. } => "helios_set_tiling_layout",
            Self::Retile | Self::ToggleTiling => "helios_retile",
            Self::LaunchApp { .. } => "helios_launch_app",
            Self::HeliosStatus => "helios_status",
            Self::HeliosDoctor => "helios_doctor",
        }
    }

    /// Human-readable one-line summary for `StepStarted` events.
    pub fn summary(&self) -> String {
        match self {
            Self::SwitchMode { mode } => format!("Switch to {} mode", mode.as_str()),
            Self::SwitchWorkspace { name } => format!("Switch workspace to {name}"),
            Self::SetTilingLayout { layout } => format!("Set tiling layout to {}", layout.as_str()),
            Self::Retile => "Retile windows".to_owned(),
            Self::ToggleTiling => "Toggle window tiling".to_owned(),
            Self::LaunchApp { app } => format!("Launch {app}"),
            Self::HeliosStatus => "Check Helios status".to_owned(),
            Self::HeliosDoctor => "Run Helios doctor".to_owned(),
        }
    }
}

const MAX_INSTANT_PROMPT_CHARS: usize = 80;

/// Stopwords that signal a natural-language sentence rather than a direct app/workspace target.
const NATURAL_LANGUAGE_STOPWORDS: [&str; 22] = [
    "a", "an", "the", "my", "our", "your", "this", "that", "all", "and", "or", "then", "to", "for", "with", "in", "on",
    "at", "from", "about", "how", "why",
];

fn has_shell_metachars(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '|' | ';' | '&' | '>' | '<' | '`' | '$' | '(' | ')' | '{' | '}' | '?'))
}

fn is_valid_short_target(raw: &str) -> bool {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 3 {
        return false;
    }
    if has_shell_metachars(raw) {
        return false;
    }
    // Reject obvious natural-language clauses ("open a PR", "open the settings and change theme").
    if tokens.iter().any(|t| NATURAL_LANGUAGE_STOPWORDS.contains(&t.to_ascii_lowercase().as_str())) {
        return false;
    }
    true
}

fn parse_mode(word: &str) -> Option<InstantMode> {
    match word {
        "work" => Some(InstantMode::Work),
        "play" => Some(InstantMode::Play),
        "games" | "game" => Some(InstantMode::Games),
        _ => None,
    }
}

fn parse_layout(word: &str) -> Option<TilingLayout> {
    match word {
        "mosaic" => Some(TilingLayout::Mosaic),
        "code" => Some(TilingLayout::Code),
        "dwindle" => Some(TilingLayout::Dwindle),
        "master" => Some(TilingLayout::Master),
        "scrolling" => Some(TilingLayout::Scrolling),
        _ => None,
    }
}

/// Parses a user prompt into a Tier-0 [`InstantCommand`] if it matches the local command grammar.
///
/// Returns `None` for any question, multi-line input, or natural-language request so the
/// orchestrator routes it to the LLM instead.
pub fn parse_instant_command(prompt: &str) -> Option<InstantCommand> {
    let trimmed = prompt.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_INSTANT_PROMPT_CHARS
        || trimmed.contains('\n')
        || trimmed.contains('\r')
        || trimmed.contains('?')
    {
        return None;
    }

    // Strip optional trailing sentence-end punctuation ('.' or '!') only.
    let stripped = trimmed.trim_end_matches(['.', '!']).trim();
    if stripped.is_empty() {
        return None;
    }

    let orig_tokens: Vec<&str> = stripped.split_whitespace().collect();
    let lower_tokens: Vec<String> = orig_tokens.iter().map(|t| t.to_ascii_lowercase()).collect();
    let refs: Vec<&str> = lower_tokens.iter().map(String::as_str).collect();

    match refs.as_slice() {
        // Helios status / doctor
        ["status"] | ["helios", "status"] => Some(InstantCommand::HeliosStatus),
        ["doctor"] | ["helios", "doctor"] => Some(InstantCommand::HeliosDoctor),

        // Tiling actions
        ["retile"] | ["retile", "windows"] => Some(InstantCommand::Retile),
        ["toggle", "tiling"] => Some(InstantCommand::ToggleTiling),
        ["tile", layout] | ["layout", layout] | ["set", "layout", layout] => {
            parse_layout(layout).map(|layout| InstantCommand::SetTilingLayout { layout })
        }

        // Workspace mode switching
        ["switch", "to", mode] | [mode, "mode"] | ["mode", mode] => {
            parse_mode(mode).map(|mode| InstantCommand::SwitchMode { mode })
        }

        // Named workspace switching: "switch workspace <name>" / "switch to workspace <name>"
        ["switch", "workspace", rest @ ..] if !rest.is_empty() => {
            let name = orig_tokens[2..].join(" ");
            if is_valid_short_target(&name) { Some(InstantCommand::SwitchWorkspace { name }) } else { None }
        }
        ["switch", "to", "workspace", rest @ ..] if !rest.is_empty() => {
            let name = orig_tokens[3..].join(" ");
            if is_valid_short_target(&name) { Some(InstantCommand::SwitchWorkspace { name }) } else { None }
        }

        // App launching: "open <app>" / "launch <app>"
        ["open" | "launch", rest @ ..] if !rest.is_empty() => {
            let app = orig_tokens[1..].join(" ");
            if is_valid_short_target(&app) { Some(InstantCommand::LaunchApp { app }) } else { None }
        }

        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mode_and_workspace_commands_case_insensitively() {
        assert_eq!(
            parse_instant_command("switch to work"),
            Some(InstantCommand::SwitchMode { mode: InstantMode::Work })
        );
        assert_eq!(
            parse_instant_command("SWITCH TO PLAY!"),
            Some(InstantCommand::SwitchMode { mode: InstantMode::Play })
        );
        assert_eq!(
            parse_instant_command("switch to games"),
            Some(InstantCommand::SwitchMode { mode: InstantMode::Games })
        );
        assert_eq!(parse_instant_command("work mode"), Some(InstantCommand::SwitchMode { mode: InstantMode::Work }));
        assert_eq!(parse_instant_command("Play Mode."), Some(InstantCommand::SwitchMode { mode: InstantMode::Play }));
        assert_eq!(parse_instant_command("games mode"), Some(InstantCommand::SwitchMode { mode: InstantMode::Games }));
        assert_eq!(
            parse_instant_command("switch workspace Design"),
            Some(InstantCommand::SwitchWorkspace { name: "Design".to_owned() })
        );
        assert_eq!(
            parse_instant_command("switch to workspace Dev Ops"),
            Some(InstantCommand::SwitchWorkspace { name: "Dev Ops".to_owned() })
        );
    }

    #[test]
    fn parses_tiling_and_retile_commands() {
        assert_eq!(
            parse_instant_command("tile mosaic"),
            Some(InstantCommand::SetTilingLayout { layout: TilingLayout::Mosaic })
        );
        assert_eq!(
            parse_instant_command("TILE CODE"),
            Some(InstantCommand::SetTilingLayout { layout: TilingLayout::Code })
        );
        assert_eq!(
            parse_instant_command("tile dwindle"),
            Some(InstantCommand::SetTilingLayout { layout: TilingLayout::Dwindle })
        );
        assert_eq!(
            parse_instant_command("tile master"),
            Some(InstantCommand::SetTilingLayout { layout: TilingLayout::Master })
        );
        assert_eq!(
            parse_instant_command("tile scrolling"),
            Some(InstantCommand::SetTilingLayout { layout: TilingLayout::Scrolling })
        );
        assert_eq!(parse_instant_command("retile"), Some(InstantCommand::Retile));
        assert_eq!(parse_instant_command("retile windows"), Some(InstantCommand::Retile));
        assert_eq!(parse_instant_command("toggle tiling"), Some(InstantCommand::ToggleTiling));
    }

    #[test]
    fn parses_app_launch_and_status_doctor_commands() {
        assert_eq!(parse_instant_command("open vscode"), Some(InstantCommand::LaunchApp { app: "vscode".to_owned() }));
        assert_eq!(
            parse_instant_command("Open Terminal"),
            Some(InstantCommand::LaunchApp { app: "Terminal".to_owned() })
        );
        assert_eq!(
            parse_instant_command("launch Windows Terminal"),
            Some(InstantCommand::LaunchApp { app: "Windows Terminal".to_owned() })
        );
        assert_eq!(parse_instant_command("helios status"), Some(InstantCommand::HeliosStatus));
        assert_eq!(parse_instant_command("STATUS"), Some(InstantCommand::HeliosStatus));
        assert_eq!(parse_instant_command("helios doctor"), Some(InstantCommand::HeliosDoctor));
        assert_eq!(parse_instant_command("doctor"), Some(InstantCommand::HeliosDoctor));
    }

    #[test]
    fn non_matching_natural_language_routes_to_llm() {
        let llm_prompts = [
            "",
            "   ",
            "status?",
            "how do I switch to work mode?",
            "can you open vscode and run cargo test?",
            "open a pull request for the auth fix",
            "open the latest release notes and summarize them",
            "launch my project and check git status",
            "open notepad | calc",
            "tile something_unknown",
            "explain how Helios window tiling works",
            "open vscode\nretile",
        ];
        for prompt in llm_prompts {
            assert_eq!(parse_instant_command(prompt), None, "prompt '{prompt}' should return None to route to LLM");
        }
    }
}
