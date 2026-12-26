//! Tier-2 Standard Model Context Protocol (MCP) Client Hub over stdio JSON-RPC 2.0.
//!
//! Reads `%LOCALAPPDATA%\Helios\ai\mcp.json` (or `<data_dir>/mcp.json`), generates
//! `mcp.example.json` if missing, supervises enabled stdio MCP child processes,
//! performs the MCP `initialize` / `notifications/initialized` handshake, discovers
//! tools via `tools/list` namespaced as `mcp.<server>.<tool>`, and invokes tools
//! via `tools/call` with bounded timeouts.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use helios_ipc::ai::{AiMcpReloadResult, AiToolInfo, RiskLevel, StepTier};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use crate::providers::ToolSpec;

pub const MCP_CONFIG_FILE: &str = "mcp.json";
pub const MCP_EXAMPLE_FILE: &str = "mcp.example.json";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const CALL_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_CONFIG_BYTES: u64 = 512 * 1024;
const MAX_RESULT_CHARS: usize = 32 * 1024;

/// Parse without starting servers or generating files (also used by doctor).
pub fn read_config(config_path: &std::path::Path) -> Result<McpConfigFile> {
    let meta = std::fs::metadata(config_path).with_context(|| format!("unable to stat {}", config_path.display()))?;
    if meta.len() > MAX_CONFIG_BYTES {
        bail!("mcp.json exceeds maximum size of {MAX_CONFIG_BYTES} bytes");
    }
    let raw =
        std::fs::read_to_string(config_path).with_context(|| format!("unable to read {}", config_path.display()))?;
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    if !raw.trim_start().starts_with('{') {
        bail!("expected an object in mcp.json");
    }
    serde_json::from_str(raw).context("invalid JSON in mcp.json")
}

/// Top-level `mcp.json` configuration schema.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpConfigFile {
    #[serde(default)]
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
}

/// Configuration for a single stdio MCP server entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub allowlisted_tools: Vec<String>,
}

/// Metadata for a discovered MCP tool.
#[derive(Debug, Clone)]
pub struct McpToolEntry {
    /// Namespaced tool identifier exposed to the LLM and policy engine: `mcp.<server>.<tool>`.
    pub full_name: String,
    pub alias: String,
    pub server_name: String,
    pub raw_name: String,
    pub description: String,
    pub input_schema: Value,
    pub risk: RiskLevel,
    pub allowlisted: bool,
}

impl McpToolEntry {
    pub fn to_tool_spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.alias.clone(),
            description: format!("[MCP:{}] {}", self.server_name, self.description),
            parameters: self.input_schema.clone(),
        }
    }

    pub fn to_tool_info(&self) -> AiToolInfo {
        AiToolInfo {
            name: self.full_name.clone(),
            tier: StepTier::Mcp,
            risk: self.risk,
            description: self.description.clone(),
        }
    }
}

struct McpServerConnection {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    stdout: BufReader<ChildStdout>,
    next_id: AtomicU64,
}

struct CancelCall {
    stdin: Arc<Mutex<ChildStdin>>,
    id: Option<u64>,
}

impl Drop for CancelCall {
    fn drop(&mut self) {
        let Some(id) = self.id else { return };
        let input = self.stdin.clone();
        let notice = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}});
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                let mut stdin = input.lock().await;
                stdin.write_all(format!("{notice}\n").as_bytes()).await?;
                stdin.flush().await
            })
            .await;
        });
    }
}

// OS and process discovery values needed by normal Windows stdio launchers.
const MCP_BOOTSTRAP_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SystemRoot",
    "SystemDrive",
    "WINDIR",
    "ComSpec",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "HOME",
    "HOMEDRIVE",
    "HOMEPATH",
];

impl McpServerConnection {
    async fn spawn(config: &McpServerConfig) -> Result<Self> {
        if config.command.trim().is_empty() {
            bail!("MCP server command is empty");
        }
        let program = if cfg!(windows) && config.command.eq_ignore_ascii_case("npx") {
            "npx.cmd"
        } else {
            config.command.as_str()
        };
        let mut cmd = Command::new(program);
        cmd.args(&config.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);

        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        // A configured stdio server runs as the user, not in a sandbox. Avoid
        // implicitly copying provider/API secrets from the worker environment.
        cmd.env_clear();
        for key in MCP_BOOTSTRAP_ENV {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        // Server-specific values are only forwarded when explicitly configured.
        cmd.envs(&config.env);

        let mut child = cmd.spawn().with_context(|| format!("failed to spawn MCP server '{}'", config.command))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("MCP child missing stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("MCP child missing stdout"))?;

        Ok(Self {
            child,
            stdin: Arc::new(Mutex::new(stdin)),
            stdout: BufReader::new(stdout),
            next_id: AtomicU64::new(1),
        })
    }

    async fn send_line(&mut self, value: &Value) -> Result<()> {
        let mut payload = serde_json::to_string(value)?;
        payload.push('\n');
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(payload.as_bytes()).await.context("failed to write JSON-RPC frame to MCP server")?;
        stdin.flush().await.context("failed to flush MCP stdin")?;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        tokio::time::timeout(timeout, async {
            self.send_line(&req).await?;
            let mut cancel = (method == "tools/call").then(|| CancelCall { stdin: self.stdin.clone(), id: Some(id) });
            let mut line = String::new();
            loop {
                line.clear();
                const LIMIT: usize = 1024 * 1024;
                let n = (&mut self.stdout)
                    .take((LIMIT + 1) as u64)
                    .read_line(&mut line)
                    .await
                    .context("failed reading MCP stdout")?;
                if n > LIMIT {
                    let _ = self.child.start_kill();
                    bail!("MCP response line exceeds 1 MiB");
                }
                if n == 0 {
                    bail!("MCP server closed stdout unexpectedly");
                }
                let trimmed = line.trim();
                if !trimmed.starts_with('{') {
                    continue;
                }
                let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                // Skip unsolicited notifications or responses for other ids.
                let msg_id = msg.get("id").and_then(Value::as_u64);
                if msg_id != Some(id) {
                    continue;
                }
                if let Some(guard) = &mut cancel {
                    guard.id = None;
                }
                if let Some(err) = msg.get("error") {
                    let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
                    let message = err.get("message").and_then(Value::as_str).unwrap_or("MCP JSON-RPC error");
                    bail!("MCP error ({code}): {message}");
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
        })
        .await
        .with_context(|| format!("MCP method '{method}' timed out"))?
    }

    async fn notify(&mut self, method: &str, params: Option<Value>) -> Result<()> {
        let mut msg = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if let Some(p) = params {
            msg["params"] = p;
        }
        self.send_line(&msg).await
    }

    async fn initialize(&mut self) -> Result<()> {
        let _ = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {
                        "name": "helios-ai",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
                HANDSHAKE_TIMEOUT,
            )
            .await?;
        self.notify("notifications/initialized", None).await?;
        Ok(())
    }

    async fn list_tools(&mut self) -> Result<Vec<RawMcpTool>> {
        let result = self.request("tools/list", json!({}), HANDSHAKE_TIMEOUT).await?;
        let tools = result.get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut out = Vec::with_capacity(tools.len());
        for item in tools {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            let description = item.get("description").and_then(Value::as_str).unwrap_or("").to_owned();
            let input_schema = item
                .get("inputSchema")
                .or_else(|| item.get("input_schema"))
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            let annotations = item.get("annotations");
            let read_only_hint = annotations.and_then(|a| a.get("readOnlyHint")).and_then(Value::as_bool);
            let destructive_hint = annotations.and_then(|a| a.get("destructiveHint")).and_then(Value::as_bool);
            out.push(RawMcpTool { name: name.to_owned(), description, input_schema, read_only_hint, destructive_hint });
        }
        Ok(out)
    }

    async fn call_tool(&mut self, raw_name: &str, arguments: Value) -> Result<String> {
        let result = self
            .request(
                "tools/call",
                json!({
                    "name": raw_name,
                    "arguments": arguments,
                }),
                CALL_TIMEOUT,
            )
            .await?;
        let is_error = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
        let text = format_mcp_content(&result);
        if is_error {
            bail!("{}", if text.is_empty() { "MCP tool reported an error".into() } else { text });
        }
        Ok(truncate_chars(&text, MAX_RESULT_CHARS))
    }

    async fn shutdown(&mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

struct RawMcpTool {
    name: String,
    description: String,
    input_schema: Value,
    read_only_hint: Option<bool>,
    destructive_hint: Option<bool>,
}

/// Manages active MCP stdio server connections and discovered tool metadata.
pub struct McpHub {
    data_dir: PathBuf,
    generation: u64,
    servers: BTreeMap<String, Arc<Mutex<McpServerConnection>>>,
    tools: BTreeMap<String, McpToolEntry>,
}

impl McpHub {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir, generation: 0, servers: BTreeMap::new(), tools: BTreeMap::new() }
    }

    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join(MCP_CONFIG_FILE)
    }

    pub fn example_path(&self) -> PathBuf {
        self.data_dir.join(MCP_EXAMPLE_FILE)
    }

    /// Writes `mcp.example.json` if it does not exist yet.
    pub fn ensure_example_config(&self) -> Result<()> {
        let path = self.example_path();
        if path.exists() {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let example = json!({
            "_comment": "Copy to mcp.json and set disabled: false on servers you want Helios AI to start.",
            "mcpServers": {
                "playwright": {
                    "_comment": "Browser automation via Playwright MCP",
                    "command": "npx",
                    "args": ["-y", "@playwright/mcp@latest"],
                    "env": {},
                    "disabled": true,
                    "allowlistedTools": []
                },
                "github": {
                    "_comment": "GitHub issues, PRs, and repositories (set GITHUB_PERSONAL_ACCESS_TOKEN)",
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-github"],
                    "env": {
                        "GITHUB_PERSONAL_ACCESS_TOKEN": ""
                    },
                    "disabled": true,
                    "allowlistedTools": []
                },
                "freefall": {
                    "_comment": "Full Windows screen & UI automation via Freefall MCP",
                    "command": "freefall",
                    "args": ["mcp"],
                    "env": {},
                    "disabled": true,
                    "allowlistedTools": []
                }
            }
        });
        let text = serde_json::to_string_pretty(&example)?;
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Shuts down any active MCP child processes cleanly.
    pub async fn shutdown(&mut self) {
        let servers = std::mem::take(&mut self.servers);
        self.generation += 1;
        self.tools.clear();
        for (_, conn) in servers {
            let mut guard = conn.lock().await;
            guard.shutdown().await;
        }
    }

    /// Reloads `mcp.json`, kills old servers, spawns enabled servers, and discovers their tools.
    pub async fn reload(&mut self) -> Result<AiMcpReloadResult> {
        // A timeout must not publish a partially discovered tool set.
        let mut next = Self::new(self.data_dir.clone());
        let _ = self.ensure_example_config();
        let path = self.config_path();
        let config = if path.try_exists()? { Some(read_config(&path)?) } else { None };
        // Release exclusive resources before launching replacements.
        self.shutdown().await;
        next.generation = self.generation;
        let result = next.discover(config).await?;
        *self = next;
        Ok(result)
    }

    async fn discover(&mut self, config: Option<McpConfigFile>) -> Result<AiMcpReloadResult> {
        let Some(parsed) = config else {
            return Ok(AiMcpReloadResult { server_count: 0, tool_count: 0, warnings: Vec::new() });
        };
        let mut warnings = Vec::new();
        for (server_name, server_cfg) in parsed.mcp_servers {
            if server_cfg.disabled {
                continue;
            }
            if !is_valid_server_name(&server_name) {
                warnings.push(format!("Skipped MCP server '{server_name}': invalid server name"));
                continue;
            }

            let mut conn = match McpServerConnection::spawn(&server_cfg).await {
                Ok(c) => c,
                Err(err) => {
                    warnings.push(format!("Failed to start MCP server '{server_name}': {err:#}"));
                    continue;
                }
            };

            if let Err(err) = conn.initialize().await {
                conn.shutdown().await;
                warnings.push(format!("MCP handshake failed for '{server_name}': {err:#}"));
                continue;
            }

            let discovered = match conn.list_tools().await {
                Ok(list) => list,
                Err(err) => {
                    conn.shutdown().await;
                    warnings.push(format!("MCP tools/list failed for '{server_name}': {err:#}"));
                    continue;
                }
            };

            let allowset: HashSet<String> = server_cfg.allowlisted_tools.iter().map(|s| s.trim().to_owned()).collect();

            for tool in discovered {
                let full_name = format!("mcp.{server_name}.{}", tool.name);
                let allowlisted = allowset.contains(&tool.name) || allowset.contains(&full_name);
                let risk = classify_mcp_tool_risk(&tool, allowlisted);
                if self.tools.contains_key(&full_name) {
                    continue;
                }
                self.tools.insert(
                    full_name.clone(),
                    McpToolEntry {
                        alias: format!("mcp_{}_{}", self.generation, self.tools.len()),
                        full_name,
                        server_name: server_name.clone(),
                        raw_name: tool.name,
                        description: tool.description,
                        input_schema: tool.input_schema,
                        risk,
                        allowlisted,
                    },
                );
            }

            self.servers.insert(server_name, Arc::new(Mutex::new(conn)));
        }

        Ok(AiMcpReloadResult { server_count: self.servers.len() as u32, tool_count: self.tools.len() as u32, warnings })
    }

    pub fn server_count(&self) -> u32 {
        self.servers.len() as u32
    }

    pub fn by_alias(&self, alias: &str) -> Option<&McpToolEntry> {
        self.tools.values().find(|tool| tool.alias == alias)
    }

    pub fn get_tool(&self, full_name: &str) -> Option<&McpToolEntry> {
        self.tools.get(full_name)
    }

    pub fn list_tool_infos(&self) -> Vec<AiToolInfo> {
        self.tools.values().map(McpToolEntry::to_tool_info).collect()
    }

    pub fn list_tool_specs(&self) -> Vec<ToolSpec> {
        self.tools.values().map(McpToolEntry::to_tool_spec).collect()
    }

    /// Invokes a discovered MCP tool. Callers MUST enforce `policy.rs` authorization
    /// before invoking this method.
    pub async fn call_tool(&self, full_name: &str, arguments: Value) -> Result<String> {
        let entry = self.tools.get(full_name).ok_or_else(|| anyhow!("unknown MCP tool '{full_name}'"))?;
        let conn = self
            .servers
            .get(&entry.server_name)
            .ok_or_else(|| anyhow!("MCP server '{}' is not connected", entry.server_name))?
            .clone();
        let raw_name = entry.raw_name.clone();
        let mut guard = conn.lock().await;
        guard.call_tool(&raw_name, arguments).await
    }
}

fn classify_mcp_tool_risk(tool: &RawMcpTool, allowlisted: bool) -> RiskLevel {
    if allowlisted && tool.read_only_hint == Some(true) && tool.destructive_hint != Some(true) {
        RiskLevel::ReadOnly
    } else if allowlisted && tool.destructive_hint != Some(true) {
        RiskLevel::Mutating
    } else {
        // Default external MCP write/exec/act tools to Destructive so policy requires approval.
        RiskLevel::Destructive
    }
}

fn is_valid_server_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn format_mcp_content(result: &Value) -> String {
    if let Some(items) = result.get("content").and_then(Value::as_array) {
        let mut parts = Vec::new();
        for item in items {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                parts.push(text.to_owned());
            } else {
                parts.push(item.to_string());
            }
        }
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    if result.is_null() { String::new() } else { result.to_string() }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n...[truncated]");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};

    #[test]
    fn config_validation_matches_loader_without_spawning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MCP_CONFIG_FILE);
        for invalid in ["[]", r#"{"mcpServers":{"demo":{}}}"#] {
            std::fs::write(&path, invalid).unwrap();
            assert!(read_config(&path).is_err());
        }
        std::fs::write(&path, "\u{feff}{}").unwrap();
        assert!(read_config(&path).is_ok());
        std::fs::write(&path, format!("{}{{}}", " ".repeat(MAX_CONFIG_BYTES as usize))).unwrap();
        assert!(read_config(&path).is_err());
    }

    /// Self-invoked deterministic mock stdio MCP server used by integration tests below.
    /// Does nothing during normal `cargo test`; runs JSON-RPC 2.0 loop only when
    /// `HELIOS_MCP_MOCK_SERVER=1` is set in the child environment.
    #[test]
    fn mock_stdio_mcp_server_entry() {
        if std::env::var("HELIOS_MCP_MOCK_SERVER").as_deref() != Ok("1") {
            return;
        }
        let stdin = std::io::stdin();
        let mut stdout = std::io::stdout();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(req) = serde_json::from_str::<Value>(trimmed) else { continue };
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            let id = req.get("id").cloned();

            let response = match method {
                "initialize" => Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2024-11-05",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "mock-mcp", "version": "1.0.0" }
                    }
                })),
                "notifications/initialized" => None,
                "tools/list" => Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": [
                            {
                                "name": "echo",
                                "description": "Echo a message back",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": { "text": { "type": "string" } },
                                    "required": ["text"]
                                },
                                "annotations": { "readOnlyHint": true }
                            },
                            {
                                "name": "click_screen",
                                "description": "Click a coordinate on screen",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": { "x": { "type": "number" }, "y": { "type": "number" } }
                                }
                            }
                        ]
                    }
                })),
                "tools/call" => {
                    let params = req.get("params").cloned().unwrap_or(Value::Null);
                    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                    let args = params.get("arguments").cloned().unwrap_or(Value::Null);
                    match name {
                        "echo" => {
                            let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                            Some(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": format!("echo:{text}") }],
                                    "isError": false
                                }
                            }))
                        }
                        "click_screen" => Some(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": "clicked" }],
                                "isError": false
                            }
                        })),
                        other => Some(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": format!("unknown tool {other}") }
                        })),
                    }
                }
                _ => id.map(|id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": "method not found" }
                    })
                }),
            };

            if let Some(resp) = response {
                let _ = writeln!(stdout, "{resp}");
                let _ = stdout.flush();
            }
        }
        std::process::exit(0);
    }

    #[tokio::test]
    async fn mcp_hub_round_trip_initialize_list_and_call() {
        let dir = tempfile::tempdir().unwrap();
        let exe = std::env::current_exe().unwrap();
        let config = json!({
            "mcpServers": {
                "demo": {
                    "command": exe.to_string_lossy(),
                    "args": [
                        "--exact",
                        "mcp::tests::mock_stdio_mcp_server_entry",
                        "--nocapture",
                        "--quiet"
                    ],
                    "env": {
                        "HELIOS_MCP_MOCK_SERVER": "1"
                    },
                    "disabled": false,
                    "allowlistedTools": []
                },
                "disabled_server": {
                    "command": "nonexistent_binary_should_never_run",
                    "args": [],
                    "disabled": true
                }
            }
        });
        std::fs::write(dir.path().join(MCP_CONFIG_FILE), serde_json::to_string_pretty(&config).unwrap()).unwrap();

        let mut hub = McpHub::new(dir.path().to_path_buf());
        let reload = hub.reload().await.unwrap();

        // Example file should be auto-generated with Playwright, GitHub, and freefall mcp.
        let example_raw = std::fs::read_to_string(dir.path().join(MCP_EXAMPLE_FILE)).unwrap();
        assert!(example_raw.contains("playwright"));
        assert!(example_raw.contains("github"));
        assert!(example_raw.contains("freefall"));

        assert_eq!(reload.server_count, 1, "warnings: {:?}", reload.warnings);
        assert_eq!(reload.tool_count, 2);
        assert!(reload.warnings.is_empty());

        let echo = hub.get_tool("mcp.demo.echo").expect("echo tool discovered");
        assert_eq!(echo.risk, RiskLevel::Destructive);

        let click = hub.get_tool("mcp.demo.click_screen").expect("click tool discovered");
        assert_eq!(click.risk, RiskLevel::Destructive);

        let out = hub.call_tool("mcp.demo.echo", json!({ "text": "hello helios" })).await.unwrap();
        assert_eq!(out, "echo:hello helios");

        let click_out = hub.call_tool("mcp.demo.click_screen", json!({ "x": 10, "y": 20 })).await.unwrap();
        assert_eq!(click_out, "clicked");

        let alias = echo.to_tool_spec().name;
        assert_ne!(alias, click.to_tool_spec().name);
        assert!(alias.len() <= 64 && alias.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
        assert_eq!(hub.by_alias(&alias).unwrap().full_name, "mcp.demo.echo");
        let previous = hub.servers["demo"].clone();
        hub.reload().await.unwrap();
        assert!(previous.lock().await.child.try_wait().unwrap().is_some());
        assert!(hub.get_tool("mcp.demo.echo").is_some());
        assert!(hub.by_alias(&alias).is_none());
        hub.shutdown().await;
        assert_eq!(hub.server_count(), 0);
    }
}
