//! Thin async IPC state and on-demand event subscriber for the optional `helios.ai` native plugin.
//!
//! All AI state lives here in a standalone GPUI `Entity<AiState>` (exposed via `AiGlobal`), completely separate from
//! `Store`. When the AI drawer is closed and no run is active, `AiState` holds zero pipe connections, zero background
//! tasks, zero timers, and schedules zero frame ticks (`idle · 0 redraws`).

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use helios_ipc::ai::{
    AI_EVENT_TOPIC, AiConfigView, AiEvent, AiMcpReloadResult, AiMode, AiRequest, AiStartRunResult, AiStatus,
    ApprovalDecision, RiskLevel, RunStatus, StepTier,
};
use helios_ipc::{Call, Frame, Outcome, PROTOCOL_VERSION, Request};
use serde_json::Value;

use crate::plugins::CoreError;

const RPC_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_FINISHED_RUN_CACHE: usize = 16;
const MAX_PENDING_PROMPTS: usize = 8;

struct AiGlobal(Entity<AiState>);
impl Global for AiGlobal {}

/// Initializes the shared `AiState` global with zero startup I/O or background work.
pub fn init(cx: &mut App) {
    if !cx.has_global::<AiGlobal>() {
        let entity = cx.new(|_| AiState::new());
        cx.set_global(AiGlobal(entity));
    }
}

/// Returns the shared `AiState` entity, initializing it lazily if needed.
pub fn entity(cx: &mut App) -> Entity<AiState> {
    init(cx);
    cx.global::<AiGlobal>().0.clone()
}

/// Top-bar pill state derived from `AiState`. `None` renders nothing with zero layout/redraw cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiPillState {
    Running,
    ApprovalNeeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiMessage {
    pub role: MessageRole,
    pub content: String,
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiStep {
    pub run_id: String,
    pub step_id: String,
    pub tier: StepTier,
    pub tool_name: String,
    pub summary: String,
    pub ok: Option<bool>,
    pub duration_ms: Option<u64>,
    pub expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    pub run_id: String,
    pub approval_id: String,
    pub risk: RiskLevel,
    pub tool_name: String,
    pub title: String,
    pub preview: String,
}

struct PipeCommand {
    request: AiRequest,
    reply: tokio::sync::oneshot::Sender<Result<Value, CoreError>>,
}

enum StreamMsg {
    Event(AiEvent),
    Disconnected,
}

struct EventSubscriber {
    cmd_tx: tokio::sync::mpsc::UnboundedSender<PipeCommand>,
    // Dropping this oneshot wakes the background pipe loop immediately so it closes the pipe and exits.
    _stop_tx: tokio::sync::oneshot::Sender<()>,
    _task: Task<()>,
}

/// A failed StartRun reply can mean the server accepted the prompt. Keep all starts gated until a
/// fresh, authoritative status snapshot settles the uncertainty, not a pre-failure response.
#[derive(Default)]
struct StatusRefresh {
    generation: u64,
    in_flight: Option<u64>,
    requested_again: bool,
    reconciling_start: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum RefreshAction {
    Ignore,
    Retry,
    Apply,
}

impl StatusRefresh {
    fn begin(&mut self) -> Option<u64> {
        if self.in_flight.is_some() {
            // Fold a burst of refreshes into one newer snapshot without applying the stale one.
            self.requested_again = true;
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.in_flight = Some(self.generation);
        self.in_flight
    }

    fn invalidate(&mut self) {
        self.in_flight = None;
        self.requested_again = false;
    }

    fn require_reconciliation(&mut self) {
        self.invalidate();
        self.reconciling_start = true;
    }

    fn finish(&mut self, generation: u64, status: Option<&AiStatus>) -> RefreshAction {
        if self.in_flight != Some(generation) {
            return RefreshAction::Ignore;
        }
        self.in_flight = None;
        if std::mem::take(&mut self.requested_again) {
            return RefreshAction::Retry;
        }
        // A running worker's real status includes the provider/model. Core can synthesize
        // a running status with no active run and no provider when the worker query failed;
        // that is not evidence that the worker is idle.
        if status.is_some_and(|s| {
            !s.enabled || s.safe_mode || !s.running || (s.provider_model.is_some() && s.error.is_none())
        }) {
            self.reconciling_start = false;
        }
        RefreshAction::Apply
    }
}

/// Standalone UI state for the Helios AI drawer and top-bar status pill.
pub struct AiState {
    pub open: bool,
    pub status: Option<AiStatus>,
    pub config: Option<AiConfigView>,
    pub mode: AiMode,
    pub active_run_id: Option<String>,
    starting: bool,
    status_refresh: StatusRefresh,
    pub session_id: Option<String>,
    pub messages: Vec<UiMessage>,
    pub steps: Vec<UiStep>,
    pub pending_approval: Option<PendingApproval>,
    pub last_error: Option<String>,
    pub settings_open: bool,
    pub status_message: Option<String>,
    pub core_unavailable: bool,
    pub busy: bool,
    pub pending_prompts: VecDeque<String>,
    finished_runs: VecDeque<String>,
    subscriber: Option<EventSubscriber>,
    subscriber_gen: u64,
}

impl Default for AiState {
    fn default() -> Self {
        Self::new()
    }
}

impl AiState {
    pub fn new() -> Self {
        Self {
            open: false,
            status: None,
            config: None,
            mode: AiMode::Auto,
            active_run_id: None,
            starting: false,
            status_refresh: StatusRefresh::default(),
            session_id: None,
            messages: Vec::new(),
            steps: Vec::new(),
            pending_approval: None,
            last_error: None,
            settings_open: false,
            status_message: None,
            core_unavailable: false,
            busy: false,
            pending_prompts: VecDeque::new(),
            finished_runs: VecDeque::new(),
            subscriber: None,
            subscriber_gen: 0,
        }
    }

    /// True while the AI drawer is visible, a run is executing, or a consent card is awaiting a decision.
    pub fn is_active_or_open(&self) -> bool {
        self.open || self.starting || self.active_run_id.is_some() || self.pending_approval.is_some()
    }

    /// Always `false` when closed and idle; `AiState` never schedules continuous animation ticks or timers.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn needs_frame_ticks(&self) -> bool {
        false
    }

    /// True only while an on-demand `ai.event` pipe subscriber is active.
    pub fn has_background_subscription(&self) -> bool {
        self.subscriber.is_some()
    }

    /// Whether the plugin is currently reported enabled and not blocked by Safe Mode.
    pub fn is_enabled(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.enabled && !s.safe_mode)
    }

    /// Whether an active `ai.event` pipe subscription should be held open right now.
    pub fn should_subscribe(&self) -> bool {
        self.is_active_or_open()
            && (self.starting || self.active_run_id.is_some() || self.pending_approval.is_some() || self.is_enabled())
    }

    /// State for the optional top-bar status pill. `None` when idle or disabled.
    pub fn pill_state(&self) -> Option<AiPillState> {
        if self.pending_approval.is_some() {
            Some(AiPillState::ApprovalNeeded)
        } else if self.active_run_id.is_some() {
            Some(AiPillState::Running)
        } else {
            None
        }
    }

    /// Extracts the provider prefix from a `provider:model` string (e.g. `"openai:gpt-4.1-mini"` -> `"openai"`).
    pub fn provider_from_model(provider_model: &str) -> String {
        let trimmed = provider_model.trim();
        let provider = trimmed.split_once(':').map_or(trimmed, |(p, _)| p).trim().to_ascii_lowercase();
        if provider.is_empty() { "openai".into() } else { provider }
    }

    /// Pure state transition for incoming [`AiEvent`]s. Returns `true` if any visible state changed.
    pub fn apply_event(&mut self, event: AiEvent) -> bool {
        match event {
            AiEvent::RunStarted { run_id, session_id } => {
                self.active_run_id = Some(run_id.clone());
                self.session_id = Some(session_id);
                self.pending_approval = None;
                self.last_error = None;
                let has_msg = self
                    .messages
                    .iter()
                    .rev()
                    .any(|m| m.role == MessageRole::Assistant && m.run_id.as_deref() == Some(run_id.as_str()));
                if !has_msg {
                    self.messages.push(UiMessage {
                        role: MessageRole::Assistant,
                        content: String::new(),
                        run_id: Some(run_id),
                    });
                }
                true
            }
            AiEvent::TokenDelta { run_id, text } => {
                if text.is_empty() {
                    return false;
                }
                if let Some(msg) = self
                    .messages
                    .iter_mut()
                    .rev()
                    .find(|m| m.role == MessageRole::Assistant && m.run_id.as_deref() == Some(run_id.as_str()))
                {
                    msg.content.push_str(&text);
                } else {
                    self.messages.push(UiMessage { role: MessageRole::Assistant, content: text, run_id: Some(run_id) });
                }
                true
            }
            AiEvent::StepStarted { run_id, step_id, tier, tool_name, summary } => {
                if let Some(existing) = self.steps.iter_mut().find(|s| s.step_id == step_id && s.run_id == run_id) {
                    existing.tier = tier;
                    existing.tool_name = tool_name;
                    existing.summary = summary;
                } else {
                    self.steps.push(UiStep {
                        run_id,
                        step_id,
                        tier,
                        tool_name,
                        summary,
                        ok: None,
                        duration_ms: None,
                        expanded: false,
                    });
                }
                true
            }
            AiEvent::StepFinished { run_id, step_id, ok, summary, duration_ms } => {
                if let Some(existing) = self.steps.iter_mut().find(|s| s.step_id == step_id && s.run_id == run_id) {
                    existing.ok = Some(ok);
                    existing.duration_ms = Some(duration_ms);
                    if !summary.is_empty() {
                        existing.summary = summary;
                    }
                } else {
                    self.steps.push(UiStep {
                        run_id,
                        step_id,
                        tier: StepTier::Native,
                        tool_name: "step".into(),
                        summary,
                        ok: Some(ok),
                        duration_ms: Some(duration_ms),
                        expanded: false,
                    });
                }
                true
            }
            AiEvent::ApprovalRequired { run_id, approval_id, risk, tool_name, title, preview } => {
                self.active_run_id = Some(run_id.clone());
                self.pending_approval = Some(PendingApproval { run_id, approval_id, risk, tool_name, title, preview });
                true
            }
            AiEvent::RunFinished { run_id, status, final_text, error } => {
                self.record_finished_run(&run_id);
                if self.active_run_id.as_deref() == Some(run_id.as_str()) {
                    self.active_run_id = None;
                }
                if self.pending_approval.as_ref().is_some_and(|p| p.run_id == run_id) {
                    self.pending_approval = None;
                }
                if let Some(msg) = self
                    .messages
                    .iter_mut()
                    .rev()
                    .find(|m| m.role == MessageRole::Assistant && m.run_id.as_deref() == Some(run_id.as_str()))
                {
                    if msg.content.is_empty() {
                        if !final_text.is_empty() {
                            msg.content = final_text;
                        } else if status == RunStatus::Cancelled {
                            msg.content = "Cancelled.".into();
                        }
                    }
                } else if !final_text.is_empty() {
                    self.messages.push(UiMessage {
                        role: MessageRole::Assistant,
                        content: final_text,
                        run_id: Some(run_id.clone()),
                    });
                } else if status == RunStatus::Cancelled {
                    self.messages.push(UiMessage {
                        role: MessageRole::Assistant,
                        content: "Cancelled.".into(),
                        run_id: Some(run_id.clone()),
                    });
                }
                // Remove empty placeholder assistant bubble on failure so the error banner stands cleanly alone.
                if status == RunStatus::Failed {
                    self.messages.retain(|m| {
                        !(m.role == MessageRole::Assistant
                            && m.run_id.as_deref() == Some(run_id.as_str())
                            && m.content.is_empty())
                    });
                    self.last_error = error.or_else(|| Some("Helios AI run failed.".into()));
                } else if let Some(err) = error {
                    self.last_error = Some(err);
                }
                true
            }
        }
    }

    fn record_finished_run(&mut self, run_id: &str) {
        if self.finished_runs.len() >= MAX_FINISHED_RUN_CACHE {
            self.finished_runs.pop_front();
        }
        self.finished_runs.push_back(run_id.to_owned());
    }

    /// Toggles the AI drawer open/closed.
    pub fn toggle_open(&mut self, cx: &mut Context<Self>) {
        let next = !self.open;
        self.set_open(next, cx);
    }

    /// Opens or closes the AI drawer. Drops the background event subscriber immediately when closed & idle.
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.open == open {
            if open {
                self.refresh_status(cx);
            }
            return;
        }
        self.open = open;
        if open {
            self.status_message = None;
            self.refresh_status(cx);
            self.sync_subscription(cx);
        } else {
            self.settings_open = false;
            self.status_message = None;
            self.pending_prompts.clear();
            self.sync_subscription(cx);
        }
        cx.notify();
    }

    /// Escape key behavior: closes settings first, stops an active run second, or closes the drawer.
    pub fn handle_escape(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.toggle_settings(cx);
        } else if self.active_run_id.is_some() {
            self.stop_run(cx);
        } else if self.open {
            self.set_open(false, cx);
        }
    }

    /// Opens the drawer and immediately submits `prompt` (or retains it until AI can start).
    pub fn open_and_ask(&mut self, prompt: String, cx: &mut Context<Self>) {
        let prompt = prompt.trim().to_owned();
        self.open = true;
        self.settings_open = false;
        self.last_error = None;
        self.status_message = None;
        if prompt.is_empty() {
            self.refresh_status(cx);
            self.sync_subscription(cx);
            cx.notify();
            return;
        }
        if !self.enqueue_pending_prompt(prompt) {
            cx.notify();
            return;
        }
        if self.is_enabled() || self.reconciling_start() {
            self.start_pending_prompt(cx);
        } else {
            self.refresh_status(cx);
        }
        cx.notify();
    }

    pub fn cycle_mode(&mut self, cx: &mut Context<Self>) {
        self.mode = match self.mode {
            AiMode::Auto => AiMode::Chat,
            AiMode::Chat => AiMode::Act,
            AiMode::Act => AiMode::Auto,
        };
        cx.notify();
    }

    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = !self.settings_open;
        self.status_message = None;
        if self.settings_open && self.config.is_none() && self.is_enabled() {
            self.refresh_config(cx);
        } else if !self.settings_open {
            self.start_pending_prompt(cx);
        }
        cx.notify();
    }

    pub fn toggle_step(&mut self, step_id: &str, cx: &mut Context<Self>) {
        if let Some(step) = self.steps.iter_mut().find(|s| s.step_id == step_id) {
            step.expanded = !step.expanded;
            cx.notify();
        }
    }

    /// Queries `helios-core` for current `helios.ai` status on a background task.
    pub fn refresh_status(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.status_refresh.begin() else { return };
        // Reconnect and subscribe before the reconciliation query so a short remote run
        // can finish without losing its event after the connection failed.
        if self.open && self.reconciling_start() {
            self.ensure_subscriber(cx);
        }
        let req = self.send_request(AiRequest::GetStatus, cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = req.await.and_then(|value| {
                serde_json::from_value::<AiStatus>(value)
                    .map_err(|err| CoreError::Refused(format!("Invalid AI status response: {err}")))
            });
            let _ = this.update(cx, |this, cx| {
                match this.status_refresh.finish(generation, result.as_ref().ok()) {
                    RefreshAction::Ignore => return,
                    RefreshAction::Retry => return this.refresh_status(cx),
                    RefreshAction::Apply => {}
                }
                match result {
                    Ok(mut status) => {
                        let enabled = status.enabled && !status.safe_mode;
                        this.observe_status_run(&mut status);
                        this.core_unavailable = false;
                        if this.reconciling_start() {
                            this.last_error = status.error.clone().or_else(|| {
                                Some("Could not verify the previous AI run. Retry status before sending.".into())
                            });
                        }
                        this.status = Some(status);
                        if enabled {
                            this.sync_subscription(cx);
                            if this.config.is_none() {
                                this.refresh_config(cx);
                            }
                            if !this.reconciling_start() {
                                this.start_pending_prompt(cx);
                            }
                        } else {
                            this.config = None;
                            this.sync_subscription(cx);
                        }
                    }
                    Err(CoreError::Unavailable) => {
                        this.core_unavailable = true;
                        this.status = None;
                        this.config = None;
                        this.sync_subscription(cx);
                    }
                    Err(CoreError::Refused(msg)) => {
                        this.core_unavailable = false;
                        this.last_error = Some(msg);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_config(&mut self, cx: &mut Context<Self>) {
        let req = self.send_request(AiRequest::GetConfig, cx);
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(value) = result
                    && let Ok(cfg) = serde_json::from_value::<AiConfigView>(value)
                {
                    this.config = Some(cfg);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.last_error = None;
        self.status_message = None;
        cx.notify();
        let req = self.send_request(AiRequest::SetEnabled { enabled }, cx);
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(value) => match serde_json::from_value::<AiStatus>(value) {
                        Ok(mut status) => {
                            // SetEnabled returned the new state. A preceding GetStatus must not undo it.
                            this.status_refresh.invalidate();
                            let now_enabled = status.enabled && !status.safe_mode;
                            if now_enabled {
                                this.observe_status_run(&mut status);
                            }
                            this.core_unavailable = false;
                            this.status = Some(status);
                            if now_enabled {
                                this.sync_subscription(cx);
                                this.refresh_config(cx);
                                this.start_pending_prompt(cx);
                            } else {
                                this.active_run_id = None;
                                this.pending_approval = None;
                                this.config = None;
                                this.settings_open = false;
                                this.sync_subscription(cx);
                            }
                        }
                        Err(err) => {
                            this.last_error = Some(format!("Invalid AI status response: {err}"));
                        }
                    },
                    Err(CoreError::Unavailable) => {
                        this.core_unavailable = true;
                        this.last_error = Some("Helios Core is not running (open the Helios hub to start it).".into());
                    }
                    Err(CoreError::Refused(msg)) => {
                        this.last_error = Some(msg);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn observe_status_run(&mut self, status: &mut AiStatus) {
        status.active_run_id = status.active_run_id.take().filter(|id| !self.finished_runs.contains(id));
        if self.active_run_id.is_none() {
            self.active_run_id = status.active_run_id.clone();
        }
    }

    /// The user explicitly submitted each Quick Access prompt. Preserve their order and bound the queue.
    fn enqueue_pending_prompt(&mut self, prompt: String) -> bool {
        if self.pending_prompts.len() >= MAX_PENDING_PROMPTS {
            self.last_error = Some("Prompt queue full. Wait for a queued prompt to start, then try again.".into());
            return false;
        }
        self.pending_prompts.push_back(prompt);
        true
    }

    /// Retain the oldest queued Quick Access prompt until the local start handshake accepts it.
    fn try_pending_prompt(&mut self, submit: impl FnOnce(&mut Self, String) -> bool) {
        // Do not dispatch behind closed/hidden chat or during an enable/disable or settings change.
        if self.open
            && !self.settings_open
            && !self.busy
            && self.can_start_run()
            && let Some(prompt) = self.pending_prompts.front().cloned()
            && submit(self, prompt)
        {
            self.pending_prompts.pop_front();
        }
    }

    fn start_pending_prompt(&mut self, cx: &mut Context<Self>) {
        if self.reconciling_start() {
            if self.open && !self.refreshing_status() {
                self.refresh_status(cx);
            }
            return;
        }
        self.try_pending_prompt(|state, prompt| state.start_run(prompt, cx));
    }

    pub fn reconciling_start(&self) -> bool {
        self.status_refresh.reconciling_start
    }

    pub fn refreshing_status(&self) -> bool {
        self.status_refresh.in_flight.is_some()
    }

    /// No new start during an in-flight handshake, uncertain remote run, settings transition, or active run.
    pub fn can_start_run(&self) -> bool {
        self.is_enabled() && !self.starting && !self.busy && !self.reconciling_start() && self.active_run_id.is_none()
    }

    /// Returns whether the prompt was accepted locally so callers do not discard an unsent draft.
    pub fn start_run(&mut self, prompt: String, cx: &mut Context<Self>) -> bool {
        let prompt = prompt.trim().to_owned();
        if prompt.is_empty() || !self.can_start_run() {
            return false;
        }
        self.last_error = None;
        self.status_message = None;
        self.pending_approval = None;
        self.messages.push(UiMessage { role: MessageRole::User, content: prompt.clone(), run_id: None });

        self.starting = true;
        // Ensure the event stream is connected and subscribed BEFORE StartRun is dispatched so even
        // sub-5 ms Tier-0 instant commands never miss an event.
        self.ensure_subscriber(cx);
        let req =
            self.send_request(AiRequest::StartRun { session_id: self.session_id.clone(), prompt, mode: self.mode }, cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                this.starting = false;
                let start_confirmed = match result {
                    Ok(value) => match serde_json::from_value::<AiStartRunResult>(value) {
                        Ok(started) => {
                            this.session_id = Some(started.session_id);
                            if !this.finished_runs.iter().any(|id| id == &started.run_id) {
                                this.active_run_id = Some(started.run_id);
                            }
                            true
                        }
                        Err(err) => {
                            this.last_error = Some(format!("Invalid StartRun response: {err}"));
                            false
                        }
                    },
                    Err(CoreError::Unavailable) => {
                        this.core_unavailable = true;
                        this.last_error = Some("Helios Core is not running.".into());
                        false
                    }
                    Err(CoreError::Refused(msg)) => {
                        this.last_error = Some(msg);
                        false
                    }
                };
                // A failed reply can leave an accepted remote run whose events have not arrived.
                // Invalidate all pre-failure status replies before any local submission can resume.
                if !start_confirmed {
                    this.status_refresh.require_reconciliation();
                }
                this.sync_subscription(cx);
                // A successful run can finish on the event stream before its StartRun reply.
                if start_confirmed {
                    this.start_pending_prompt(cx);
                } else if this.open {
                    this.refresh_status(cx);
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    pub fn stop_run(&mut self, cx: &mut Context<Self>) {
        let Some(run_id) = self.active_run_id.clone() else { return };
        let req = self.send_request(AiRequest::StopRun { run_id }, cx);
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.last_error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // A rendered card may outlive its approval: events can replace the pending
    // approval before the click callback executes. Never consume a different card.
    fn take_rendered_approval(&mut self, run_id: &str, approval_id: &str) -> Option<PendingApproval> {
        if self.active_run_id.as_deref() != Some(run_id)
            || !self.pending_approval.as_ref().is_some_and(|p| p.run_id == run_id && p.approval_id == approval_id)
        {
            return None;
        }
        self.pending_approval.take()
    }

    pub fn resolve_approval(
        &mut self,
        run_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        let Some(approval) = self.take_rendered_approval(run_id, approval_id) else { return };
        cx.notify();
        let req =
            self.send_request(AiRequest::ResolveApproval { approval_id: approval.approval_id.clone(), decision }, cx);
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = result {
                    if this.pending_approval.is_none() && this.active_run_id.as_ref() == Some(&approval.run_id) {
                        this.pending_approval = Some(approval);
                    }
                    this.last_error = Some(format!("Approval failed: {err}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn update_config(&mut self, provider_model: String, base_url: String, cx: &mut Context<Self>) {
        let provider_model = provider_model.trim().to_owned();
        if provider_model.is_empty() {
            self.last_error = Some("Model must be in provider:model form (e.g. openai:gpt-4.1-mini).".into());
            cx.notify();
            return;
        }
        let base_url = base_url.trim().to_owned();
        self.busy = true;
        self.last_error = None;
        self.status_message = None;
        cx.notify();

        let req = self.send_request(
            AiRequest::UpdateConfig { provider_model: Some(provider_model), base_url: Some(base_url) },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(value) => match serde_json::from_value::<AiConfigView>(value) {
                        Ok(cfg) => {
                            if let Some(status) = this.status.as_mut() {
                                status.provider_model = Some(cfg.provider_model.clone());
                            }
                            this.config = Some(cfg);
                            this.status_message = Some("Model settings saved.".into());
                        }
                        Err(err) => this.last_error = Some(format!("Invalid config response: {err}")),
                    },
                    Err(err) => this.last_error = Some(err.to_string()),
                }
                this.start_pending_prompt(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Sends a provider API key directly to `helios-core` (for Windows Credential Manager) without persisting or
    /// logging the raw key in the shell.
    pub fn set_api_key(&mut self, provider: String, key: String, cx: &mut Context<Self>) {
        let provider = provider.trim().to_ascii_lowercase();
        let trimmed = key.trim().to_owned();
        drop(key);
        if provider.is_empty() || trimmed.is_empty() {
            self.last_error = Some("Enter an API key first.".into());
            cx.notify();
            return;
        }
        self.busy = true;
        self.last_error = None;
        self.status_message = None;
        cx.notify();

        let provider_label = provider.clone();
        let req = self.send_request(AiRequest::SetApiKey { provider, key: trimmed }, cx);
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(_) => {
                        this.status_message =
                            Some(format!("API key saved for {provider_label} in Windows Credential Manager."));
                        this.refresh_config(cx);
                    }
                    Err(err) => this.last_error = Some(err.to_string()),
                }
                this.start_pending_prompt(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn clear_api_key(&mut self, provider: String, cx: &mut Context<Self>) {
        let provider = provider.trim().to_ascii_lowercase();
        if provider.is_empty() {
            return;
        }
        self.busy = true;
        self.last_error = None;
        self.status_message = None;
        cx.notify();

        let provider_label = provider.clone();
        let req = self.send_request(AiRequest::ClearApiKey { provider }, cx);
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(_) => {
                        this.status_message = Some(format!("API key cleared for {provider_label}."));
                        this.refresh_config(cx);
                    }
                    Err(err) => this.last_error = Some(err.to_string()),
                }
                this.start_pending_prompt(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn reload_mcp(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.last_error = None;
        self.status_message = None;
        cx.notify();

        let req = self.send_request(AiRequest::ReloadMcp, cx);
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(value) => match serde_json::from_value::<AiMcpReloadResult>(value) {
                        Ok(reloaded) => {
                            if let Some(status) = this.status.as_mut() {
                                status.mcp_servers = reloaded.server_count;
                            }
                            if let Some(cfg) = this.config.as_mut() {
                                cfg.mcp_server_count = reloaded.server_count;
                            }
                            let mut note = format!(
                                "MCP reloaded: {} server{}, {} tool{}.",
                                reloaded.server_count,
                                if reloaded.server_count == 1 { "" } else { "s" },
                                reloaded.tool_count,
                                if reloaded.tool_count == 1 { "" } else { "s" },
                            );
                            if let Some(warn) = reloaded.warnings.first() {
                                note.push_str(&format!(" Warning: {warn}"));
                            }
                            this.status_message = Some(note);
                        }
                        Err(err) => this.last_error = Some(format!("Invalid MCP reload response: {err}")),
                    },
                    Err(err) => this.last_error = Some(err.to_string()),
                }
                this.start_pending_prompt(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn clear_history(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.last_error = None;
        self.status_message = None;
        cx.notify();

        let req = self.send_request(AiRequest::ClearHistory, cx);
        cx.spawn(async move |this, cx| {
            let result = req.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(_) => {
                        this.messages.clear();
                        this.steps.clear();
                        this.session_id = None;
                        this.status_message = Some("Conversation history cleared.".into());
                    }
                    Err(err) => this.last_error = Some(err.to_string()),
                }
                this.start_pending_prompt(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens `mcp.json` (or `%LOCALAPPDATA%\Helios\ai\` if `mcp.json` does not yet exist) on a background task.
    pub fn open_mcp_config(&mut self, cx: &mut Context<Self>) {
        let configured = self.config.as_ref().map(|c| PathBuf::from(&c.mcp_config_path));
        let task = cx.background_spawn(async move {
            let mcp_path = configured.unwrap_or_else(default_mcp_path);
            let target = if mcp_path.is_file() {
                mcp_path
            } else {
                let dir = mcp_path.parent().map(PathBuf::from).unwrap_or_else(default_ai_dir);
                let _ = std::fs::create_dir_all(&dir);
                dir
            };
            crate::win32::shell_open(&target, None, None, None)
        });
        cx.spawn(async move |this, cx| {
            if let Err(err) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.last_error = Some(format!("Could not open MCP configuration: {err}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Synchronizes the background `ai.event` pipe subscriber with current open/active/enabled state.
    /// Drops the subscriber immediately when closed and idle.
    fn sync_subscription(&mut self, cx: &mut Context<Self>) {
        if self.should_subscribe() {
            self.ensure_subscriber(cx);
        } else {
            self.drop_subscriber();
        }
    }

    fn drop_subscriber(&mut self) {
        self.subscriber = None;
    }

    fn ensure_subscriber(&mut self, cx: &mut Context<Self>) {
        if self.has_background_subscription() {
            return;
        }
        self.subscriber_gen += 1;
        let generation = self.subscriber_gen;
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<PipeCommand>();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let (ev_tx, mut ev_rx) = unbounded::<StreamMsg>();

        cx.background_spawn(async move {
            run_pipe_session(cmd_rx, ev_tx, stop_rx);
        })
        .detach();

        let task = cx.spawn(async move |this, cx| {
            while let Some(msg) = ev_rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    if this.subscriber_gen != generation {
                        return;
                    }
                    match msg {
                        StreamMsg::Event(ev) => {
                            let active_finished = matches!(
                                &ev,
                                AiEvent::RunFinished { run_id, .. }
                                    if this.active_run_id.as_deref() == Some(run_id.as_str())
                            );
                            if this.apply_event(ev) {
                                if active_finished {
                                    this.start_pending_prompt(cx);
                                }
                                this.sync_subscription(cx);
                                cx.notify();
                            }
                        }
                        StreamMsg::Disconnected => {
                            this.subscriber = None;
                            if this.active_run_id.take().is_some() {
                                this.pending_approval = None;
                                this.last_error = Some("Lost connection to Helios Core.".into());
                                // A disconnected stream is not proof that the remote run finished.
                                this.status_refresh.require_reconciliation();
                                if this.open && !this.starting {
                                    this.refresh_status(cx);
                                }
                            }
                            cx.notify();
                        }
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        self.subscriber = Some(EventSubscriber { cmd_tx, _stop_tx: stop_tx, _task: task });
    }

    /// Dispatches an `AiRequest` through the active subscriber pipe if connected, otherwise via a short-lived
    /// background pipe call so closed/disabled states hold zero persistent connections.
    fn send_request(&mut self, request: AiRequest, cx: &mut Context<Self>) -> Task<Result<Value, CoreError>> {
        if let Some(sub) = &self.subscriber {
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            if sub.cmd_tx.send(PipeCommand { request: request.clone(), reply: reply_tx }).is_ok() {
                return cx.background_spawn(async move { reply_rx.await.unwrap_or(Err(CoreError::Unavailable)) });
            }
            self.subscriber = None;
        }
        cx.background_spawn(async move { call_ai_once(request) })
    }
}

fn default_ai_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Helios").join("ai")
}

fn default_mcp_path() -> PathBuf {
    default_ai_dir().join("mcp.json")
}

fn retry_delay(code: Option<i32>, attempt: usize) -> Option<Duration> {
    const FILE_NOT_FOUND: i32 = 2;
    const PIPE_BUSY: i32 = 231;
    let delays: &[u64] = match code? {
        FILE_NOT_FOUND => &[25, 50, 100, 200],
        PIPE_BUSY => &[25, 50, 100, 200, 250, 250, 250],
        _ => return None,
    };
    delays.get(attempt).copied().map(Duration::from_millis)
}

#[cfg(windows)]
async fn connect_core_pipe() -> Result<tokio::net::windows::named_pipe::NamedPipeClient, CoreError> {
    let sid = crate::win32::current_user_sid().map_err(|_| CoreError::Unavailable)?;
    let name = format!(r"\\.\pipe\helios-core-{sid}");
    let mut tries = 0;
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(&name) {
            Ok(client) => return Ok(client),
            Err(error) => {
                let wait = retry_delay(error.raw_os_error(), tries).ok_or(CoreError::Unavailable)?;
                tries += 1;
                tokio::time::sleep(wait).await;
            }
        }
    }
}

#[cfg(windows)]
fn call_ai_once(request: AiRequest) -> Result<Value, CoreError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| CoreError::Refused(error.to_string()))?;
    runtime.block_on(async move {
        let mut client = connect_core_pipe().await?;
        let hello = Call::Hello { protocol: PROTOCOL_VERSION, client: "helios-desktop-ai".into() };
        let rpc_timeout = if matches!(request, AiRequest::ReloadMcp) { Duration::from_secs(30) } else { RPC_TIMEOUT };
        let call = Call::Ai { request };
        for (index, call) in [hello, call].into_iter().enumerate() {
            let id = index as u64 + 1;
            let timeout = if index == 0 { HANDSHAKE_TIMEOUT } else { rpc_timeout };
            let deadline = tokio::time::Instant::now() + timeout;
            let frame = Frame::Request(Request { id, timeout_ms: Some(timeout.as_millis() as u32), call });
            tokio::time::timeout_at(deadline, helios_ipc::write_frame(&mut client, &frame))
                .await
                .map_err(|_| CoreError::Refused("Helios Core did not accept the request".into()))?
                .map_err(|_| CoreError::Unavailable)?;
            let value = loop {
                let incoming = tokio::time::timeout_at(deadline, helios_ipc::read_frame(&mut client))
                    .await
                    .map_err(|_| CoreError::Refused("Helios Core did not answer".into()))?
                    .map_err(|_| CoreError::Unavailable)?
                    .ok_or(CoreError::Unavailable)?
                    .map_err(|error| CoreError::Refused(error.to_string()))?;
                match incoming {
                    Frame::Response(response) if response.id == id => match response.outcome {
                        Outcome::Ok(value) => break Ok(value),
                        Outcome::Error(error) => break Err(CoreError::Refused(error.message)),
                    },
                    _ => {}
                }
            }?;
            if index == 1 {
                return Ok(value);
            }
        }
        Err(CoreError::Unavailable)
    })
}

#[cfg(not(windows))]
fn call_ai_once(_request: AiRequest) -> Result<Value, CoreError> {
    Err(CoreError::Unavailable)
}

/// Holds a single named-pipe connection subscribed to `ai.event` while active/open, multiplexing both incoming
/// `AiEvent` frames and outgoing `Call::Ai` commands. Exits cleanly as soon as `stop_rx` fires or `cmd_rx` closes.
#[cfg(windows)]
fn run_pipe_session(
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<PipeCommand>,
    ev_tx: UnboundedSender<StreamMsg>,
    mut stop_rx: tokio::sync::oneshot::Receiver<()>,
) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        let _ = ev_tx.unbounded_send(StreamMsg::Disconnected);
        return;
    };
    runtime.block_on(async move {
        let client = tokio::select! {
            _ = &mut stop_rx => return,
            connected = connect_core_pipe() => match connected {
                Ok(client) => client,
                Err(_) => {
                    drain_commands_with_error(&mut cmd_rx, CoreError::Unavailable);
                    let _ = ev_tx.unbounded_send(StreamMsg::Disconnected);
                    return;
                }
            }
        };
        let (mut reader, mut writer) = tokio::io::split(client);

        // 1. Hello + Subscribe before dispatching any queued StartRun so no events are ever missed.
        let handshake_calls = [
            Call::Hello { protocol: PROTOCOL_VERSION, client: "helios-desktop-ai".into() },
            Call::Subscribe { topics: vec![AI_EVENT_TOPIC.into()] },
        ];
        for (idx, call) in handshake_calls.into_iter().enumerate() {
            let id = idx as u64 + 1;
            let frame = Frame::Request(Request { id, timeout_ms: Some(HANDSHAKE_TIMEOUT.as_millis() as u32), call });
            let deadline = tokio::time::Instant::now() + HANDSHAKE_TIMEOUT;
            let ok = tokio::select! {
                _ = &mut stop_rx => return,
                res = tokio::time::timeout_at(deadline, helios_ipc::write_frame(&mut writer, &frame)) => {
                    matches!(res, Ok(Ok(())))
                }
            };
            if !ok {
                drain_commands_with_error(&mut cmd_rx, CoreError::Unavailable);
                let _ = ev_tx.unbounded_send(StreamMsg::Disconnected);
                return;
            }
            let ack = loop {
                let incoming = tokio::select! {
                    _ = &mut stop_rx => return,
                    res = tokio::time::timeout_at(deadline, helios_ipc::read_frame(&mut reader)) => res,
                };
                match incoming {
                    Ok(Ok(Some(Ok(Frame::Response(resp))))) if resp.id == id => {
                        break matches!(resp.outcome, Outcome::Ok(_));
                    }
                    Ok(Ok(Some(Ok(Frame::Event(ev))))) if ev.topic == AI_EVENT_TOPIC => {
                        if let Ok(parsed) = serde_json::from_value::<AiEvent>(ev.payload) {
                            let _ = ev_tx.unbounded_send(StreamMsg::Event(parsed));
                        }
                    }
                    Ok(Ok(Some(Ok(_)))) => {}
                    _ => break false,
                }
            };
            if !ack {
                drain_commands_with_error(&mut cmd_rx, CoreError::Unavailable);
                let _ = ev_tx.unbounded_send(StreamMsg::Disconnected);
                return;
            }
        }

        // 2. Main event + RPC loop.
        let mut next_id: u64 = 10;
        let mut pending: HashMap<u64, tokio::sync::oneshot::Sender<Result<Value, CoreError>>> = HashMap::new();

        // Keep partially consumed frames alive across outbound commands.
        let mut read = Box::pin(helios_ipc::read_frame(&mut reader));
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else { break };
                    let id = next_id;
                    next_id += 1;
                    let frame = Frame::Request(Request {
                        id,
                        timeout_ms: Some(if matches!(cmd.request, AiRequest::ReloadMcp) { 30_000 } else { RPC_TIMEOUT.as_millis() as u32 }),
                        call: Call::Ai { request: cmd.request },
                    });
                    if helios_ipc::write_frame(&mut writer, &frame).await.is_err() {
                        let _ = cmd.reply.send(Err(CoreError::Unavailable));
                        break;
                    }
                    pending.insert(id, cmd.reply);
                }
                incoming = &mut read => {
                    drop(read);
                    read = Box::pin(helios_ipc::read_frame(&mut reader));
                    match incoming {
                        Ok(Some(Ok(Frame::Event(ev)))) if ev.topic == AI_EVENT_TOPIC => {
                            if let Ok(parsed) = serde_json::from_value::<AiEvent>(ev.payload) {
                                let _ = ev_tx.unbounded_send(StreamMsg::Event(parsed));
                            }
                        }
                        Ok(Some(Ok(Frame::Response(resp)))) => {
                            if let Some(reply) = pending.remove(&resp.id) {
                                let outcome = match resp.outcome {
                                    Outcome::Ok(val) => Ok(val),
                                    Outcome::Error(err) => Err(CoreError::Refused(err.message)),
                                };
                                let _ = reply.send(outcome);
                            }
                        }
                        Ok(Some(Ok(_))) => {}
                        Ok(None) | Ok(Some(Err(_))) | Err(_) => break,
                    }
                }
            }
        }

        for (_, reply) in pending.drain() {
            let _ = reply.send(Err(CoreError::Unavailable));
        }
        drain_commands_with_error(&mut cmd_rx, CoreError::Unavailable);
        let _ = ev_tx.unbounded_send(StreamMsg::Disconnected);
    });
}

#[cfg(not(windows))]
fn run_pipe_session(
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<PipeCommand>,
    ev_tx: UnboundedSender<StreamMsg>,
    _stop_rx: tokio::sync::oneshot::Receiver<()>,
) {
    drain_commands_with_error(&mut cmd_rx, CoreError::Unavailable);
    let _ = ev_tx.unbounded_send(StreamMsg::Disconnected);
}

fn drain_commands_with_error(cmd_rx: &mut tokio::sync::mpsc::UnboundedReceiver<PipeCommand>, error: CoreError) {
    while let Ok(cmd) = cmd_rx.try_recv() {
        let _ = cmd.reply.send(Err(error.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_state_schedules_zero_frame_ticks_and_zero_subscriptions() {
        let state = AiState::new();
        assert!(!state.open);
        assert!(!state.is_active_or_open());
        assert!(!state.should_subscribe());
        assert!(!state.has_background_subscription());
        assert!(!state.needs_frame_ticks());
        assert_eq!(state.pill_state(), None);
    }

    #[test]
    fn transitions_cleanly_across_run_started_approval_required_and_run_finished() {
        let mut state = AiState::new();
        assert!(!state.is_active_or_open());
        assert!(!state.needs_frame_ticks());
        assert_eq!(state.pill_state(), None);

        // RunStarted -> active, pill shows Running, still zero animation frame ticks.
        assert!(state.apply_event(AiEvent::RunStarted { run_id: "run-1".into(), session_id: "sess-1".into() }));
        assert_eq!(state.active_run_id.as_deref(), Some("run-1"));
        assert_eq!(state.session_id.as_deref(), Some("sess-1"));
        assert!(state.is_active_or_open());
        assert!(state.should_subscribe());
        assert!(!state.needs_frame_ticks());
        assert_eq!(state.pill_state(), Some(AiPillState::Running));

        // StepStarted + TokenDelta -> accumulates output without altering pill state.
        assert!(state.apply_event(AiEvent::StepStarted {
            run_id: "run-1".into(),
            step_id: "step-1".into(),
            tier: StepTier::Native,
            tool_name: "shell_run".into(),
            summary: "Running command".into(),
        }));
        assert!(state.apply_event(AiEvent::TokenDelta { run_id: "run-1".into(), text: "Checking...".into() }));
        assert_eq!(state.pill_state(), Some(AiPillState::Running));
        assert_eq!(state.steps.len(), 1);
        assert_eq!(state.messages.last().map(|m| m.content.as_str()), Some("Checking..."));

        // ApprovalRequired -> pill transitions to ApprovalNeeded, consent card populated.
        assert!(state.apply_event(AiEvent::ApprovalRequired {
            run_id: "run-1".into(),
            approval_id: "appr-42".into(),
            risk: RiskLevel::Destructive,
            tool_name: "shell_run".into(),
            title: "Run shell command".into(),
            preview: "git clean -fd".into(),
        }));
        assert_eq!(state.pill_state(), Some(AiPillState::ApprovalNeeded));
        assert_eq!(state.pending_approval.as_ref().map(|a| a.approval_id.as_str()), Some("appr-42"));
        assert!(state.is_active_or_open());
        assert!(!state.needs_frame_ticks());

        // StepFinished records duration and ok status.
        assert!(state.apply_event(AiEvent::StepFinished {
            run_id: "run-1".into(),
            step_id: "step-1".into(),
            ok: true,
            summary: "Completed".into(),
            duration_ms: 18,
        }));
        assert_eq!(state.steps[0].ok, Some(true));
        assert_eq!(state.steps[0].duration_ms, Some(18));

        // RunFinished while drawer is closed -> immediately returns to idle (0 ticks, 0 subscriptions, no pill).
        assert!(state.apply_event(AiEvent::RunFinished {
            run_id: "run-1".into(),
            status: RunStatus::Completed,
            final_text: "All done.".into(),
            error: None,
        }));
        assert_eq!(state.active_run_id, None);
        assert_eq!(state.pending_approval, None);
        assert_eq!(state.pill_state(), None);
        assert!(!state.is_active_or_open());
        assert!(!state.should_subscribe());
        assert!(!state.needs_frame_ticks());
    }

    #[test]
    fn cannot_submit_during_start_handshake_or_active_run() {
        let mut state = AiState::new();
        assert!(!state.can_start_run());
        state.status = Some(AiStatus {
            enabled: true,
            running: true,
            safe_mode: false,
            binary_available: true,
            active_run_id: None,
            provider_model: None,
            mcp_servers: 0,
            error: None,
        });
        assert!(state.can_start_run());
        state.starting = true;
        assert!(!state.can_start_run());
        state.starting = false;
        state.active_run_id = Some("run-1".into());
        assert!(!state.can_start_run());
        state.active_run_id = None;
        assert!(state.can_start_run());
    }

    #[test]
    fn pending_prompt_survives_rejected_starts_and_is_consumed_once() {
        let mut state = AiState::new();
        state.open = true;
        assert!(state.enqueue_pending_prompt("queued prompt".into()));
        let submit = |state: &mut AiState, prompt: String| {
            assert_eq!(prompt, "queued prompt");
            state.can_start_run()
        };

        // Status/enable callbacks may race a start handshake or discover an existing run.
        state.status = Some(AiStatus {
            enabled: true,
            running: true,
            safe_mode: false,
            binary_available: true,
            active_run_id: None,
            provider_model: None,
            mcp_servers: 0,
            error: None,
        });
        state.starting = true;
        state.try_pending_prompt(submit);
        assert_eq!(state.pending_prompts.front().map(String::as_str), Some("queued prompt"));

        state.starting = false;
        state.active_run_id = Some("run-1".into());
        state.try_pending_prompt(submit);
        assert_eq!(state.pending_prompts.front().map(String::as_str), Some("queued prompt"));

        state.active_run_id = None;
        state.status.as_mut().unwrap().enabled = false;
        state.try_pending_prompt(submit);
        assert_eq!(state.pending_prompts.front().map(String::as_str), Some("queued prompt"));
        state.status.as_mut().unwrap().enabled = true;
        state.busy = true;
        state.try_pending_prompt(|_, _| panic!("settings request still in flight"));
        assert_eq!(state.pending_prompts.front().map(String::as_str), Some("queued prompt"));
        state.busy = false;
        state.settings_open = true;
        state.try_pending_prompt(|_, _| panic!("settings still open"));
        assert_eq!(state.pending_prompts.front().map(String::as_str), Some("queued prompt"));
        state.settings_open = false;
        state.try_pending_prompt(|_, _| false);
        assert_eq!(state.pending_prompts.front().map(String::as_str), Some("queued prompt"));
        state.try_pending_prompt(submit);
        assert!(state.pending_prompts.is_empty());
        state.try_pending_prompt(|_, _| panic!("already accepted prompt dispatched again"));
    }

    #[test]
    fn refresh_burst_retries_once_and_a_mutation_invalidates_old_replies() {
        let mut refresh = super::StatusRefresh::default();
        refresh.require_reconciliation();
        let old = refresh.begin().unwrap();
        assert_eq!(refresh.begin(), None);
        assert_eq!(refresh.begin(), None);
        assert_eq!(refresh.finish(old, None), super::RefreshAction::Retry);
        assert!(refresh.reconciling_start);
        let next = refresh.begin().unwrap();
        assert_eq!(refresh.finish(old, None), super::RefreshAction::Ignore);
        assert_eq!(refresh.finish(next, None), super::RefreshAction::Apply);

        let before_change = refresh.begin().unwrap();
        assert_eq!(refresh.begin(), None);
        refresh.invalidate();
        let current = refresh.begin().unwrap();
        assert_eq!(refresh.finish(before_change, None), super::RefreshAction::Ignore);
        assert_eq!(refresh.finish(current, None), super::RefreshAction::Apply);
    }

    #[test]
    fn failed_start_keeps_manual_and_queued_dispatch_blocked_until_status_reconciles() {
        let mut state = AiState::new();
        state.open = true;
        state.status = Some(AiStatus {
            enabled: true,
            running: true,
            safe_mode: false,
            binary_available: true,
            active_run_id: None,
            provider_model: Some("openai:test".into()),
            mcp_servers: 0,
            error: None,
        });
        assert!(state.enqueue_pending_prompt("next prompt".into()));
        state.starting = true;
        let pre_failure = state.status_refresh.begin().unwrap();
        state.starting = false;
        state.status_refresh.require_reconciliation();
        let refresh = state.status_refresh.begin().unwrap();
        assert!(!state.can_start_run(), "manual send must remain gated after a lost reply");
        state.try_pending_prompt(|_, _| panic!("queued start escaped the reconciliation gate"));

        let mut status = state.status.clone().unwrap();
        assert_eq!(state.status_refresh.finish(pre_failure, Some(&status)), super::RefreshAction::Ignore);
        assert!(state.reconciling_start());
        // A valid typed Core fallback is not a worker status when the provider is missing.
        status.provider_model = None;
        assert_eq!(state.status_refresh.finish(refresh, Some(&status)), super::RefreshAction::Apply);
        assert!(!state.can_start_run());
        state.try_pending_prompt(|_, _| panic!("fallback status opened the gate"));
        assert_eq!(state.pending_prompts.front().map(String::as_str), Some("next prompt"));

        let failed_retry = state.status_refresh.begin().unwrap();
        assert_eq!(state.status_refresh.finish(failed_retry, None), super::RefreshAction::Apply);
        assert!(state.reconciling_start());
        assert!(!state.refreshing_status());
        let retry = state.status_refresh.begin().unwrap();
        status.provider_model = Some("openai:test".into());
        status.active_run_id = Some("remote-run".into());
        assert_eq!(state.status_refresh.finish(retry, Some(&status)), super::RefreshAction::Apply);
        state.observe_status_run(&mut status);
        assert!(!state.reconciling_start());
        assert!(!state.can_start_run(), "the previous run was accepted remotely");
        state.try_pending_prompt(|_, _| panic!("remote run still active"));

        state.active_run_id = None;
        state.try_pending_prompt(|_, prompt| {
            assert_eq!(prompt, "next prompt");
            true
        });
        assert!(state.pending_prompts.is_empty());
    }

    #[test]
    fn multiple_quick_access_prompts_are_bounded_and_dispatched_in_order() {
        let mut state = AiState::new();
        state.open = true;
        state.status = Some(AiStatus {
            enabled: true,
            running: true,
            safe_mode: false,
            binary_available: true,
            active_run_id: None,
            provider_model: None,
            mcp_servers: 0,
            error: None,
        });
        state.starting = true;
        for i in 0..MAX_PENDING_PROMPTS {
            assert!(state.enqueue_pending_prompt(format!("prompt-{i}")));
        }
        assert!(!state.enqueue_pending_prompt("overflow".into()));
        assert!(state.last_error.as_deref().is_some_and(|error| error.contains("queue full")));
        state.try_pending_prompt(|_, _| panic!("must not clone or submit a prompt while busy"));
        assert_eq!(state.pending_prompts.len(), MAX_PENDING_PROMPTS);

        for i in 0..MAX_PENDING_PROMPTS {
            state.starting = false;
            state.try_pending_prompt(|state, prompt| {
                assert_eq!(prompt, format!("prompt-{i}"));
                state.starting = true;
                true
            });
            assert_eq!(state.pending_prompts.len(), MAX_PENDING_PROMPTS - i - 1);
        }
        state.starting = false;
        state.try_pending_prompt(|_, _| panic!("no queued prompt"));
    }

    #[test]
    fn close_drawer_cancels_the_pending_queue() {
        let source = include_str!("ai.rs");
        let (_, close) = source.split_once("pub fn set_open(").unwrap();
        let (close, _) = close.split_once("pub fn handle_escape(").unwrap();
        assert!(close.contains("self.pending_prompts.clear();"));
    }

    #[test]
    fn queued_prompt_retries_on_settings_escape() {
        // Verify the actual GPUI callback routes; the state-transition tests cover
        // preservation of rejected prompts without requiring an IPC worker.
        let source = include_str!("ai.rs");
        let (_, escape) = source.split_once("pub fn handle_escape(").unwrap();
        let (escape, _) = escape.split_once("pub fn open_and_ask(").unwrap();
        assert!(escape.contains("self.toggle_settings(cx);"));
    }

    #[test]
    fn queued_prompt_reconciles_failed_handshake() {
        let source = include_str!("ai.rs");
        let (_, start) = source.split_once("pub fn start_run(").unwrap();
        let (start, _) = start.split_once("pub fn stop_run(").unwrap();
        let compact: String = start.split_whitespace().collect();
        assert!(compact.contains("ifstart_confirmed{this.start_pending_prompt(cx);}"));
        assert!(compact.contains("if!start_confirmed{this.status_refresh.require_reconciliation();}"));
        assert!(compact.contains("elseifthis.open{this.refresh_status(cx);}"));
    }

    #[test]
    fn enable_status_adopts_active_run_and_ignores_finished_run_snapshots() {
        let mut state = AiState::new();
        let mut status = AiStatus {
            enabled: true,
            running: true,
            safe_mode: false,
            binary_available: true,
            active_run_id: Some("run-1".into()),
            provider_model: None,
            mcp_servers: 0,
            error: None,
        };
        state.observe_status_run(&mut status);
        state.status = Some(status.clone());
        assert_eq!(state.active_run_id.as_deref(), Some("run-1"));
        assert!(!state.can_start_run());

        state.record_finished_run("run-1");
        state.active_run_id = None;
        state.observe_status_run(&mut status);
        assert_eq!(state.active_run_id, None);
        assert_eq!(status.active_run_id, None);
        assert!(state.can_start_run());
    }

    #[test]
    fn rendered_approval_identity_is_required_and_consumed_only_once() {
        let mut state = AiState::new();
        let card = |run_id: &str, approval_id: &str| PendingApproval {
            run_id: run_id.into(),
            approval_id: approval_id.into(),
            risk: RiskLevel::Mutating,
            tool_name: "tool".into(),
            title: "Confirm".into(),
            preview: "Displayed arguments".into(),
        };
        let old = card("run-1", "approval-a");
        let current = card("run-1", "approval-b");
        state.active_run_id = Some("run-1".into());
        state.pending_approval = Some(current.clone());

        // Both Deny and Allow use this identity gate before sending an IPC request.
        for _ in [ApprovalDecision::AllowOnce, ApprovalDecision::Deny] {
            assert_eq!(state.take_rendered_approval(&old.run_id, &old.approval_id), None);
            assert_eq!(state.pending_approval, Some(current.clone()));
        }
        // A stale card from a previous run cannot consume another run's consent.
        assert_eq!(state.take_rendered_approval("run-0", &current.approval_id), None);
        assert_eq!(state.pending_approval, Some(current.clone()));
        assert_eq!(state.take_rendered_approval(&current.run_id, &current.approval_id), Some(current.clone()));
        assert_eq!(state.take_rendered_approval(&current.run_id, &current.approval_id), None);

        // Even a matching card is invalid if its run is no longer active.
        state.pending_approval = Some(current.clone());
        state.active_run_id = Some("run-2".into());
        assert_eq!(state.take_rendered_approval(&current.run_id, &current.approval_id), None);
        assert_eq!(state.pending_approval, Some(current));
    }

    #[test]
    fn provider_extraction_normalizes_and_defaults() {
        assert_eq!(AiState::provider_from_model("openai:gpt-4.1-mini"), "openai");
        assert_eq!(AiState::provider_from_model(" Anthropic : claude-sonnet-4-5 "), "anthropic");
        assert_eq!(AiState::provider_from_model("ollama:llama3.2"), "ollama");
        assert_eq!(AiState::provider_from_model(""), "openai");
    }
}
