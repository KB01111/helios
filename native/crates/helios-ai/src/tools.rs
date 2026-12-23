//! Tier-1 typed native Helios tools and Tier-0 instant command execution bridge.
//!
//! All tools expose structured JSON Schema parameters, explicit [`RiskLevel`]
//! classifications, and bounded async execution. Mutating and destructive tools
//! MUST be authorized via `crate::policy` before execution in `crate::runner`.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use helios_ipc::ai::{AiToolInfo, RiskLevel, StepTier};
use helios_ipc::shell::{
    OperatorAction as Op, SHELL_PROTOCOL_VERSION, ShellMessage, ShellMode, read_shell_async, shell_pipe_name,
    write_shell_async,
};
use helios_ipc::{Call, Frame, Outcome, PROTOCOL_VERSION, Request};
use helios_theme::Theme;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::process::Command;

use crate::instant::InstantCommand;
use crate::providers::ToolSpec;

const MAX_READ_BYTES: usize = 64 * 1024;
const MAX_DIR_ENTRIES: usize = 200;
const DEFAULT_DIR_ENTRIES: usize = 100;
const MAX_CMD_OUTPUT_CHARS: usize = 32 * 1024;
const IPC_TIMEOUT: Duration = Duration::from_secs(6);
const CMD_TIMEOUT: Duration = Duration::from_secs(30);

/// Static descriptor for a Tier-1 native tool.
#[derive(Debug, Clone)]
pub struct NativeToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub risk: RiskLevel,
    pub parameters: Value,
}

impl NativeToolDef {
    pub fn to_tool_spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.to_owned(),
            description: self.description.to_owned(),
            parameters: self.parameters.clone(),
        }
    }

    pub fn to_tool_info(&self) -> AiToolInfo {
        AiToolInfo {
            name: self.name.to_owned(),
            tier: StepTier::Native,
            risk: self.risk,
            description: self.description.to_owned(),
        }
    }
}

/// Registry of all Tier-1 native Helios tools.
pub struct NativeToolRegistry {
    tools: Vec<NativeToolDef>,
}

impl Default for NativeToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeToolRegistry {
    pub fn new() -> Self {
        let tools = vec![
            NativeToolDef {
                name: "helios_status",
                description: "Get live status of Helios Core and Helios Desktop Shell.",
                risk: RiskLevel::ReadOnly,
                parameters: json!({
                    "type": "object",
                    "properties": {},
                }),
            },
            NativeToolDef {
                name: "helios_list_workspaces",
                description: "List Helios workspace modes (work, play, games) and configured desktop workspaces.",
                risk: RiskLevel::ReadOnly,
                parameters: json!({
                    "type": "object",
                    "properties": {},
                }),
            },
            NativeToolDef {
                name: "helios_switch_workspace",
                description: "Switch Helios Desktop to a mode (work, play, games) or workspace id/desktop.",
                risk: RiskLevel::Mutating,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "target": {
                            "type": "string",
                            "description": "Workspace mode ('work', 'play', 'games'), 'desktop', or a workspace id."
                        }
                    },
                    "required": ["target"]
                }),
            },
            NativeToolDef {
                name: "helios_set_tiling_layout",
                description: "Set the Helios Desktop window tiling layout.",
                risk: RiskLevel::Mutating,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "layout": {
                            "type": "string",
                            "enum": ["mosaic", "code", "dwindle", "master", "scrolling"],
                            "description": "Target tiling layout name."
                        }
                    },
                    "required": ["layout"]
                }),
            },
            NativeToolDef {
                name: "helios_retile",
                description: "Retile open windows in Helios Desktop (or optionally toggle tiling on/off).",
                risk: RiskLevel::Mutating,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "toggle": {
                            "type": "boolean",
                            "description": "If true, toggle tiling on/off instead of retiling."
                        }
                    }
                }),
            },
            NativeToolDef {
                name: "helios_list_apps",
                description: "List installed Start Menu applications safely (optional substring filter).",
                risk: RiskLevel::ReadOnly,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Optional case-insensitive filter."
                        },
                        "limit": {
                            "type": "integer",
                            "description": "Maximum number of apps to return (default 50, max 100)."
                        }
                    }
                }),
            },
            NativeToolDef {
                name: "helios_launch_app",
                description: "Launch an installed Windows application by name, Start Menu shortcut, or shell:AppsFolder target.",
                risk: RiskLevel::Mutating,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "app": {
                            "type": "string",
                            "description": "Application name (e.g. 'vscode', 'terminal', 'notepad') or shortcut target."
                        }
                    },
                    "required": ["app"]
                }),
            },
            NativeToolDef {
                name: "helios_list_projects",
                description: "List pinned project folders configured in Helios Desktop (read-only).",
                risk: RiskLevel::ReadOnly,
                parameters: json!({
                    "type": "object",
                    "properties": {}
                }),
            },
            NativeToolDef {
                name: "helios_launch_coding_cli",
                description: "Launch a detected coding CLI (claude, codex, gemini, or terminal) rooted in a pinned project folder.",
                risk: RiskLevel::Mutating,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "project": {
                            "type": "string",
                            "description": "Pinned project name or local folder path."
                        },
                        "cli": {
                            "type": "string",
                            "enum": ["claude", "codex", "gemini", "terminal"],
                            "description": "Coding CLI to launch (defaults to first installed among claude, codex, gemini, or terminal)."
                        }
                    },
                    "required": ["project"]
                }),
            },
            NativeToolDef {
                name: "helios_list_themes",
                description: "List available Helios theme presets and the currently active theme.",
                risk: RiskLevel::ReadOnly,
                parameters: json!({
                    "type": "object",
                    "properties": {}
                }),
            },
            NativeToolDef {
                name: "helios_set_theme",
                description: "Switch Helios Desktop to one of the built-in theme presets (PixelPerch, Ink, Blue Space).",
                risk: RiskLevel::Mutating,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "name": {
                            "type": "string",
                            "enum": ["PixelPerch", "Ink", "Blue Space"],
                            "description": "Preset name."
                        }
                    },
                    "required": ["name"]
                }),
            },
            NativeToolDef {
                name: "fs_list_dir",
                description: "List files and subdirectories in a validated local Windows directory (bounded).",
                risk: RiskLevel::ReadOnly,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Absolute local directory path (e.g. C:\\src\\project)."
                        },
                        "limit": {
                            "type": "integer",
                            "description": "Maximum entries to return (default 100, max 200)."
                        }
                    },
                    "required": ["path"]
                }),
            },
            NativeToolDef {
                name: "fs_read_text_file",
                description: "Read a UTF-8 local text file (capped at 64 KB). Rejects credential, secret, and SSH key paths.",
                risk: RiskLevel::ReadOnly,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Absolute local file path."
                        },
                        "max_bytes": {
                            "type": "integer",
                            "description": "Optional byte cap (max 65536)."
                        }
                    },
                    "required": ["path"]
                }),
            },
            NativeToolDef {
                name: "clipboard_get",
                description: "Read plain text currently stored on the Windows clipboard.",
                risk: RiskLevel::ReadOnly,
                parameters: json!({
                    "type": "object",
                    "properties": {}
                }),
            },
            NativeToolDef {
                name: "clipboard_set",
                description: "Write plain text to the Windows clipboard.",
                risk: RiskLevel::Mutating,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "text": {
                            "type": "string",
                            "description": "UTF-8 text to place on the clipboard."
                        }
                    },
                    "required": ["text"]
                }),
            },
            NativeToolDef {
                name: "shell_run_readonly",
                description: "Run a strictly allowlisted read-only inspection command (git status, git diff --stat, git log -n N, dir/ls, where <cmd>, helios doctor --json).",
                risk: RiskLevel::ReadOnly,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string",
                            "description": "Allowlisted read-only command without pipes, chaining, or redirection."
                        },
                        "cwd": {
                            "type": "string",
                            "description": "Optional local working directory."
                        }
                    },
                    "required": ["command"]
                }),
            },
            NativeToolDef {
                name: "shell_run",
                description: "Execute a PowerShell command on the local machine. Always requires explicit user approval and is screened against hard-denied patterns.",
                risk: RiskLevel::Destructive,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string",
                            "description": "Command to execute."
                        },
                        "cwd": {
                            "type": "string",
                            "description": "Optional local working directory."
                        }
                    },
                    "required": ["command"]
                }),
            },
        ];
        Self { tools }
    }

    pub fn get(&self, name: &str) -> Option<&NativeToolDef> {
        self.tools.iter().find(|t| t.name == name)
    }

    pub fn list_tool_infos(&self) -> Vec<AiToolInfo> {
        self.tools.iter().map(NativeToolDef::to_tool_info).collect()
    }

    pub fn list_tool_specs(&self) -> Vec<ToolSpec> {
        self.tools.iter().map(NativeToolDef::to_tool_spec).collect()
    }

    /// Executes a Tier-1 native tool. Callers MUST enforce `policy.rs` authorization
    /// before calling this method for any tool.
    pub async fn execute(&self, name: &str, args: &Value) -> Result<String> {
        match name {
            "helios_status" => tool_helios_status().await,
            "helios_list_workspaces" => tool_helios_list_workspaces().await,
            "helios_switch_workspace" => {
                let target = required_str(args, "target")?;
                tool_helios_switch_workspace(target).await
            }
            "helios_set_tiling_layout" => {
                let layout = required_str(args, "layout")?;
                tool_helios_set_tiling_layout(layout).await
            }
            "helios_retile" => {
                let toggle = args.get("toggle").and_then(Value::as_bool).unwrap_or(false);
                tool_helios_retile(toggle).await
            }
            "helios_list_apps" => {
                let query = args.get("query").and_then(Value::as_str);
                let limit = args.get("limit").and_then(Value::as_u64).map(|n| (n as usize).clamp(1, 100)).unwrap_or(50);
                tool_helios_list_apps(query, limit)
            }
            "helios_launch_app" => {
                let app = required_str(args, "app")?;
                tool_helios_launch_app(app).await
            }
            "helios_list_projects" => tool_helios_list_projects(),
            "helios_launch_coding_cli" => {
                let project = required_str(args, "project")?;
                let cli = args.get("cli").and_then(Value::as_str);
                tool_helios_launch_coding_cli(project, cli).await
            }
            "helios_list_themes" => tool_helios_list_themes(),
            "helios_set_theme" => {
                let theme_name = required_str(args, "name")?;
                tool_helios_set_theme(theme_name).await
            }
            "fs_list_dir" => {
                let path = required_str(args, "path")?;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|n| (n as usize).clamp(1, MAX_DIR_ENTRIES))
                    .unwrap_or(DEFAULT_DIR_ENTRIES);
                tool_fs_list_dir(path, limit)
            }
            "fs_read_text_file" => {
                let path = required_str(args, "path")?;
                let max_bytes = args
                    .get("max_bytes")
                    .and_then(Value::as_u64)
                    .map(|n| (n as usize).clamp(1, MAX_READ_BYTES))
                    .unwrap_or(MAX_READ_BYTES);
                tool_fs_read_text_file(path, max_bytes)
            }
            "clipboard_get" => {
                tokio::task::spawn_blocking(win32_clipboard_get).await.context("clipboard task panicked")?
            }
            "clipboard_set" => {
                let text = required_str(args, "text")?.to_owned();
                tokio::task::spawn_blocking(move || win32_clipboard_set(&text))
                    .await
                    .context("clipboard task panicked")??;
                Ok("Clipboard updated.".into())
            }
            "shell_run_readonly" => {
                let command = required_str(args, "command")?;
                let cwd = args.get("cwd").and_then(Value::as_str);
                tool_shell_run_readonly(command, cwd).await
            }
            "shell_run" => {
                let command = required_str(args, "command")?;
                let cwd = args.get("cwd").and_then(Value::as_str);
                tool_shell_run(command, cwd).await
            }
            other => bail!("unknown native tool: {other}"),
        }
    }
}

fn required_str<'a>(args: &'a Value, field: &str) -> Result<&'a str> {
    args.get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing required string parameter '{field}'"))
}

// ---- Helios IPC & Data Dir Helpers ----

/// Resolves Helios Desktop's shared data folder (same lookup order as `helios-cli` and `helios-gpui-shell`).
pub fn helios_data_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("HELIOS_DATA_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or_else(|| anyhow!("LOCALAPPDATA is not set"))?);
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(local.join("Packages"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("KB01111.HeliosLauncher_"))
        .map(|e| e.path().join("LocalState"))
        .filter(|dir| dir.is_dir())
        .collect();
    candidates.sort();
    Ok(candidates.into_iter().next().unwrap_or_else(|| local.join("HeliosLauncher")))
}

fn sibling_binary(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let direct = exe.with_file_name(name);
    if direct.is_file() {
        return Some(direct);
    }
    let desktop = exe.with_file_name("HeliosDesktop").join(name);
    if desktop.is_file() {
        return Some(desktop);
    }
    None
}

async fn core_call(call: Call) -> Result<Value> {
    let sid = current_user_sid()?;
    let pipe_name = format!(r"\\.\pipe\helios-core-{sid}");
    tokio::time::timeout(IPC_TIMEOUT, async {
        let mut client = ClientOptions::new()
            .open(&pipe_name)
            .with_context(|| format!("Helios Core is not running at {pipe_name}"))?;
        let mut roundtrip = async |id: u64, call: Call| -> Result<Value> {
            helios_ipc::write_frame(&mut client, &Frame::Request(Request { id, timeout_ms: Some(5_000), call }))
                .await?;
            loop {
                let frame = helios_ipc::read_frame(&mut client)
                    .await?
                    .ok_or_else(|| anyhow!("Helios Core closed the connection"))??;
                if let Frame::Response(resp) = frame
                    && resp.id == id
                {
                    return match resp.outcome {
                        Outcome::Ok(val) => Ok(val),
                        Outcome::Error(err) => bail!("{:?}: {}", err.code, err.message),
                    };
                }
            }
        };
        roundtrip(1, Call::Hello { protocol: PROTOCOL_VERSION, client: "helios-ai".into() }).await?;
        roundtrip(2, call).await
    })
    .await
    .context("Helios Core request timed out")?
}

async fn shell_operator(action: Op) -> Result<Value> {
    let sid = current_user_sid()?;
    let pipe_name = shell_pipe_name(&sid);
    tokio::time::timeout(IPC_TIMEOUT, async {
        let mut client = open_named_pipe(&pipe_name).await.context("Helios Desktop is not running")?;
        // Helios Desktop grants one-shot Operator frames to client == "helios-cli".
        write_shell_async(
            &mut client,
            &ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, client: "helios-cli".into() },
        )
        .await?;
        if !matches!(
            read_shell_async(&mut client).await?,
            Some(ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, .. })
        ) {
            bail!("Incompatible Helios Desktop protocol version");
        }
        write_shell_async(&mut client, &ShellMessage::Operator { action }).await?;
        loop {
            match read_shell_async(&mut client).await? {
                Some(ShellMessage::OperatorResult { result, error: None }) => return Ok(result),
                Some(ShellMessage::OperatorResult { error: Some(reason), .. }) => bail!("{reason}"),
                Some(_) => continue,
                None => bail!("Helios Desktop disconnected before confirming the command"),
            }
        }
    })
    .await
    .context("Helios Desktop did not confirm the command")?
}

async fn shell_send_message(message: ShellMessage) -> Result<()> {
    let sid = current_user_sid()?;
    let pipe_name = shell_pipe_name(&sid);
    tokio::time::timeout(IPC_TIMEOUT, async {
        let mut client = open_named_pipe(&pipe_name).await.context("Helios Desktop is not running")?;
        write_shell_async(
            &mut client,
            &ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, client: "helios-ai".into() },
        )
        .await?;
        if !matches!(
            read_shell_async(&mut client).await?,
            Some(ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, .. })
        ) {
            bail!("Incompatible Helios Desktop protocol version");
        }
        write_shell_async(&mut client, &message).await?;
        Ok(())
    })
    .await
    .context("Helios Desktop pipe send timed out")?
}

async fn open_named_pipe(name: &str) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    const ERROR_PIPE_BUSY: i32 = 231;
    for _ in 0..40 {
        match ClientOptions::new().open(name) {
            Ok(client) => return Ok(client),
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(err) => return Err(err),
        }
    }
    ClientOptions::new().open(name)
}

/// Executes a Tier-0 local [`InstantCommand`] directly through the Helios bridge
/// with zero LLM API calls.
pub async fn execute_instant(command: &InstantCommand) -> Result<String> {
    match command {
        InstantCommand::SwitchMode { mode } => tool_helios_switch_workspace(mode.as_str()).await,
        InstantCommand::SwitchWorkspace { name } => tool_helios_switch_workspace(name).await,
        InstantCommand::SetTilingLayout { layout } => tool_helios_set_tiling_layout(layout.as_str()).await,
        InstantCommand::Retile => tool_helios_retile(false).await,
        InstantCommand::ToggleTiling => tool_helios_retile(true).await,
        InstantCommand::LaunchApp { app } => tool_helios_launch_app(app).await,
        InstantCommand::HeliosStatus => tool_helios_status().await,
        InstantCommand::HeliosDoctor => tool_helios_doctor().await,
    }
}

// ---- Tool Implementations ----

pub async fn tool_helios_status() -> Result<String> {
    let core = core_call(Call::Health).await.ok();
    let shell = shell_operator(Op::Status).await.ok();
    let payload = json!({
        "core": core,
        "shell": shell,
    });
    Ok(serde_json::to_string_pretty(&payload)?)
}

pub async fn tool_helios_doctor() -> Result<String> {
    tool_shell_run_readonly("helios doctor --json", None).await
}

pub async fn tool_helios_list_workspaces() -> Result<String> {
    let shell_workspaces = shell_operator(Op::Workspaces).await.ok();
    let payload = json!({
        "modes": ["work", "play", "games"],
        "workspaces": shell_workspaces,
    });
    Ok(serde_json::to_string_pretty(&payload)?)
}

pub async fn tool_helios_switch_workspace(target: &str) -> Result<String> {
    let normalized = target.trim().to_ascii_lowercase();
    let mode = match normalized.as_str() {
        "work" => Some(ShellMode::Work),
        "play" => Some(ShellMode::Play),
        "games" | "game" => Some(ShellMode::Games),
        _ => None,
    };
    if let Some(shell_mode) = mode {
        shell_send_message(ShellMessage::Mode { mode: shell_mode }).await?;
        return Ok(format!("Switched Helios Desktop to {normalized} mode."));
    }
    let id = if normalized == "desktop" {
        None
    } else {
        let listing = shell_operator(Op::Workspaces).await?;
        let workspaces = listing["workspaces"].as_array().context("invalid workspace listing")?;
        let target = target.trim();
        let selected = workspaces
            .iter()
            .find(|w| w["id"] == target)
            .or_else(|| workspaces.iter().find(|w| w["name"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(target))));
        Some(selected.and_then(|w| w["id"].as_str()).unwrap_or(target).to_owned())
    };
    let result = shell_operator(Op::Switch { id }).await?;
    Ok(format!("Switched workspace: {result}"))
}

pub async fn tool_helios_set_tiling_layout(layout: &str) -> Result<String> {
    let normalized = layout.trim().to_ascii_lowercase();
    if !matches!(normalized.as_str(), "mosaic" | "code" | "dwindle" | "master" | "scrolling") {
        bail!("unsupported tiling layout '{layout}'; expected mosaic, code, dwindle, master, or scrolling");
    }
    let result = shell_operator(Op::Layout { name: normalized.clone() }).await?;
    Ok(format!("Set tiling layout to '{normalized}': {result}"))
}

pub async fn tool_helios_retile(toggle: bool) -> Result<String> {
    let action = if toggle { Op::Toggle } else { Op::Retile };
    let result = shell_operator(action).await?;
    if toggle { Ok(format!("Toggled tiling: {result}")) } else { Ok(format!("Retiled windows: {result}")) }
}

#[derive(Debug, Clone, Serialize)]
struct DiscoveredApp {
    name: String,
    target: String,
}

fn scan_start_menu_apps() -> Vec<DiscoveredApp> {
    let mut roots = Vec::new();
    if let Some(pd) = std::env::var_os("ProgramData") {
        roots.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(ad) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
    }

    let mut found: BTreeMap<String, DiscoveredApp> = BTreeMap::new();
    let mut stack: Vec<(PathBuf, usize)> = roots.into_iter().map(|p| (p, 0)).collect();
    let mut visited = 0usize;

    while let Some((dir, depth)) = stack.pop() {
        if depth > 4 || visited > 2000 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > 2000 {
                break;
            }
            let path = entry.path();
            if path.is_dir() {
                stack.push((path, depth + 1));
                continue;
            }
            let is_shortcut = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("url"));
            if !is_shortcut {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = stem.to_ascii_lowercase();
            if lower.contains("uninstall") || lower.contains("readme") || lower.contains("help") {
                continue;
            }
            found.entry(lower).or_insert_with(|| DiscoveredApp {
                name: stem.to_owned(),
                target: path.to_string_lossy().into_owned(),
            });
        }
    }

    found.into_values().collect()
}

pub fn tool_helios_list_apps(query: Option<&str>, limit: usize) -> Result<String> {
    let q = query.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    let apps: Vec<DiscoveredApp> = scan_start_menu_apps()
        .into_iter()
        .filter(|app| match &q {
            Some(needle) => app.name.to_ascii_lowercase().contains(needle),
            None => true,
        })
        .take(limit)
        .collect();
    Ok(serde_json::to_string_pretty(&json!({ "apps": apps }))?)
}

pub async fn tool_helios_launch_app(app: &str) -> Result<String> {
    let trimmed = app.trim();
    if trimmed.is_empty() {
        bail!("app name is empty");
    }
    if contains_shell_metachars(trimmed) {
        bail!("app target contains disallowed characters");
    }

    // 1. Direct shell:AppsFolder target.
    if trimmed.to_ascii_lowercase().starts_with("shell:appsfolder\\") {
        if shell_send_message(ShellMessage::Launch { target: trimmed.to_owned() }).await.is_ok() {
            return Ok(format!("Launched {trimmed} via Helios Desktop."));
        }
        Command::new("explorer.exe")
            .arg(trimmed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to launch '{trimmed}'"))?;
        return Ok(format!("Launched {trimmed}."));
    }

    // 2. Friendly aliases for common developer/desktop apps.
    let lower = trimmed.to_ascii_lowercase();
    let alias_exec: Option<(&str, &str)> = match lower.as_str() {
        "vscode" | "vs code" | "code" | "visual studio code" => Some(("VS Code", "code.cmd")),
        "terminal" | "wt" | "windows terminal" => Some(("Windows Terminal", "wt.exe")),
        "notepad" => Some(("Notepad", "notepad.exe")),
        "calc" | "calculator" => Some(("Calculator", "calc.exe")),
        "explorer" | "files" | "file explorer" => Some(("File Explorer", "explorer.exe")),
        "edge" | "browser" => Some(("Microsoft Edge", "msedge.exe")),
        "powershell" | "pwsh" => Some(("PowerShell", "powershell.exe")),
        _ => None,
    };

    if let Some((display_name, bin)) = alias_exec
        && let Some(resolved) = find_on_path(bin)
    {
        spawn_detached_gui(&resolved, &[])?;
        return Ok(format!("Launched {display_name}."));
    }
    // Fallback to Start Menu lookup if alias binary wasn't on PATH.

    // 3. Existing local path (.exe or .lnk).
    let candidate_path = Path::new(trimmed);
    if candidate_path.is_absolute() && candidate_path.exists() {
        validate_local_path(candidate_path)?;
        let ext = candidate_path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext == "lnk" {
            if shell_send_message(ShellMessage::Launch { target: trimmed.to_owned() }).await.is_ok() {
                return Ok(format!("Launched {trimmed}."));
            }
            Command::new("explorer.exe")
                .arg(trimmed)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            return Ok(format!("Launched {trimmed}."));
        } else if ext == "exe" {
            spawn_detached_gui(candidate_path, &[])?;
            return Ok(format!("Launched {trimmed}."));
        }
        bail!("refusing to launch non-application file '{trimmed}'");
    }

    // 4. Match Start Menu shortcuts (exact first, then prefix, then substring).
    let apps = scan_start_menu_apps();
    let matched = apps
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(trimmed))
        .or_else(|| apps.iter().find(|a| a.name.to_ascii_lowercase().starts_with(&lower)))
        .or_else(|| apps.iter().find(|a| a.name.to_ascii_lowercase().contains(&lower)));

    if let Some(found) = matched {
        if shell_send_message(ShellMessage::Launch { target: found.target.clone() }).await.is_ok() {
            return Ok(format!("Launched {} via Helios Desktop.", found.name));
        }
        Command::new("explorer.exe")
            .arg(&found.target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to launch '{}'", found.name))?;
        return Ok(format!("Launched {}.", found.name));
    }

    bail!("could not find application matching '{trimmed}'")
}

#[derive(Debug, Clone, Serialize)]
pub struct PinnedProject {
    pub name: String,
    pub path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShellStateSubset {
    #[serde(default)]
    pinned_folders: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SharedProjectsSubset {
    #[serde(default)]
    projects: Vec<SharedProjectItem>,
}

#[derive(Deserialize)]
struct SharedProjectItem {
    path: String,
    name: String,
}

/// Reads Helios Desktop's `shell-state.json` and `shell-projects.json` strictly READ-ONLY.
pub fn read_pinned_projects_from_dir(data_dir: &Path) -> Vec<PinnedProject> {
    let mut by_lower_path: BTreeMap<String, PinnedProject> = BTreeMap::new();

    let projects_path = data_dir.join("shell-projects.json");
    if let Ok(raw) = std::fs::read_to_string(&projects_path)
        && let Ok(parsed) = serde_json::from_str::<SharedProjectsSubset>(raw.strip_prefix('\u{feff}').unwrap_or(&raw))
    {
        for p in parsed.projects {
            if !p.path.trim().is_empty() {
                let key = p.path.to_ascii_lowercase();
                by_lower_path.entry(key).or_insert(PinnedProject {
                    name: if p.name.trim().is_empty() { folder_display_name(&p.path) } else { p.name },
                    path: p.path,
                });
            }
        }
    }

    let state_path = data_dir.join("shell-state.json");
    if let Ok(raw) = std::fs::read_to_string(&state_path)
        && let Ok(parsed) = serde_json::from_str::<ShellStateSubset>(raw.strip_prefix('\u{feff}').unwrap_or(&raw))
    {
        for folder in parsed.pinned_folders {
            if !folder.trim().is_empty() {
                let key = folder.to_ascii_lowercase();
                by_lower_path
                    .entry(key)
                    .or_insert_with(|| PinnedProject { name: folder_display_name(&folder), path: folder });
            }
        }
    }

    by_lower_path.into_values().collect()
}

fn folder_display_name(path: &str) -> String {
    Path::new(path).file_name().and_then(|n| n.to_str()).filter(|s| !s.is_empty()).unwrap_or(path).to_owned()
}

pub fn tool_helios_list_projects() -> Result<String> {
    let dir = helios_data_dir()?;
    let projects = read_pinned_projects_from_dir(&dir);
    Ok(serde_json::to_string_pretty(&json!({ "projects": projects }))?)
}

pub async fn tool_helios_launch_coding_cli(project: &str, cli: Option<&str>) -> Result<String> {
    let dir = helios_data_dir()?;
    let pinned = read_pinned_projects_from_dir(&dir);
    let needle = project.trim();

    let project_path = pinned
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(needle) || p.path.eq_ignore_ascii_case(needle))
        .or_else(|| {
            let lower = needle.to_ascii_lowercase();
            pinned.iter().find(|p| p.name.to_ascii_lowercase().contains(&lower))
        })
        .map(|p| PathBuf::from(&p.path))
        .ok_or_else(|| {
            let available: Vec<&str> = pinned.iter().map(|p| p.name.as_str()).collect();
            anyhow!("project '{}' is not in Helios pinned projects (available: {:?})", needle, available)
        })?;

    validate_local_path(&project_path)?;
    if !project_path.is_dir() {
        bail!("project folder does not exist: {}", project_path.display());
    }

    let requested = cli.map(|c| c.trim().to_ascii_lowercase());
    let chosen: &str = match requested.as_deref() {
        Some("claude") => "claude",
        Some("codex") => "codex",
        Some("gemini") => "gemini",
        Some("terminal") | Some("wt") => "terminal",
        Some(other) => bail!("unsupported coding CLI '{other}'; expected claude, codex, gemini, or terminal"),
        None => {
            if find_on_path("claude.cmd").is_some() || find_on_path("claude.exe").is_some() {
                "claude"
            } else if find_on_path("codex.cmd").is_some() || find_on_path("codex.exe").is_some() {
                "codex"
            } else if find_on_path("gemini.cmd").is_some() || find_on_path("gemini.exe").is_some() {
                "gemini"
            } else {
                "terminal"
            }
        }
    };

    let wt = find_on_path("wt.exe");
    let project_str = project_path.to_string_lossy().into_owned();

    if chosen == "terminal" {
        if let Some(wt_bin) = wt {
            spawn_detached_gui(&wt_bin, &["-d", &project_str])?;
            return Ok(format!("Opened Windows Terminal in {project_str}."));
        }
        Command::new("powershell.exe").args(["-NoExit"]).current_dir(&project_path).spawn()?;
        return Ok(format!("Opened PowerShell in {project_str}."));
    }

    // Verify requested CLI binary is actually installed.
    let cli_bin = find_on_path(&format!("{chosen}.exe"))
        .or_else(|| find_on_path(&format!("{chosen}.cmd")))
        .ok_or_else(|| anyhow!("coding CLI '{chosen}' was not found on PATH"))?;
    let cli_bin_str = cli_bin.to_string_lossy().into_owned();

    if let Some(wt_bin) = wt {
        spawn_detached_gui(&wt_bin, &["-d", &project_str, &cli_bin_str])?;
        Ok(format!("Launched {chosen} in Windows Terminal at {project_str}."))
    } else {
        Command::new("cmd.exe").args(["/K", &cli_bin_str]).current_dir(&project_path).spawn()?;
        Ok(format!("Launched {chosen} at {project_str}."))
    }
}

pub fn tool_helios_list_themes() -> Result<String> {
    let dir = helios_data_dir()?;
    let active = Theme::load(&dir.join(helios_theme::FILE_NAME)).ok().map(|t| t.name);
    Ok(serde_json::to_string_pretty(&json!({
        "presets": helios_theme::PRESETS,
        "active": active,
    }))?)
}

pub async fn tool_helios_set_theme(name: &str) -> Result<String> {
    let dir = helios_data_dir()?;
    let file = dir.join(helios_theme::FILE_NAME);
    let theme = Theme::write_preset(&file, name)?;
    // Best-effort live notification to Helios Desktop.
    let _ = shell_send_message(ShellMessage::ThemeChanged).await;
    Ok(format!("Switched Helios theme to '{}'.", theme.name))
}

// ---- Filesystem Read-Only Tools ----

pub fn validate_local_path(path: &Path) -> Result<()> {
    let raw = path.to_string_lossy();
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        bail!("UNC and device paths are not permitted");
    }
    if !path.is_absolute() {
        bail!("path must be an absolute local drive path");
    }
    let has_drive = matches!(path.components().next(), Some(Component::Prefix(_)));
    if !has_drive {
        bail!("path must specify a local Windows drive prefix");
    }
    Ok(())
}

/// Rejects files that commonly contain credentials, private keys, browser tokens, or system hives.
pub fn is_sensitive_path(path: &Path) -> bool {
    let normalized = path.to_string_lossy().replace('/', "\\").to_ascii_lowercase();

    const BLOCKED_SEGMENTS: &[&str] = &[
        "\\.ssh\\",
        "\\.aws\\",
        "\\.gnupg\\",
        "\\.kube\\",
        "\\.azure\\",
        "\\appdata\\local\\microsoft\\credentials\\",
        "\\appdata\\roaming\\microsoft\\credentials\\",
        "\\appdata\\local\\microsoft\\vault\\",
        "\\appdata\\roaming\\microsoft\\protect\\",
        "\\windows\\system32\\config\\",
    ];
    if BLOCKED_SEGMENTS.iter().any(|seg| normalized.contains(seg)) {
        return true;
    }

    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();

    file_name == ".env"
        || file_name.starts_with(".env.")
        || file_name.starts_with("id_rsa")
        || file_name.starts_with("id_ed25519")
        || file_name.starts_with("id_ecdsa")
        || file_name.starts_with("id_dsa")
        || file_name.ends_with(".pem")
        || file_name.ends_with(".pfx")
        || file_name.ends_with(".p12")
        || file_name.ends_with(".key")
        || matches!(
            file_name.as_str(),
            "credentials"
                | "credentials.json"
                | ".netrc"
                | "_netrc"
                | ".npmrc"
                | ".pypirc"
                | "ntuser.dat"
                | "sam"
                | "security"
                | "login data"
                | "cookies"
                | "local state"
                | "secrets.json"
        )
}

pub fn tool_fs_list_dir(path_str: &str, limit: usize) -> Result<String> {
    let path = Path::new(path_str);
    validate_local_path(path)?;
    if !path.is_dir() {
        bail!("not a directory: {path_str}");
    }
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in std::fs::read_dir(path).with_context(|| format!("cannot read directory {path_str}"))? {
        let Ok(entry) = entry else { continue };
        if entries.len() >= limit {
            truncated = true;
            break;
        }
        let meta = entry.metadata().ok();
        let kind = match &meta {
            Some(m) if m.is_dir() => "dir",
            Some(m) if m.is_file() => "file",
            _ => "other",
        };
        let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        entries.push(json!({
            "name": entry.file_name().to_string_lossy(),
            "kind": kind,
            "size_bytes": size_bytes,
        }));
    }
    Ok(serde_json::to_string_pretty(&json!({
        "path": path_str,
        "count": entries.len(),
        "truncated": truncated,
        "entries": entries,
    }))?)
}

pub fn tool_fs_read_text_file(path_str: &str, max_bytes: usize) -> Result<String> {
    let path = Path::new(path_str);
    validate_local_path(path)?;
    let canonical = std::fs::canonicalize(path)?;
    let config = crate::config::mcp_config_path()?;
    let resolved_config = match std::fs::canonicalize(&config) {
        Ok(resolved) => resolved,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => config.clone(),
        Err(e) => return Err(e.into()),
    };
    if is_sensitive_path(path)
        || is_sensitive_path(&canonical)
        || path.as_os_str().eq_ignore_ascii_case(config.as_os_str())
        || canonical.as_os_str().eq_ignore_ascii_case(resolved_config.as_os_str())
    {
        bail!("access denied: reading credential, SSH key, or secret files is blocked");
    }
    if !path.is_file() {
        bail!("not a regular file: {path_str}");
    }
    let cap = max_bytes.min(MAX_READ_BYTES);
    let file = std::fs::File::open(path).with_context(|| format!("cannot open {path_str}"))?;
    let mut buf = Vec::with_capacity(cap.min(8192));
    file.take((cap + 1) as u64).read_to_end(&mut buf)?;
    let truncated = buf.len() > cap;
    if truncated {
        buf.truncate(cap);
        if let Err(err) = std::str::from_utf8(&buf)
            && err.error_len().is_none()
        {
            buf.truncate(err.valid_up_to());
        }
    }
    let text =
        String::from_utf8(buf).map_err(|_| anyhow!("file is not valid UTF-8 text (binary files cannot be read)"))?;
    if truncated { Ok(format!("{text}\n...[truncated at {cap} bytes]")) } else { Ok(text) }
}

// ---- Shell Execution Tools ----

fn contains_shell_metachars(input: &str) -> bool {
    input.chars().any(|c| matches!(c, ';' | '&' | '|' | '`' | '>' | '<' | '\n' | '\r' | '\0'))
        || input.contains("$(")
        || input.contains("${")
}

/// Validates and parses a strictly allowlisted read-only shell command into `(program, args)`.
pub fn parse_readonly_command(command: &str) -> Result<(String, Vec<String>)> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        bail!("command is empty");
    }
    if contains_shell_metachars(trimmed) {
        bail!("shell_run_readonly rejects pipes, redirection, chaining, and subshells");
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.is_empty() {
        bail!("command is empty");
    }

    let head = parts[0].to_ascii_lowercase();
    match head.as_str() {
        "git" => {
            if parts.len() < 2 {
                bail!("git subcommand required");
            }
            match parts[1] {
                "status" => {
                    for arg in &parts[2..] {
                        if !matches!(*arg, "--short" | "-s" | "--branch" | "-b" | "--porcelain") {
                            bail!("disallowed flag '{arg}' for git status");
                        }
                    }
                    Ok(("git".into(), parts[1..].iter().map(|s| (*s).to_owned()).collect()))
                }
                "diff" => {
                    if !parts[2..].contains(&"--stat") {
                        bail!("only 'git diff --stat' is allowlisted in shell_run_readonly");
                    }
                    for arg in &parts[2..] {
                        if !matches!(*arg, "--stat" | "--cached" | "--staged") && !is_safe_git_ref(arg) {
                            bail!("disallowed argument '{arg}' for git diff --stat");
                        }
                    }
                    Ok(("git".into(), parts[1..].iter().map(|s| (*s).to_owned()).collect()))
                }
                "log" => {
                    // Must contain -n <N> with 1 <= N <= 50.
                    let mut saw_limit = false;
                    let mut i = 2;
                    while i < parts.len() {
                        match parts[i] {
                            "-n" => {
                                let Some(num) = parts.get(i + 1).and_then(|s| s.parse::<u32>().ok()) else {
                                    bail!("git log -n requires a numeric count (1..=50)");
                                };
                                if num == 0 || num > 50 {
                                    bail!("git log -n count must be between 1 and 50");
                                }
                                saw_limit = true;
                                i += 2;
                            }
                            "--oneline" | "--stat" | "--decorate" => {
                                i += 1;
                            }
                            other => bail!("disallowed argument '{other}' for git log"),
                        }
                    }
                    if !saw_limit {
                        bail!("git log in shell_run_readonly requires '-n <N>'");
                    }
                    Ok(("git".into(), parts[1..].iter().map(|s| (*s).to_owned()).collect()))
                }
                other => bail!("git subcommand '{other}' is not allowlisted in shell_run_readonly"),
            }
        }
        "dir" | "ls" => {
            if parts.len() > 2 {
                bail!("dir/ls accepts at most one path argument");
            }
            let target = parts.get(1).copied().unwrap_or(".");
            Ok(("__builtin_ls__".into(), vec![target.to_owned()]))
        }
        "where" | "where.exe" => {
            if parts.len() != 2 {
                bail!("where requires exactly one command name");
            }
            let target = parts[1];
            if !target.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
                bail!("invalid command name for where");
            }
            Ok(("where.exe".into(), vec![target.to_owned()]))
        }
        "helios" => {
            if parts.len() == 3 && parts[1] == "doctor" && parts[2] == "--json" {
                let exe = sibling_binary("helios.exe")
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "helios.exe".into());
                Ok((exe, vec!["doctor".into(), "--json".into()]))
            } else {
                bail!("only 'helios doctor --json' is allowlisted in shell_run_readonly")
            }
        }
        other => bail!("command '{other}' is not allowlisted in shell_run_readonly"),
    }
}

fn is_safe_git_ref(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('-')
        && token.len() <= 128
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'-' | b'_' | b'~' | b'^'))
}

pub async fn tool_shell_run_readonly(command: &str, cwd: Option<&str>) -> Result<String> {
    let (program, args) = parse_readonly_command(command)?;
    if let Some(dir) = cwd {
        validate_local_path(Path::new(dir))?;
    }

    if program == "__builtin_ls__" {
        let arg_path = &args[0];
        let target = if arg_path == "." {
            match cwd {
                Some(dir) => PathBuf::from(dir),
                None => std::env::current_dir()?,
            }
        } else if Path::new(arg_path).is_absolute() {
            PathBuf::from(arg_path)
        } else {
            let base = match cwd {
                Some(dir) => PathBuf::from(dir),
                None => std::env::current_dir()?,
            };
            base.join(arg_path)
        };
        return tool_fs_list_dir(&target.to_string_lossy(), DEFAULT_DIR_ENTRIES);
    }

    let mut cmd = Command::new(&program);
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }

    run_bounded_command(cmd).await
}

pub async fn tool_shell_run(command: &str, cwd: Option<&str>) -> Result<String> {
    if command.trim().is_empty() {
        bail!("command is empty");
    }
    if let Some(dir) = cwd {
        validate_local_path(Path::new(dir))?;
    }
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", command])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    run_bounded_command(cmd).await
}

async fn drain_output(mut pipe: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            return Ok(bytes);
        }
        let remaining = 4 * MAX_CMD_OUTPUT_CHARS - bytes.len();
        bytes.extend_from_slice(&chunk[..n.min(remaining)]);
    }
}

async fn run_bounded_command(mut cmd: Command) -> Result<String> {
    let mut child = cmd.kill_on_drop(true).spawn().context("failed to execute command")?;
    let stdout = child.stdout.take().context("missing stdout")?;
    let stderr = child.stderr.take().context("missing stderr")?;
    let (status, stdout, stderr) = tokio::time::timeout(CMD_TIMEOUT, async {
        tokio::try_join!(child.wait(), drain_output(stdout), drain_output(stderr))
    })
    .await
    .context("command timed out")??;
    let stdout = String::from_utf8_lossy(&stdout);
    let stderr = String::from_utf8_lossy(&stderr);
    let code = status.code().unwrap_or(-1);

    let mut combined = String::new();
    if !stdout.trim().is_empty() {
        combined.push_str(stdout.trim_end());
    }
    if !stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push_str("\n[stderr]\n");
        }
        combined.push_str(stderr.trim_end());
    }
    if combined.is_empty() {
        combined = format!("(no output; exit code {code})");
    } else if !status.success() {
        combined.push_str(&format!("\n[exit code: {code}]"));
    }

    Ok(truncate_chars(&combined, MAX_CMD_OUTPUT_CHARS))
}

fn find_on_path(binary_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn spawn_detached_gui(exe: &Path, args: &[&str]) -> Result<()> {
    Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to launch {}", exe.display()))?;
    Ok(())
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n...[truncated]");
    out
}

// ---- Win32 Clipboard & SID Helpers ----

const CF_UNICODETEXT: u32 = 13;

fn win32_clipboard_get() -> Result<String> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    // SAFETY: Standard Win32 clipboard sequence; clipboard is always closed and locked memory unlocked.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            bail!("unable to open Windows clipboard");
        }
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                // SAFETY: clipboard was opened above.
                unsafe {
                    CloseClipboard();
                }
            }
        }
        let _guard = Guard;

        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
            return Ok(String::new());
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            return Ok(String::new());
        }
        let ptr = GlobalLock(handle) as *const u16;
        if ptr.is_null() {
            return Ok(String::new());
        }
        let max_u16 = GlobalSize(handle).min(MAX_READ_BYTES) / size_of::<u16>();
        let mut len = 0usize;
        while len < max_u16 && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        GlobalUnlock(handle);
        Ok(text)
    }
}

fn win32_clipboard_set(text: &str) -> Result<()> {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

    if text.len() > MAX_READ_BYTES {
        bail!("clipboard text exceeds {MAX_READ_BYTES} bytes");
    }
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    // SAFETY: Standard Win32 clipboard allocation and transfer. On failure we free `hmem`; on success Windows owns it.
    unsafe {
        use std::ptr::null_mut;
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};
        struct Owner(windows_sys::Win32::Foundation::HWND);
        impl Drop for Owner {
            fn drop(&mut self) {
                // SAFETY: This thread owns the message-only window.
                unsafe {
                    DestroyWindow(self.0);
                }
            }
        }
        let hwnd = CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            null_mut(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if hwnd.is_null() {
            bail!("unable to create clipboard owner");
        }
        let _owner = Owner(hwnd);
        if OpenClipboard(hwnd) == 0 {
            bail!("unable to open Windows clipboard");
        }
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                // SAFETY: clipboard was opened above.
                unsafe {
                    CloseClipboard();
                }
            }
        }
        let _guard = Guard;
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            bail!("GlobalAlloc failed for clipboard");
        }
        let dest = GlobalLock(hmem) as *mut u16;
        if dest.is_null() {
            GlobalFree(hmem);
            bail!("GlobalLock failed for clipboard");
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dest, wide.len());
        GlobalUnlock(hmem);

        if EmptyClipboard() == 0 {
            GlobalFree(hmem);
            bail!("unable to clear Windows clipboard");
        }
        if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
            GlobalFree(hmem);
            bail!("SetClipboardData failed");
        }
        Ok(())
    }
}

fn current_user_sid() -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: Standard process token query; every handle and OS buffer is freed before returning.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut length = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut length);
        let mut buffer = vec![0u8; length as usize];
        let ok = GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), length, &mut length);
        CloseHandle(token);
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
        let mut text: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let length = (0..).take_while(|&i| *text.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Ok(sid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_contains_expected_typed_tools() {
        let reg = NativeToolRegistry::new();
        assert_eq!(reg.list_tool_infos().len(), 17);
        assert_eq!(reg.get("helios_status").unwrap().risk, RiskLevel::ReadOnly);
        assert_eq!(reg.get("shell_run_readonly").unwrap().risk, RiskLevel::ReadOnly);
        assert_eq!(reg.get("shell_run").unwrap().risk, RiskLevel::Destructive);
        assert_eq!(reg.get("clipboard_set").unwrap().risk, RiskLevel::Mutating);
    }

    #[test]
    fn readonly_command_parser_enforces_strict_allowlist() {
        assert!(parse_readonly_command("git status").is_ok());
        assert!(parse_readonly_command("git status --short -b").is_ok());
        assert!(parse_readonly_command("git diff --stat").is_ok());
        assert!(parse_readonly_command("git log -n 10 --oneline").is_ok());
        assert!(parse_readonly_command("dir").is_ok());
        assert!(parse_readonly_command("ls .").is_ok());
        assert!(parse_readonly_command("where git").is_ok());
        assert!(parse_readonly_command("helios doctor --json").is_ok());

        // Reject chaining, piping, redirection, subshells, and non-allowlisted commands.
        assert!(parse_readonly_command("git status && whoami").is_err());
        assert!(parse_readonly_command("git status; rm -rf /").is_err());
        assert!(parse_readonly_command("git status | findstr foo").is_err());
        assert!(parse_readonly_command("dir > out.txt").is_err());
        assert!(parse_readonly_command("echo $(whoami)").is_err());
        assert!(parse_readonly_command("git log -n 500").is_err());
        assert!(parse_readonly_command("git push origin main").is_err());
        assert!(parse_readonly_command("powershell -c whoami").is_err());
    }

    #[test]
    fn fs_read_rejects_sensitive_and_unc_paths() {
        assert!(validate_local_path(Path::new(r"\\server\share\file.txt")).is_err());
        assert!(validate_local_path(Path::new("relative\\file.txt")).is_err());
        assert!(is_sensitive_path(Path::new(r"C:\Users\alice\.ssh\id_ed25519")));
        assert!(is_sensitive_path(Path::new(r"C:\Users\alice\.aws\credentials")));
        assert!(is_sensitive_path(Path::new(r"C:\repo\.env")));
        assert!(is_sensitive_path(Path::new(r"C:\repo\.env.local")));
        assert!(!is_sensitive_path(Path::new(r"C:\repo\README.md")));
    }

    #[test]
    fn fs_list_and_read_work_on_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hello.txt");
        std::fs::write(&file, "Hello Helios AI").unwrap();

        let listed = tool_fs_list_dir(&dir.path().to_string_lossy(), 10).unwrap();
        assert!(listed.contains("hello.txt"));

        let content = tool_fs_read_text_file(&file.to_string_lossy(), 1024).unwrap();
        assert_eq!(content, "Hello Helios AI");

        std::fs::write(&file, "abcé").unwrap();
        assert_eq!(tool_fs_read_text_file(&file.to_string_lossy(), 4).unwrap(), "abc\n...[truncated at 4 bytes]");
        std::fs::write(&file, [0xff, b'a', b'b']).unwrap();
        assert!(tool_fs_read_text_file(&file.to_string_lossy(), 2).is_err());

        let env_file = dir.path().join(".env");
        std::fs::write(&env_file, "SECRET=123").unwrap();
        assert!(tool_fs_read_text_file(&env_file.to_string_lossy(), 1024).is_err());
    }

    #[test]
    fn reads_pinned_projects_read_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("shell-state.json"),
            r#"{"pinnedFolders": ["C:\\src\\helios", "C:\\src\\demo"]}"#,
        )
        .unwrap();
        let projects = read_pinned_projects_from_dir(dir.path());
        assert_eq!(projects.len(), 2);
        assert!(projects.iter().any(|p| p.name == "helios"));
        assert!(projects.iter().any(|p| p.name == "demo"));
    }
}
