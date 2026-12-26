//! Agent loop, Tier-0 instant fast-path, streaming LLM orchestration, and
//! strict policy + single-use approval enforcement.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use helios_ipc::ai::{
    AiConfigView, AiEvent, AiMcpReloadResult, AiMode, AiSessionDetail, AiSessionMessage, AiSessionSummary,
    AiStartRunResult, AiStatus, AiToolInfo, ApprovalDecision, RiskLevel, RunStatus, StepTier,
};
use serde_json::{Map, Value};
use tokio::sync::{Mutex, RwLock, mpsc, oneshot};

use crate::config::{self, AiConfig};
use crate::history::{HistoryStore, SessionMessage, now_millis};
use crate::instant::parse_instant_command;
use crate::mcp::McpHub;
use crate::policy::{self, ApprovalLedger, PolicyVerdict};
use crate::providers::{CancelSignal, ChatMessage, ProviderClient, ToolCallRequest, TurnRequest};
use crate::secrets;
use crate::tools::{NativeToolRegistry, execute_instant};

const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 2048;
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_APPROVAL_PREVIEW_BYTES: usize = 4096;
const MAX_HISTORY_CONTEXT_MESSAGES: usize = 20;

const SYSTEM_PROMPT: &str = "\
You are Helios AI, an on-device Windows desktop assistant integrated into Helios Desktop.\n\
Be concise, accurate, and action-oriented.\n\
When asked to inspect or control Helios Desktop, workspaces, tiling, apps, themes, files, clipboard, or tools, use the provided tools rather than guessing.\n\
Never invent tool outputs. If a tool is denied by policy or by the user, explain that clearly and do not attempt to bypass safety checks.";

struct ActiveRun {
    run_id: String,
    cancel: CancelSignal,
}

struct PendingApproval {
    run_id: String,
    decision_tx: oneshot::Sender<ApprovalDecision>,
}

#[derive(Default)]
struct ApprovalCoordinator {
    ledger: ApprovalLedger,
    waiters: HashMap<String, PendingApproval>,
}

impl ApprovalCoordinator {
    fn revoke_run(&mut self, run_id: &str) {
        self.ledger.revoke_run(run_id);
        self.waiters.retain(|_, pending| pending.run_id != run_id);
    }
}

/// Core runtime state shared across all worker requests.
pub struct AgentRuntime {
    data_dir: PathBuf,
    config: Arc<RwLock<AiConfig>>,
    history: HistoryStore,
    native_tools: Arc<NativeToolRegistry>,
    mcp: Arc<RwLock<McpHub>>,
    providers: ProviderClient,
    events_tx: mpsc::UnboundedSender<AiEvent>,
    active_run: Arc<Mutex<Option<ActiveRun>>>,
    approvals: Arc<Mutex<ApprovalCoordinator>>,
}

impl AgentRuntime {
    pub fn new(data_dir: PathBuf, events_tx: mpsc::UnboundedSender<AiEvent>) -> Result<Self> {
        let loaded_config = config::load_config_from(&data_dir)?;
        let history = HistoryStore::in_dir(&data_dir);
        let mcp = McpHub::new(data_dir.clone());
        let _ = mcp.ensure_example_config();
        let providers = ProviderClient::new()?;

        Ok(Self {
            data_dir,
            config: Arc::new(RwLock::new(loaded_config)),
            history,
            native_tools: Arc::new(NativeToolRegistry::new()),
            mcp: Arc::new(RwLock::new(mcp)),
            providers,
            events_tx,
            active_run: Arc::new(Mutex::new(None)),
            approvals: Arc::new(Mutex::new(ApprovalCoordinator::default())),
        })
    }

    pub async fn status(&self) -> AiStatus {
        let active_run_id = self.active_run.lock().await.as_ref().map(|r| r.run_id.clone());
        let provider_model = self.config.read().await.provider_model.clone();
        let mcp_servers = self.mcp.read().await.server_count();
        AiStatus {
            enabled: true,
            running: true,
            safe_mode: false,
            binary_available: true,
            active_run_id,
            provider_model: Some(provider_model),
            mcp_servers,
            error: None,
        }
    }

    pub async fn get_config(&self) -> AiConfigView {
        let cfg = self.config.read().await.clone();
        let mcp = self.mcp.read().await;
        AiConfigView {
            provider_model: cfg.provider_model,
            base_url: cfg.base_url,
            max_steps: cfg.max_steps,
            configured_providers: secrets::list_configured_providers(),
            mcp_config_path: mcp.config_path().to_string_lossy().into_owned(),
            mcp_server_count: mcp.server_count(),
        }
    }

    pub async fn update_config(
        &self,
        provider_model: Option<String>,
        base_url: Option<String>,
    ) -> Result<AiConfigView> {
        let mut cfg = self.config.write().await;
        let mut candidate = cfg.clone();
        if let Some(pm) = provider_model {
            if pm.split(':').next() != cfg.provider_model.split(':').next() {
                candidate.base_url = None;
            }
            candidate.provider_model = pm;
        }
        if let Some(url) = base_url {
            let trimmed = url.trim();
            candidate.base_url = if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) };
        }
        candidate.validate_and_normalize()?;
        config::save_config_to(&self.data_dir, &candidate)?;
        *cfg = candidate;
        drop(cfg);
        Ok(self.get_config().await)
    }

    pub fn set_api_key(&self, provider: &str, key: &str) -> Result<()> {
        secrets::set_api_key(provider, key)?;
        Ok(())
    }

    pub fn clear_api_key(&self, provider: &str) -> Result<()> {
        secrets::clear_api_key(provider)?;
        Ok(())
    }

    pub async fn list_tools(&self) -> Vec<AiToolInfo> {
        let mut tools = self.native_tools.list_tool_infos();
        tools.extend(self.mcp.read().await.list_tool_infos());
        tools
    }

    pub async fn reload_mcp(&self) -> Result<AiMcpReloadResult> {
        tokio::time::timeout(std::time::Duration::from_secs(26), async { self.mcp.write().await.reload().await })
            .await
            .map_err(|_| anyhow::anyhow!("MCP reload timed out"))?
    }

    pub fn list_sessions(&self) -> Result<Vec<AiSessionSummary>> {
        let list = self.history.list_sessions()?;
        Ok(list
            .into_iter()
            .map(|s| AiSessionSummary {
                id: s.id,
                title: s.title,
                updated_at_ms: s.updated_at_ms,
                message_count: s.message_count,
            })
            .collect())
    }

    pub fn get_session(&self, session_id: &str) -> Result<Option<AiSessionDetail>> {
        let record = self.history.get_session(session_id)?;
        let mut detail = record.map(|r| AiSessionDetail {
            id: r.id,
            title: r.title,
            updated_at_ms: r.updated_at_ms,
            messages: r
                .messages
                .into_iter()
                .map(|m| AiSessionMessage { role: m.role, content: m.content, timestamp_ms: m.timestamp_ms })
                .collect(),
        });
        if let Some(session) = &mut detail {
            // Return the newest complete messages that fit, preserving the on-disk history.
            let mut budget = helios_ipc::MAX_FRAME_BYTES - 4096;
            let mut keep = 0;
            for msg in session.messages.iter().rev() {
                let Some(left) = budget.checked_sub(serde_json::to_vec(msg)?.len() + 1) else { break };
                budget = left;
                keep += 1;
            }
            let omitted = session.messages.len() - keep;
            session.messages.drain(..omitted);
            if omitted > 0 {
                session.messages.insert(
                    0,
                    AiSessionMessage {
                        role: "system".into(),
                        content: format!("{omitted} earlier messages omitted to fit the IPC limit."),
                        timestamp_ms: session.updated_at_ms,
                    },
                );
            }
        }
        Ok(detail)
    }

    pub async fn clear_history(&self) -> Result<()> {
        let active = self.active_run.lock().await;
        if active.is_some() {
            bail!("Stop the active run before clearing history");
        }
        self.history.clear_all()?;
        Ok(())
    }

    /// Starts a new AI run asynchronously and immediately returns `(run_id, session_id)`.
    pub async fn start_run(
        self: &Arc<Self>,
        session_id: Option<String>,
        prompt: String,
        mode: AiMode,
    ) -> Result<AiStartRunResult> {
        let run_id = generate_csprng_id("run_");
        let session_id = session_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| generate_csprng_id("sess_"));

        let cancel = CancelSignal::new();
        {
            let mut active = self.active_run.lock().await;
            if let Some(current) = active.as_ref() {
                bail!("another AI run ({}) is already active", current.run_id);
            }
            *active = Some(ActiveRun { run_id: run_id.clone(), cancel: cancel.clone() });
        }

        let runtime = Arc::clone(self);
        let run_id_clone = run_id.clone();
        let session_id_clone = session_id.clone();
        tokio::spawn(async move {
            runtime.execute_run(run_id_clone, session_id_clone, prompt, mode, cancel).await;
        });

        Ok(AiStartRunResult { run_id, session_id })
    }

    /// Cancels an active run and immediately revokes all of its pending approvals.
    pub async fn stop_run(&self, run_id: &str) -> Result<()> {
        let cancelled = {
            let active = self.active_run.lock().await;
            if let Some(current) = active.as_ref()
                && current.run_id == run_id
            {
                current.cancel.cancel();
                true
            } else {
                false
            }
        };
        if !cancelled {
            bail!("no active run with id '{run_id}'");
        }
        self.approvals.lock().await.revoke_run(run_id);
        Ok(())
    }

    /// Resolves a pending `ApprovalRequired` prompt with `AllowOnce` or `Deny`.
    pub async fn resolve_approval(&self, approval_id: &str, decision: ApprovalDecision) -> Result<()> {
        let mut guard = self.approvals.lock().await;
        let pending =
            guard.waiters.remove(approval_id).ok_or_else(|| anyhow!("no pending approval with id '{approval_id}'"))?;
        if decision == ApprovalDecision::Deny {
            guard.ledger.deny(approval_id);
        }
        let _ = pending.decision_tx.send(decision);
        Ok(())
    }

    /// Cancels any active run and terminates MCP child processes cleanly.
    pub async fn shutdown(&self) {
        if let Some(active) = self.active_run.lock().await.take() {
            active.cancel.cancel();
            self.approvals.lock().await.revoke_run(&active.run_id);
        }
        self.mcp.write().await.shutdown().await;
    }

    fn emit(&self, event: AiEvent) {
        let _ = self.events_tx.send(event);
    }

    async fn finish_run_cleanup(&self, run_id: &str) {
        self.approvals.lock().await.revoke_run(run_id);
        let mut active = self.active_run.lock().await;
        if active.as_ref().is_some_and(|r| r.run_id == run_id) {
            *active = None;
        }
    }

    async fn execute_run(
        &self,
        run_id: String,
        session_id: String,
        prompt: String,
        mode: AiMode,
        cancel: CancelSignal,
    ) {
        self.emit(AiEvent::RunStarted { run_id: run_id.clone(), session_id: session_id.clone() });

        let user_ts = now_millis();

        // Freeze the model config once so historical context is labelled with
        // the actual destination used for this run, even if Settings changes.
        let cfg = self.config.read().await.clone();
        let instant = if matches!(mode, AiMode::Auto | AiMode::Act) { parse_instant_command(&prompt) } else { None };
        let scope = if instant.is_none() { context_scope(&cfg) } else { None };

        // Tier-0: deterministic local instant commands (< 5 ms, 0 LLM API calls) in Auto or Act mode.
        let outcome = if let Some(cmd) = instant {
            let step_id = generate_csprng_id("step_");
            let tool_name = cmd.tool_name().to_owned();
            let summary = cmd.summary();

            self.emit(AiEvent::StepStarted {
                run_id: run_id.clone(),
                step_id: step_id.clone(),
                tier: StepTier::Instant,
                tool_name,
                summary: summary.clone(),
            });

            let started = Instant::now();
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => Err(anyhow!("cancelled")),
                res = execute_instant(&cmd) => res,
            };
            let duration_ms = started.elapsed().as_millis() as u64;

            match &result {
                Ok(output) => {
                    self.emit(AiEvent::StepFinished {
                        run_id: run_id.clone(),
                        step_id,
                        ok: true,
                        summary: first_line_preview(output, 140),
                        duration_ms,
                    });
                    self.emit(AiEvent::TokenDelta { run_id: run_id.clone(), text: output.clone() });
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    self.emit(AiEvent::StepFinished {
                        run_id: run_id.clone(),
                        step_id,
                        ok: false,
                        summary: first_line_preview(&msg, 140),
                        duration_ms,
                    });
                }
            }
            result
        } else {
            self.run_llm_loop(&run_id, &session_id, &prompt, mode, &cancel, &cfg).await
        };

        let (mut status, final_text, mut error) = match outcome {
            Ok(text) => (RunStatus::Completed, text, None),
            Err(err) if cancel.is_cancelled() || err.to_string() == "cancelled" => {
                (RunStatus::Cancelled, String::new(), None)
            }
            Err(err) => (RunStatus::Failed, String::new(), Some(format!("{err:#}"))),
        };
        let msgs = history_turn_messages(status, scope, prompt, &final_text, user_ts, now_millis());
        if let Err(err) = self.history.append_messages(&session_id, &msgs) {
            let warning = format!("History was not saved: {err}");
            tracing::warn!("{warning}");
            if status == RunStatus::Completed {
                status = RunStatus::Failed;
            }
            error = Some(match error {
                Some(reason) => format!("{reason}; {warning}"),
                None => warning,
            });
        }
        self.finish_run_cleanup(&run_id).await;
        self.emit(AiEvent::RunFinished { run_id, status, final_text, error });
    }

    async fn run_llm_loop(
        &self,
        run_id: &str,
        session_id: &str,
        prompt: &str,
        mode: AiMode,
        cancel: &CancelSignal,
        cfg: &AiConfig,
    ) -> Result<String> {
        let parsed = cfg.parsed_provider_model()?;
        let destination = model_destination(cfg, parsed.provider);
        let api_key_secret = secrets::get_api_key(parsed.provider.as_str()).ok().flatten();
        let api_key = api_key_secret.as_ref().map(|s| s.expose().to_owned());

        let mut messages = Vec::new();
        messages.push(ChatMessage::System(SYSTEM_PROMPT.to_owned()));

        // Only replay the contiguous suffix already shared with the same model
        // and endpoint. Local/legacy/other-provider turns stay in local history.
        if let Ok(Some(session)) = self.history.get_session(session_id) {
            let scope = context_scope(cfg);
            for msg in replayable_suffix(&session.messages, scope.as_deref()) {
                match msg.role.as_str() {
                    "user" => messages.push(ChatMessage::User(msg.content.clone())),
                    "assistant" => {
                        messages.push(ChatMessage::Assistant { text: msg.content.clone(), tool_calls: Vec::new() })
                    }
                    _ => {}
                }
            }
        }
        messages.push(ChatMessage::User(prompt.to_owned()));

        let tools = match mode {
            AiMode::Chat => Vec::new(),
            AiMode::Auto | AiMode::Act => {
                let mut specs = self.native_tools.list_tool_specs();
                specs.extend(self.mcp.read().await.list_tool_specs());
                specs
            }
        };

        let max_steps = if mode == AiMode::Chat { 1 } else { cfg.max_steps.max(1) };

        let provider_error = |err: anyhow::Error| {
            let msg = format!("{err:#}");
            match api_key.as_deref() {
                Some(key) => anyhow!("{}", secrets::redact_text(&msg, &[key])),
                None => anyhow!(msg),
            }
        };
        let mut accumulated_text = String::new();

        for step_idx in 0..max_steps {
            if cancel.is_cancelled() {
                bail!("cancelled");
            }

            let turn_req = TurnRequest {
                provider_model: cfg.provider_model.clone(),
                base_url: cfg.base_url.clone(),
                api_key: api_key.clone(),
                messages: messages.clone(),
                tools: tools.clone(),
                max_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
            };

            let (delta_tx, mut delta_rx) = mpsc::unbounded_channel::<String>();
            let events_tx = self.events_tx.clone();
            let run_id_owned = run_id.to_owned();
            let forwarder = tokio::spawn(async move {
                while let Some(chunk) = delta_rx.recv().await {
                    let _ = events_tx.send(AiEvent::TokenDelta { run_id: run_id_owned.clone(), text: chunk });
                }
            });

            let turn_result = self.providers.stream_turn(&turn_req, delta_tx, cancel.clone()).await;
            let _ = forwarder.await;

            let turn = turn_result.map_err(provider_error)?;

            if !turn.text.is_empty() {
                if !accumulated_text.is_empty() && !accumulated_text.ends_with('\n') {
                    accumulated_text.push('\n');
                }
                accumulated_text.push_str(&turn.text);
            }

            messages.push(ChatMessage::Assistant { text: turn.text, tool_calls: turn.tool_calls.clone() });

            if turn.tool_calls.is_empty() {
                return Ok(accumulated_text);
            }

            if mode == AiMode::Chat {
                bail!("provider returned tool calls in Chat mode");
            }
            for tc in &turn.tool_calls {
                if cancel.is_cancelled() {
                    bail!("cancelled");
                }
                let result_msg = self.execute_tool_call(run_id, tc, cancel, &destination).await?;
                messages.push(result_msg);
            }

            // On the final step, if the model emitted only tool calls and no text yet,
            // make one final tool-free summary call so the user gets a readable answer.
            if step_idx + 1 == max_steps {
                if cancel.is_cancelled() {
                    bail!("cancelled");
                }
                let summary_req = TurnRequest {
                    provider_model: cfg.provider_model.clone(),
                    base_url: cfg.base_url.clone(),
                    api_key: api_key.clone(),
                    messages: messages.clone(),
                    tools: Vec::new(),
                    max_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
                };
                let (delta_tx, mut delta_rx) = mpsc::unbounded_channel::<String>();
                let events_tx = self.events_tx.clone();
                let run_id_owned = run_id.to_owned();
                let forwarder = tokio::spawn(async move {
                    while let Some(chunk) = delta_rx.recv().await {
                        let _ = events_tx.send(AiEvent::TokenDelta { run_id: run_id_owned.clone(), text: chunk });
                    }
                });
                let result = self.providers.stream_turn(&summary_req, delta_tx, cancel.clone()).await;
                let _ = forwarder.await;
                let final_turn = result.map_err(provider_error)?;
                if cancel.is_cancelled() {
                    bail!("cancelled");
                }
                if !final_turn.text.is_empty() {
                    if !accumulated_text.is_empty() && !accumulated_text.ends_with('\n') {
                        accumulated_text.push('\n');
                    }
                    accumulated_text.push_str(&final_turn.text);
                }
            }
        }

        Ok(accumulated_text)
    }

    async fn execute_tool_call(
        &self,
        run_id: &str,
        tc: &ToolCallRequest,
        cancel: &CancelSignal,
        destination: &str,
    ) -> Result<ChatMessage> {
        let step_id = generate_csprng_id("step_");
        let started = Instant::now();

        let provider_name = &tc.name;
        let mcp_entry = if provider_name.starts_with("mcp_") {
            self.mcp.read().await.by_alias(provider_name).cloned()
        } else {
            None
        };
        let mut resolved = tc.clone();
        if let Some(entry) = &mcp_entry {
            resolved.name.clone_from(&entry.full_name);
        }
        let tc = &resolved;
        // Resolve tool metadata (Tier-1 native vs Tier-2 MCP).
        let (tier, ipc_risk, mcp_allowlisted) = if let Some(native) = self.native_tools.get(&tc.name) {
            (StepTier::Native, native.risk, false)
        } else if let Some(mcp_entry) = mcp_entry {
            (StepTier::Mcp, mcp_entry.risk, mcp_entry.allowlisted)
        } else {
            let err_text = format!("Unknown tool '{}'", tc.name);
            self.emit(AiEvent::StepStarted {
                run_id: run_id.to_owned(),
                step_id: step_id.clone(),
                tier: StepTier::Native,
                tool_name: tc.name.clone(),
                summary: format!("Call {}", tc.name),
            });
            self.emit(AiEvent::StepFinished {
                run_id: run_id.to_owned(),
                step_id,
                ok: false,
                summary: err_text.clone(),
                duration_ms: 0,
            });
            return Ok(ChatMessage::ToolResult {
                tool_call_id: tc.id.clone(),
                tool_name: provider_name.clone(),
                content: err_text,
                is_error: true,
            });
        };

        let policy_risk = to_policy_risk(ipc_risk);
        let canonical = canonical_json_string(&tc.arguments);
        let args_hash = policy::canonical_args_hash(&canonical);
        let args_text = extract_args_text(&tc.arguments);
        let verdict = policy::evaluate_tool(&tc.name, policy_risk, &args_text, mcp_allowlisted);

        let preview = build_tool_preview(&tc.name, &tc.arguments);
        self.emit(AiEvent::StepStarted {
            run_id: run_id.to_owned(),
            step_id: step_id.clone(),
            tier,
            tool_name: tc.name.clone(),
            summary: first_line_preview(&preview, 140),
        });

        // Strict policy enforcement — NEVER bypass `policy.rs`.
        let authorized = match &verdict {
            PolicyVerdict::Deny { .. } => {
                // Confirm through ledger invariant (always returns Err(HardDenied)).
                let denied = self
                    .approvals
                    .lock()
                    .await
                    .ledger
                    .authorize_execution(&verdict, None, run_id, &tc.name, &args_hash);
                Err(denied.unwrap_err().to_string())
            }
            PolicyVerdict::Allow => self
                .approvals
                .lock()
                .await
                .ledger
                .authorize_execution(&verdict, None, run_id, &tc.name, &args_hash)
                .map_err(|e| e.to_string()),
            PolicyVerdict::RequireApproval { reason } => {
                let approval_id = generate_csprng_id("appr_");
                let (decision_tx, decision_rx) = oneshot::channel();
                {
                    let mut guard = self.approvals.lock().await;
                    guard
                        .ledger
                        .issue(approval_id.clone(), run_id, &tc.name, &args_hash)
                        .map_err(|e| anyhow!("{e}"))?;
                    guard
                        .waiters
                        .insert(approval_id.clone(), PendingApproval { run_id: run_id.to_owned(), decision_tx });
                }

                let approval = AiEvent::ApprovalRequired {
                    run_id: run_id.to_owned(),
                    approval_id: approval_id.clone(),
                    risk: ipc_risk,
                    tool_name: tc.name.clone(),
                    title: format!("Approve {}", tc.name),
                    preview: format!(
                        "{}Output will be sent to {destination}. {} ({reason})",
                        if tier == StepTier::Mcp {
                            "Arguments will be sent to the configured MCP server. "
                        } else {
                            ""
                        },
                        canonical
                    ),
                };
                if canonical.len() > MAX_APPROVAL_PREVIEW_BYTES
                    || serde_json::to_vec(&approval)?.len() > helios_ipc::MAX_FRAME_BYTES - 512
                {
                    let reason = "Approval is too large to display safely; narrow the tool arguments and retry.";
                    self.approvals.lock().await.revoke_run(run_id);
                    self.emit(AiEvent::StepFinished {
                        run_id: run_id.to_owned(),
                        step_id,
                        ok: false,
                        summary: reason.into(),
                        duration_ms: started.elapsed().as_millis() as u64,
                    });
                    bail!("{reason}");
                }
                self.emit(approval);

                let decision = match wait_for_approval(cancel, decision_rx, APPROVAL_TIMEOUT).await {
                    Ok(decision) => decision,
                    Err(error) => {
                        self.approvals.lock().await.revoke_run(run_id);
                        self.emit(AiEvent::StepFinished {
                            run_id: run_id.to_owned(),
                            step_id,
                            ok: false,
                            summary: first_line_preview(&error.to_string(), 140),
                            duration_ms: started.elapsed().as_millis() as u64,
                        });
                        return Err(error);
                    }
                };

                match decision {
                    ApprovalDecision::AllowOnce => self
                        .approvals
                        .lock()
                        .await
                        .ledger
                        .authorize_execution(&verdict, Some(&approval_id), run_id, &tc.name, &args_hash)
                        .map_err(|e| e.to_string()),
                    ApprovalDecision::Deny => {
                        self.approvals.lock().await.ledger.deny(&approval_id);
                        Err(format!("User denied execution of '{}'", tc.name))
                    }
                }
            }
        };

        if let Err(refusal) = authorized {
            let duration_ms = started.elapsed().as_millis() as u64;
            self.emit(AiEvent::StepFinished {
                run_id: run_id.to_owned(),
                step_id,
                ok: false,
                summary: first_line_preview(&refusal, 140),
                duration_ms,
            });
            return Ok(ChatMessage::ToolResult {
                tool_call_id: tc.id.clone(),
                tool_name: provider_name.clone(),
                content: refusal,
                is_error: true,
            });
        }

        // Tool is authorized; execute with cancellation awareness.
        let exec_result = tokio::select! {
            biased;
            () = cancel.cancelled() => bail!("cancelled"),
            res = async {
                match tier {
                    StepTier::Native | StepTier::Instant => {
                        self.native_tools.execute(&tc.name, &tc.arguments).await
                    }
                    StepTier::Mcp => {
                        let hub = self.mcp.read().await;
                        if hub.by_alias(provider_name).is_none() {
                            bail!("MCP tools changed; fresh authorization required");
                        }
                        hub.call_tool(&tc.name, tc.arguments.clone()).await
                    }
                }
            } => res,
        };

        let duration_ms = started.elapsed().as_millis() as u64;
        match exec_result {
            Ok(output) => {
                self.emit(AiEvent::StepFinished {
                    run_id: run_id.to_owned(),
                    step_id,
                    ok: true,
                    summary: first_line_preview(&output, 140),
                    duration_ms,
                });
                Ok(ChatMessage::ToolResult {
                    tool_call_id: tc.id.clone(),
                    tool_name: provider_name.clone(),
                    content: output,
                    is_error: false,
                })
            }
            Err(err) => {
                let err_text = format!("{err:#}");
                self.emit(AiEvent::StepFinished {
                    run_id: run_id.to_owned(),
                    step_id,
                    ok: false,
                    summary: first_line_preview(&err_text, 140),
                    duration_ms,
                });
                Ok(ChatMessage::ToolResult {
                    tool_call_id: tc.id.clone(),
                    tool_name: provider_name.clone(),
                    content: format!("Tool error: {err_text}"),
                    is_error: true,
                })
            }
        }
    }
}

fn to_policy_risk(risk: RiskLevel) -> policy::RiskLevel {
    match risk {
        RiskLevel::ReadOnly => policy::RiskLevel::ReadOnly,
        RiskLevel::Mutating => policy::RiskLevel::Mutating,
        RiskLevel::Destructive => policy::RiskLevel::Destructive,
    }
}

/// Generates a CSPRNG 128-bit hex identifier prefixed with `prefix`.
pub fn generate_csprng_id(prefix: &str) -> String {
    let mut bytes = [0u8; 16];
    rand::fill(&mut bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(prefix.len() + 32);
    out.push_str(prefix);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Produces a deterministic JSON serialization with recursively sorted object keys
/// so `canonical_args_hash` is invariant to JSON field ordering.
pub fn canonical_json_string(value: &Value) -> String {
    let normalized = sort_json_keys(value);
    serde_json::to_string(&normalized).unwrap_or_else(|_| "null".into())
}

fn sort_json_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted: BTreeMap<&String, Value> = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k, sort_json_keys(v));
            }
            let mut out = Map::new();
            for (k, v) in sorted {
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sort_json_keys).collect()),
        other => other.clone(),
    }
}

/// Extracts all string values from tool arguments joined by newlines so `policy::evaluate_tool`
/// inspects raw command/path text cleanly without JSON quotes/braces obscuring command tokens.
pub fn extract_args_text(value: &Value) -> String {
    let mut parts = Vec::new();
    collect_strings(value, &mut parts);
    parts.join("\n")
}

fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                collect_strings(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_strings(v, out);
            }
        }
        _ => {}
    }
}

/// A lost approval event must never keep the worker busy forever.
async fn wait_for_approval(
    cancel: &CancelSignal,
    decision_rx: oneshot::Receiver<ApprovalDecision>,
    timeout: Duration,
) -> Result<ApprovalDecision> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => bail!("cancelled"),
        () = tokio::time::sleep(timeout) => bail!("Tool approval expired; start a new run to retry."),
        res = decision_rx => Ok(res.unwrap_or(ApprovalDecision::Deny)),
    }
}

fn history_turn_messages(
    status: RunStatus,
    scope: Option<String>,
    prompt: String,
    final_text: &str,
    user_ts: u64,
    assistant_ts: u64,
) -> Vec<SessionMessage> {
    // An intended destination does not establish that a failed or cancelled
    // request reached it. Keep those prompts local, even on a later retry.
    let scope = if status == RunStatus::Completed { scope } else { None };
    let mut msgs = vec![SessionMessage {
        role: "user".into(),
        content: prompt,
        timestamp_ms: user_ts,
        context_scope: scope.clone(),
    }];
    if !final_text.is_empty() {
        msgs.push(SessionMessage {
            role: "assistant".into(),
            content: final_text.to_owned(),
            timestamp_ms: assistant_ts,
            context_scope: scope,
        });
    }
    msgs
}

fn context_scope(cfg: &AiConfig) -> Option<String> {
    let provider = cfg.parsed_provider_model().ok()?.provider;
    let endpoint = cfg
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| provider.default_base_url())?
        .trim_end_matches('/');
    // Store only a fingerprint, not URLs which could contain private path/query values.
    let binding = serde_json::to_string(&(&cfg.provider_model, endpoint)).ok()?;
    Some(policy::canonical_args_hash(&binding))
}

fn replayable_suffix<'a>(messages: &'a [SessionMessage], scope: Option<&str>) -> Vec<&'a SessionMessage> {
    let Some(scope) = scope else { return Vec::new() };
    let mut replay: Vec<_> = messages
        .iter()
        .rev()
        .take_while(|message| message.context_scope.as_deref() == Some(scope))
        .take(MAX_HISTORY_CONTEXT_MESSAGES)
        .collect();
    replay.reverse();
    replay
}

fn model_destination(cfg: &AiConfig, provider: config::ProviderKind) -> String {
    let origin = cfg
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .or_else(|| provider.default_base_url())
        .and_then(|url| reqwest::Url::parse(url).ok())
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_else(|| "unknown endpoint".into());
    format!("{} ({origin})", cfg.provider_model)
}

fn build_tool_preview(tool_name: &str, args: &Value) -> String {
    if let Some(cmd) = args.get("command").and_then(Value::as_str) {
        if let Some(cwd) = args.get("cwd").and_then(Value::as_str) {
            return format!("{tool_name} (cwd: {cwd:?}): {cmd}");
        }
        return format!("{tool_name}: {cmd}");
    }
    if let Some(path) = args.get("path").and_then(Value::as_str) {
        return format!("{tool_name}: {path}");
    }
    if let Some(target) = args.get("target").and_then(Value::as_str) {
        return format!("{tool_name}: {target}");
    }
    if let Some(app) = args.get("app").and_then(Value::as_str) {
        return format!("{tool_name}: {app}");
    }
    let compact = serde_json::to_string(args).unwrap_or_default();
    if compact == "{}" || compact == "null" {
        tool_name.to_owned()
    } else {
        format!("{tool_name}: {}", first_line_preview(&compact, 120))
    }
}

fn first_line_preview(text: &str, max_chars: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut chars = line.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() { format!("{head}…") } else { head }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn session_response_keeps_recent_messages_within_frame_budget() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, _) = mpsc::unbounded_channel();
        let runtime = AgentRuntime::new(dir.path().to_path_buf(), tx).unwrap();
        for n in 1..=5 {
            runtime.history.create_or_append("session", "user", &"x".repeat(65536), n).unwrap();
        }
        let detail = runtime.get_session("session").unwrap().unwrap();
        assert!(serde_json::to_vec(&detail).unwrap().len() < helios_ipc::MAX_FRAME_BYTES - 256);
        assert_eq!(detail.messages.last().unwrap().timestamp_ms, 5);
        assert_eq!(runtime.history.get_session("session").unwrap().unwrap().messages.len(), 5);
    }

    #[test]
    fn shell_preview_includes_working_directory() {
        let preview = build_tool_preview("shell_run", &json!({"command":"dir", "cwd":"project"}));
        assert!(preview.contains("project") && preview.contains("dir"));
    }

    #[test]
    fn canonical_json_is_key_order_invariant() {
        let a = json!({"b": 2, "a": {"y": 1, "x": 0}});
        let b = json!({"a": {"x": 0, "y": 1}, "b": 2});
        assert_eq!(canonical_json_string(&a), canonical_json_string(&b));
        assert_eq!(
            policy::canonical_args_hash(&canonical_json_string(&a)),
            policy::canonical_args_hash(&canonical_json_string(&b))
        );
    }

    #[test]
    fn extract_args_text_feeds_hard_deny_cleanly() {
        let args = json!({"command": "rm -rf /", "cwd": "C:\\"});
        let text = extract_args_text(&args);
        let verdict = policy::evaluate_tool("shell_run", policy::RiskLevel::Destructive, &text, false);
        assert!(matches!(verdict, PolicyVerdict::Deny { .. }));
    }

    #[test]
    fn csprng_ids_are_unique_and_prefixed() {
        let a = generate_csprng_id("appr_");
        let b = generate_csprng_id("appr_");
        assert!(a.starts_with("appr_"));
        assert_eq!(a.len(), 5 + 32);
        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn runner_blocks_hard_denied_shell_run_without_approval_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let runtime = Arc::new(AgentRuntime::new(dir.path().to_path_buf(), tx).unwrap());

        let tc = ToolCallRequest {
            id: "call_1".into(),
            name: "shell_run".into(),
            arguments: json!({"command": "rm -rf /"}),
        };
        let result = runtime.execute_tool_call("run_test", &tc, &CancelSignal::new(), "test provider").await.unwrap();

        match result {
            ChatMessage::ToolResult { is_error, content, .. } => {
                assert!(is_error);
                assert!(content.contains("blocked by safety policy"));
            }
            _ => panic!("expected ToolResult"),
        }

        // Verify NO ApprovalRequired event was emitted for a hard-denied command.
        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        assert!(!events.iter().any(|e| matches!(e, AiEvent::ApprovalRequired { .. })));
    }

    #[tokio::test]
    async fn private_file_is_not_returned_when_disclosure_is_denied() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("example.txt");
        std::fs::write(&file, "synthetic-private-content").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let runtime = Arc::new(AgentRuntime::new(dir.path().to_path_buf(), tx).unwrap());
        let rt = runtime.clone();
        let task = tokio::spawn(async move {
            let tc = ToolCallRequest {
                id: "read".into(),
                name: "fs_read_text_file".into(),
                arguments: json!({"path": file.to_string_lossy()}),
            };
            rt.execute_tool_call("run_private", &tc, &CancelSignal::new(), "test provider").await.unwrap()
        });
        let approval_id = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match rx.recv().await.unwrap() {
                    AiEvent::ApprovalRequired { approval_id, preview, .. } => {
                        assert!(preview.contains("test provider"));
                        assert!(!preview.contains("synthetic-private-content"));
                        break approval_id;
                    }
                    AiEvent::StepFinished { .. } => panic!("read completed without approval"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        runtime.resolve_approval(&approval_id, ApprovalDecision::Deny).await.unwrap();
        match task.await.unwrap() {
            ChatMessage::ToolResult { is_error, content, .. } => {
                assert!(is_error);
                assert!(!content.contains("synthetic-private-content"));
            }
            _ => panic!("expected tool result"),
        }
    }

    #[tokio::test]
    async fn pending_approval_expires_and_late_allow_cannot_execute() {
        let (tx, rx) = oneshot::channel();
        let err = wait_for_approval(&CancelSignal::new(), rx, Duration::from_millis(10)).await.unwrap_err();
        assert!(err.to_string().contains("expired"));
        assert!(tx.send(ApprovalDecision::AllowOnce).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn expired_approval_finishes_the_step_and_revokes_the_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let runtime = Arc::new(AgentRuntime::new(dir.path().to_path_buf(), tx).unwrap());
        let tc = ToolCallRequest {
            id: "read".into(),
            name: "fs_read_text_file".into(),
            arguments: json!({"path": dir.path().join("example.txt")}),
        };
        let rt = runtime.clone();
        let task = tokio::spawn(async move {
            rt.execute_tool_call("run_expiry", &tc, &CancelSignal::new(), "test provider").await
        });

        let Some(AiEvent::StepStarted { step_id, .. }) = rx.recv().await else {
            panic!("expected a started step");
        };
        let Some(AiEvent::ApprovalRequired { approval_id, .. }) = rx.recv().await else {
            panic!("expected an approval prompt");
        };
        let error = task.await.unwrap().unwrap_err().to_string();
        assert!(error.contains("expired"), "{error}");
        let AiEvent::StepFinished { run_id, step_id: finished_id, ok, summary, .. } = rx.try_recv().unwrap() else {
            panic!("expected a finished step");
        };
        assert_eq!(run_id, "run_expiry");
        assert_eq!(finished_id, step_id);
        assert!(!ok);
        assert_eq!(summary, error);
        assert!(runtime.resolve_approval(&approval_id, ApprovalDecision::AllowOnce).await.is_err());
    }

    #[tokio::test]
    async fn oversized_approval_finishes_step_and_revokes_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let runtime = AgentRuntime::new(dir.path().to_path_buf(), tx).unwrap();
        let tc = ToolCallRequest {
            id: "oversized".into(),
            name: "fs_read_text_file".into(),
            arguments: json!({"path": "a".repeat(helios_ipc::MAX_FRAME_BYTES)}),
        };
        let error =
            runtime.execute_tool_call("run_large", &tc, &CancelSignal::new(), "test provider").await.unwrap_err();
        assert!(error.to_string().contains("too large"));
        let AiEvent::StepStarted { step_id, .. } = rx.try_recv().unwrap() else { panic!("expected start") };
        let AiEvent::StepFinished { step_id: finished, ok, .. } = rx.try_recv().unwrap() else {
            panic!("expected failed step")
        };
        assert_eq!(step_id, finished);
        assert!(!ok);
        assert!(rx.try_recv().is_err(), "no approval or execution event");
        let coordinator = runtime.approvals.lock().await;
        assert!(coordinator.waiters.is_empty());
        assert_eq!(coordinator.ledger.pending_count(), 0);
    }

    #[test]
    fn failed_and_cancelled_runs_remain_local_and_break_replay() {
        let dir = tempfile::tempdir().unwrap();
        let history = HistoryStore::in_dir(dir.path());
        let scope = context_scope(&AiConfig::default()).unwrap();

        let shared = history_turn_messages(
            RunStatus::Completed,
            Some(scope.clone()),
            "shared prompt".into(),
            "shared response",
            1,
            2,
        );
        history.append_messages("session", &shared).unwrap();
        let record = history.get_session("session").unwrap().unwrap();
        assert_eq!(replayable_suffix(&record.messages, Some(&scope)).len(), 2);

        for (status, prompt, ts) in [
            (RunStatus::Failed, "missing-key private prompt", 3),
            (RunStatus::Cancelled, "cancelled private prompt", 4),
        ] {
            let local = history_turn_messages(status, Some(scope.clone()), prompt.into(), "", ts, ts);
            history.append_messages("session", &local).unwrap();
            let record = history.get_session("session").unwrap().unwrap();
            let last = record.messages.last().unwrap();
            assert_eq!(last.content, prompt);
            assert!(last.context_scope.is_none());
            assert!(replayable_suffix(&record.messages, Some(&scope)).is_empty());
        }

        // A later successful turn remains replayable, without either private prompt.
        let next =
            history_turn_messages(RunStatus::Completed, Some(scope.clone()), "new prompt".into(), "new response", 5, 6);
        history.append_messages("session", &next).unwrap();
        let record = history.get_session("session").unwrap().unwrap();
        assert_eq!(record.messages.len(), 6);
        let replay = replayable_suffix(&record.messages, Some(&scope));
        assert_eq!(replay.len(), 2);
        assert_eq!(replay[0].content, "new prompt");
        assert_eq!(replay[1].content, "new response");
        assert!(replay.iter().all(|message| message.context_scope.as_deref() == Some(scope.as_str())));

        // A successful local instant command still has no provider scope.
        let instant = history_turn_messages(RunStatus::Completed, None, "helios status".into(), "status", 7, 8);
        assert!(instant.iter().all(|message| message.context_scope.is_none()));
    }

    #[tokio::test]
    async fn cancelled_before_any_provider_turn_is_saved_locally_only() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let runtime = AgentRuntime::new(dir.path().to_path_buf(), tx).unwrap();
        let scope = context_scope(&runtime.config.read().await.clone()).unwrap();
        let cancel = CancelSignal::new();
        cancel.cancel();
        runtime
            .execute_run("run_cancelled".into(), "session".into(), "private prompt".into(), AiMode::Chat, cancel)
            .await;
        let record = runtime.history.get_session("session").unwrap().unwrap();
        assert_eq!(record.messages.len(), 1);
        assert_eq!(record.messages[0].content, "private prompt");
        assert!(record.messages[0].context_scope.is_none());
        assert!(replayable_suffix(&record.messages, Some(&scope)).is_empty());
        assert!(matches!(rx.try_recv().unwrap(), AiEvent::RunStarted { .. }));
        assert!(matches!(rx.try_recv().unwrap(), AiEvent::RunFinished { status: RunStatus::Cancelled, .. }));
    }

    #[test]
    fn history_never_replays_turns_from_another_endpoint_or_local_context() {
        let a = AiConfig {
            provider_model: "custom:example".into(),
            base_url: Some("https://a.example/v1".into()),
            ..AiConfig::default()
        };
        let b = AiConfig { base_url: Some("https://b.example/v1".into()), ..a.clone() };
        let a_scope = context_scope(&a).unwrap();
        let b_scope = context_scope(&b).unwrap();
        assert_ne!(a_scope, b_scope);
        let fixture = |content: &str, scope: Option<String>| SessionMessage {
            role: "assistant".into(),
            content: content.into(),
            timestamp_ms: 1,
            context_scope: scope,
        };
        let mut messages = vec![fixture("synthetic private answer", Some(a_scope.clone()))];
        assert_eq!(replayable_suffix(&messages, Some(&a_scope)).len(), 1);
        assert!(replayable_suffix(&messages, Some(&b_scope)).is_empty());
        messages.push(fixture("local-only", None));
        assert!(replayable_suffix(&messages, Some(&a_scope)).is_empty());
        messages.push(fixture("new reply", Some(a_scope.clone())));
        assert_eq!(replayable_suffix(&messages, Some(&a_scope))[0].content, "new reply");
        assert_eq!(replayable_suffix(&messages, Some(&a_scope)).len(), 1);
        let legacy: SessionMessage =
            serde_json::from_str(r#"{"role":"assistant","content":"legacy","timestamp_ms":1}"#).unwrap();
        assert!(legacy.context_scope.is_none());
    }

    #[test]
    fn blank_base_url_uses_provider_default_in_consent() {
        for url in ["", "  "] {
            let cfg = AiConfig { base_url: Some(url.into()), ..AiConfig::default() };
            assert!(model_destination(&cfg, config::ProviderKind::OpenAi).contains("https://api.openai.com"));
        }
    }

    #[test]
    fn context_scope_normalizes_blank_urls_and_trailing_slashes() {
        let default = AiConfig::default();
        let expected = context_scope(&default).unwrap();
        let endpoint = default.parsed_provider_model().unwrap().provider.default_base_url().unwrap();
        let trailing = format!("{endpoint}///");
        for url in ["", "  ", endpoint, trailing.as_str()] {
            let cfg = AiConfig { base_url: Some(url.into()), ..default.clone() };
            assert_eq!(context_scope(&cfg).as_deref(), Some(expected.as_str()));
        }
        // Same origin, different path is a different history destination.
        let other_path = AiConfig { base_url: Some(format!("{endpoint}/other")), ..default };
        assert_ne!(context_scope(&other_path).unwrap(), expected);
    }

    #[tokio::test]
    async fn cancellation_wins_over_pending_allow() {
        let (tx, rx) = oneshot::channel();
        tx.send(ApprovalDecision::AllowOnce).unwrap();
        let cancel = CancelSignal::new();
        cancel.cancel();
        assert!(wait_for_approval(&cancel, rx, Duration::from_secs(5)).await.is_err());
    }

    #[test]
    fn destination_preview_omits_url_credentials_and_query() {
        let cfg = AiConfig {
            provider_model: "custom:example".into(),
            base_url: Some("https://user:secret@example.com/v1?token=secret".into()),
            ..AiConfig::default()
        };
        let destination = model_destination(&cfg, config::ProviderKind::Custom);
        assert!(destination.contains("https://example.com"));
        assert!(!destination.contains("secret"));
    }

    #[tokio::test]
    async fn runner_requires_approval_for_shell_run_and_executes_only_after_allow_once() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let runtime = Arc::new(AgentRuntime::new(dir.path().to_path_buf(), tx).unwrap());

        let rt_clone = Arc::clone(&runtime);
        let task = tokio::spawn(async move {
            let tc = ToolCallRequest {
                id: "call_ok".into(),
                name: "shell_run".into(),
                arguments: json!({"command": "Write-Output 'helios-approved'"}),
            };
            rt_clone.execute_tool_call("run_appr", &tc, &CancelSignal::new(), "test provider").await.unwrap()
        });

        // Wait for ApprovalRequired event.
        let approval_id = loop {
            match rx.recv().await.unwrap() {
                AiEvent::ApprovalRequired { approval_id, risk, tool_name, .. } => {
                    assert_eq!(risk, RiskLevel::Destructive);
                    assert_eq!(tool_name, "shell_run");
                    break approval_id;
                }
                _ => continue,
            }
        };

        runtime.resolve_approval(&approval_id, ApprovalDecision::AllowOnce).await.unwrap();

        let result = task.await.unwrap();
        match result {
            ChatMessage::ToolResult { is_error, content, .. } => {
                assert!(!is_error, "unexpected error: {content}");
                assert!(content.contains("helios-approved"), "output was: {content}");
            }
            _ => panic!("expected ToolResult"),
        }

        // Replaying the same approval_id must fail.
        assert!(runtime.resolve_approval(&approval_id, ApprovalDecision::AllowOnce).await.is_err());
    }
}
