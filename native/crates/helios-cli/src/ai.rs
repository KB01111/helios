//! Operator CLI commands for the `helios.ai` native plugin.

use std::collections::VecDeque;
use std::io::{IsTerminal, Write};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Subcommand, ValueEnum};
use helios_ipc::ai::{
    AI_EVENT_TOPIC, AiEvent, AiMode, AiRequest, AiStartRunResult, AiStatus, ApprovalDecision, RiskLevel, RunStatus,
    StepTier,
};
use helios_ipc::{Call, Frame, Outcome, PROTOCOL_VERSION, Request};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::windows::named_pipe::ClientOptions;

use super::{ask, helios_core_pipe, operator::sibling};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliAiMode {
    Auto,
    Chat,
    Act,
}

impl From<CliAiMode> for AiMode {
    fn from(mode: CliAiMode) -> Self {
        match mode {
            CliAiMode::Auto => AiMode::Auto,
            CliAiMode::Chat => AiMode::Chat,
            CliAiMode::Act => AiMode::Act,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum AiCommand {
    /// Show Helios AI status (gracefully reports unavailable if Core is not running).
    Status,
    /// Enable the Helios AI native plugin.
    Enable,
    /// Disable the Helios AI native plugin.
    Disable,
    /// Ask Helios AI a question or request an action.
    Ask {
        /// Prompt text to send to Helios AI.
        prompt: String,
        /// Execution mode: auto, chat, or act.
        #[arg(long, value_enum, default_value_t = CliAiMode::Auto)]
        mode: CliAiMode,
        /// Existing session ID to continue.
        #[arg(long)]
        session: Option<String>,
    },
    /// Stop an active Helios AI run.
    Stop {
        /// Specific run ID to stop. Defaults to the currently active run.
        #[arg(long)]
        run_id: Option<String>,
    },
    /// List available Helios AI tools.
    Tools,
    /// Reload configured MCP servers.
    McpReload,
    /// List AI sessions or clear history with --clear.
    History {
        /// Clear all saved AI conversation history.
        #[arg(long)]
        clear: bool,
    },
}

pub fn run(command: AiCommand, json_mode: bool) -> anyhow::Result<Value> {
    match command {
        AiCommand::Status => Ok(ai_status()),
        AiCommand::Enable => ask(None, Call::Ai { request: AiRequest::SetEnabled { enabled: true } }),
        AiCommand::Disable => ask(None, Call::Ai { request: AiRequest::SetEnabled { enabled: false } }),
        AiCommand::Ask { prompt, mode, session } => ask_prompt(prompt, mode.into(), session, json_mode),
        AiCommand::Stop { run_id } => stop_run(run_id),
        AiCommand::Tools => ask(None, Call::Ai { request: AiRequest::ListTools }),
        AiCommand::McpReload => ask(None, Call::Ai { request: AiRequest::ReloadMcp }),
        AiCommand::History { clear } => {
            let request = if clear { AiRequest::ClearHistory } else { AiRequest::ListSessions };
            ask(None, Call::Ai { request })
        }
    }
}

/// Derives the normalized doctor/CLI status label from an [`AiStatus`] payload.
pub fn status_label(status: &AiStatus) -> &'static str {
    if status.safe_mode {
        "safe_mode"
    } else if !status.enabled {
        "disabled"
    } else if status.running {
        "running"
    } else if !status.binary_available {
        "unavailable"
    } else {
        "ready"
    }
}

fn ai_status() -> Value {
    match ask(None, Call::Ai { request: AiRequest::GetStatus }) {
        Ok(value) => match serde_json::from_value::<AiStatus>(value.clone()) {
            Ok(status) => {
                let state = status_label(&status);
                json!({
                    "status": state,
                    "core_connected": true,
                    "enabled": status.enabled,
                    "running": status.running,
                    "safe_mode": status.safe_mode,
                    "binary_available": status.binary_available,
                    "active_run_id": status.active_run_id,
                    "provider_model": status.provider_model,
                    "mcp_servers": status.mcp_servers,
                    "error": status.error,
                })
            }
            Err(_) => value,
        },
        Err(error) => {
            let binary_available = sibling("helios-ai.exe").is_ok_and(|path| path.is_file());
            json!({
                "status": "unavailable",
                "core_connected": false,
                "enabled": false,
                "running": false,
                "safe_mode": false,
                "binary_available": binary_available,
                "active_run_id": Value::Null,
                "provider_model": Value::Null,
                "mcp_servers": 0,
                "error": format!("{error:#}"),
            })
        }
    }
}

fn stop_run(run_id: Option<String>) -> anyhow::Result<Value> {
    let run_id = match run_id {
        Some(id) => id,
        None => {
            let value = ask(None, Call::Ai { request: AiRequest::GetStatus })?;
            let status: AiStatus = serde_json::from_value(value).context("invalid AI status response")?;
            status.active_run_id.context("No active AI run to stop")?
        }
    };
    ask(None, Call::Ai { request: AiRequest::StopRun { run_id } })
}

struct AskOptions {
    prompt: String,
    mode: AiMode,
    session_id: Option<String>,
    json_mode: bool,
    interactive: bool,
    listen_ctrl_c: bool,
}

fn ask_prompt(prompt: String, mode: AiMode, session_id: Option<String>, json_mode: bool) -> anyhow::Result<Value> {
    let pipe_name = helios_core_pipe()?;
    let interactive = !json_mode && std::io::stdin().is_terminal();
    let opts = AskOptions { prompt, mode, session_id, json_mode, interactive, listen_ctrl_c: true };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let mut client = open_core_pipe(&pipe_name).await?;
        run_ask_stream(&mut client, opts).await
    })
}

async fn open_core_pipe(name: &str) -> anyhow::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    const ERROR_PIPE_BUSY: i32 = 231;
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            match ClientOptions::new().open(name) {
                Ok(client) => return Ok(client),
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(error) => return Err(error).with_context(|| format!("Helios Core is not running at {name}")),
            }
        }
    })
    .await
    .with_context(|| format!("Timed out connecting to Helios Core at {name}"))?
}

async fn send_request<S: AsyncWrite + Unpin>(
    stream: &mut S,
    id: u64,
    timeout_ms: u32,
    call: Call,
) -> anyhow::Result<()> {
    helios_ipc::write_frame(stream, &Frame::Request(Request { id, timeout_ms: Some(timeout_ms), call })).await?;
    Ok(())
}

async fn wait_response<S: AsyncRead + Unpin>(
    stream: &mut S,
    expected_id: u64,
    timeout: Duration,
    buffered_events: &mut VecDeque<AiEvent>,
) -> anyhow::Result<Value> {
    tokio::time::timeout(timeout, async {
        loop {
            let frame = helios_ipc::read_frame(stream).await?.context("Helios Core closed the connection")??;
            match frame {
                Frame::Response(response) if response.id == expected_id => {
                    return match response.outcome {
                        Outcome::Ok(value) => Ok(value),
                        Outcome::Error(error) => bail!("{:?}: {}", error.code, error.message),
                    };
                }
                Frame::Event(event) if event.topic == AI_EVENT_TOPIC => {
                    if let Ok(ai_event) = serde_json::from_value::<AiEvent>(event.payload) {
                        buffered_events.push_back(ai_event);
                    }
                }
                _ => {}
            }
        }
    })
    .await
    .context("Core request timed out")?
}

async fn run_ask_stream<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, opts: AskOptions) -> anyhow::Result<Value> {
    let mut buffered_events = VecDeque::new();
    let mut next_id = 1u64;

    let hello_id = next_id;
    next_id += 1;
    send_request(stream, hello_id, 5_000, Call::Hello { protocol: PROTOCOL_VERSION, client: "helios-cli".into() })
        .await?;
    wait_response(stream, hello_id, Duration::from_secs(6), &mut buffered_events).await?;

    let sub_id = next_id;
    next_id += 1;
    send_request(stream, sub_id, 5_000, Call::Subscribe { topics: vec![AI_EVENT_TOPIC.into()] }).await?;
    wait_response(stream, sub_id, Duration::from_secs(6), &mut buffered_events).await?;

    let start_id = next_id;
    next_id += 1;
    send_request(
        stream,
        start_id,
        30_000,
        Call::Ai { request: AiRequest::StartRun { session_id: opts.session_id, prompt: opts.prompt, mode: opts.mode } },
    )
    .await?;
    let start_value = wait_response(stream, start_id, Duration::from_secs(30), &mut buffered_events).await?;
    let start: AiStartRunResult = serde_json::from_value(start_value).context("invalid start_run response")?;

    let target_run_id = start.run_id;
    let mut current_session_id = start.session_id;
    let mut collected_text = String::new();
    let mut streamed_tokens = false;
    let mut steps: Vec<Value> = Vec::new();
    let mut approvals: Vec<Value> = Vec::new();
    let mut cancel_sent = false;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut input_owner = None;
    let mut pending: Option<(String, tokio::sync::oneshot::Receiver<ApprovalDecision>, Value)> = None;
    // Keep a partial frame alive when input or Ctrl-C wins the select.
    let mut read = Box::pin(helios_ipc::read_frame(&mut reader));
    loop {
        let next_event = if let Some(event) = buffered_events.pop_front() {
            Some(event)
        } else {
            let frame_opt = tokio::select! {
                biased;
                frame = &mut read => frame?,
                _ = tokio::signal::ctrl_c(), if opts.listen_ctrl_c => {
                    if cancel_sent { bail!("Interrupted"); }
                    cancel_sent = true;
                    pending = None;
                    let _ = send_request(&mut writer, next_id, 5_000,
                        Call::Ai {request: AiRequest::StopRun {run_id: target_run_id.clone()}}).await;
                    next_id += 1;
                    if !opts.json_mode { eprintln!("\n[cancelling run...]"); }
                    continue;
                }
                decision = async {
                    let (_, input, _) = pending.as_mut().unwrap();
                    input.await.unwrap_or(ApprovalDecision::Deny)
                }, if pending.is_some() => {
                    let (approval_id, _, mut report) = pending.take().unwrap();
                    send_request(&mut writer, next_id, 5_000,
                        Call::Ai {request: AiRequest::ResolveApproval {approval_id, decision}}).await?;
                    next_id += 1;
                    report["decision"] = json!(decision);
                    approvals.push(report);
                    continue;
                }
            };
            drop(read);
            read = Box::pin(helios_ipc::read_frame(&mut reader));
            let frame = frame_opt.context("Helios Core closed the connection before the AI run finished")??;
            match frame {
                Frame::Event(event) if event.topic == AI_EVENT_TOPIC => {
                    serde_json::from_value::<AiEvent>(event.payload).ok()
                }
                Frame::Response(response) => {
                    if let Outcome::Error(error) = response.outcome
                        && !opts.json_mode
                    {
                        eprintln!("[ai warning] {:?}: {}", error.code, error.message);
                    }
                    None
                }
                _ => None,
            }
        };

        let Some(event) = next_event else {
            continue;
        };
        if event_run_id(&event) != target_run_id {
            continue;
        }

        match event {
            AiEvent::RunStarted { session_id, .. } => {
                current_session_id = session_id;
            }
            AiEvent::TokenDelta { text, .. } => {
                collected_text.push_str(&text);
                streamed_tokens = true;
                if !opts.json_mode {
                    let mut out = std::io::stdout().lock();
                    out.write_all(text.as_bytes())?;
                    out.flush()?;
                }
            }
            AiEvent::StepStarted { step_id, tier, tool_name, summary, .. } => {
                steps.push(json!({
                    "phase": "started",
                    "step_id": step_id,
                    "tier": tier,
                    "tool_name": tool_name,
                    "summary": summary,
                }));
                if !opts.json_mode {
                    if summary.is_empty() {
                        eprintln!("[{}] {}", tier_label(tier), tool_name);
                    } else {
                        eprintln!("[{}] {}: {}", tier_label(tier), tool_name, summary);
                    }
                }
            }
            AiEvent::StepFinished { step_id, ok, summary, duration_ms, .. } => {
                steps.push(json!({
                    "phase": "finished",
                    "step_id": step_id,
                    "ok": ok,
                    "summary": summary,
                    "duration_ms": duration_ms,
                }));
                if !opts.json_mode {
                    let outcome = if ok { "ok" } else { "failed" };
                    if summary.is_empty() {
                        eprintln!("[step {outcome} {duration_ms}ms]");
                    } else {
                        eprintln!("[step {outcome} {duration_ms}ms] {summary}");
                    }
                }
            }
            AiEvent::ApprovalRequired { approval_id, risk, tool_name, title, preview, .. } => {
                if cancel_sent {
                    continue;
                }
                let interactive = !opts.json_mode && opts.interactive;
                let mut report = json!({
                    "approval_id": approval_id, "risk": risk, "tool_name": tool_name,
                    "title": title, "preview": preview, "auto_denied": !interactive,
                });
                if interactive && !cancel_sent {
                    if pending.take().is_some() {
                        eprintln!("Previous approval expired. Press Enter to discard any outstanding input.");
                    }
                    let preview_line =
                        if preview.is_empty() { String::new() } else { format!("\n  preview: {preview}") };
                    let prompt = format!(
                        "\n[approval required] risk={} tool={}\n  title: {title}{preview_line}\nAllow once? [y/N]: ",
                        risk_label(risk),
                        tool_name
                    );
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    input_owner
                        .get_or_insert_with(approval_input_owner)
                        .send((prompt, tx))
                        .map_err(|_| anyhow::anyhow!("approval input closed"))?;
                    pending = Some((approval_id, rx, report));
                    continue;
                } else if !opts.json_mode {
                    eprintln!(
                        "\n[approval denied (non-interactive)] risk={} tool={} title={}",
                        risk_label(risk),
                        tool_name,
                        title
                    );
                }
                let decision = ApprovalDecision::Deny;
                send_request(
                    &mut writer,
                    next_id,
                    5_000,
                    Call::Ai { request: AiRequest::ResolveApproval { approval_id, decision } },
                )
                .await?;
                next_id += 1;
                report["decision"] = json!(decision);
                approvals.push(report);
            }
            AiEvent::RunFinished { run_id, status, final_text, error } => {
                if opts.json_mode {
                    let text = if !final_text.is_empty() { final_text } else { collected_text };
                    return Ok(json!({
                        "run_id": run_id,
                        "session_id": current_session_id,
                        "status": status,
                        "text": text,
                        "steps": steps,
                        "approvals": approvals,
                        "error": error,
                    }));
                }

                if !streamed_tokens && !final_text.is_empty() {
                    println!("{final_text}");
                } else if streamed_tokens && !collected_text.ends_with('\n') {
                    println!();
                }

                return match status {
                    RunStatus::Completed => Ok(Value::Null),
                    RunStatus::Cancelled => {
                        eprintln!("[run cancelled]");
                        Ok(Value::Null)
                    }
                    RunStatus::Failed => bail!("{}", error.unwrap_or_else(|| "AI run failed".into())),
                };
            }
        }
    }
}

fn event_run_id(event: &AiEvent) -> &str {
    match event {
        AiEvent::RunStarted { run_id, .. }
        | AiEvent::TokenDelta { run_id, .. }
        | AiEvent::StepStarted { run_id, .. }
        | AiEvent::StepFinished { run_id, .. }
        | AiEvent::ApprovalRequired { run_id, .. }
        | AiEvent::RunFinished { run_id, .. } => run_id,
    }
}

fn tier_label(tier: StepTier) -> &'static str {
    match tier {
        StepTier::Instant => "instant",
        StepTier::Native => "native",
        StepTier::Mcp => "mcp",
    }
}

fn risk_label(risk: RiskLevel) -> &'static str {
    match risk {
        RiskLevel::ReadOnly => "read_only",
        RiskLevel::Mutating => "mutating",
        RiskLevel::Destructive => "destructive",
    }
}

fn parse_approval_answer(input: &str) -> ApprovalDecision {
    let trimmed = input.trim();
    if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
        ApprovalDecision::AllowOnce
    } else {
        ApprovalDecision::Deny
    }
}

type ApprovalPrompt = (String, tokio::sync::oneshot::Sender<ApprovalDecision>);

fn live_prompts(prompts: std::sync::mpsc::Receiver<ApprovalPrompt>) -> impl Iterator<Item = ApprovalPrompt> {
    prompts.into_iter().filter(|(_, reply)| !reply.is_closed())
}

fn approval_input_owner() -> std::sync::mpsc::Sender<ApprovalPrompt> {
    let (tx, prompts) = std::sync::mpsc::channel::<ApprovalPrompt>();
    std::thread::spawn(move || {
        for (prompt, reply) in live_prompts(prompts) {
            let _ = write!(std::io::stderr(), "{prompt}");
            let _ = std::io::stderr().flush();
            let mut line = String::new();
            let decision = match std::io::stdin().read_line(&mut line) {
                Ok(0) | Err(_) => ApprovalDecision::Deny,
                Ok(_) => parse_approval_answer(&line),
            };
            let _ = reply.send(decision);
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    use helios_ipc::{Event, Response};

    #[test]
    fn derives_all_status_labels() {
        let base = AiStatus {
            enabled: true,
            running: false,
            safe_mode: false,
            binary_available: true,
            active_run_id: None,
            provider_model: None,
            mcp_servers: 0,
            error: None,
        };
        assert_eq!(status_label(&base), "ready");
        assert_eq!(status_label(&AiStatus { running: true, ..base.clone() }), "running");
        assert_eq!(status_label(&AiStatus { enabled: false, ..base.clone() }), "disabled");
        assert_eq!(status_label(&AiStatus { safe_mode: true, ..base.clone() }), "safe_mode");
        assert_eq!(status_label(&AiStatus { binary_available: false, ..base }), "unavailable");
    }

    #[test]
    fn superseded_prompts_do_not_consume_input() {
        let (tx, prompts) = std::sync::mpsc::channel();
        let mut current = None;
        for title in ["first", "second", "third"] {
            let (reply, rx) = tokio::sync::oneshot::channel();
            current = Some(rx);
            tx.send((title.to_owned(), reply)).unwrap();
        }
        drop(tx);
        let visible: Vec<_> = live_prompts(prompts).map(|(title, _)| title).collect();
        assert_eq!(visible, ["third"]);
        drop(current);
    }

    #[test]
    fn parses_approval_prompts_safely() {
        assert_eq!(parse_approval_answer("y\n"), ApprovalDecision::AllowOnce);
        assert_eq!(parse_approval_answer("Y"), ApprovalDecision::AllowOnce);
        assert_eq!(parse_approval_answer("  yes \r\n"), ApprovalDecision::AllowOnce);
        assert_eq!(parse_approval_answer("YES"), ApprovalDecision::AllowOnce);
        assert_eq!(parse_approval_answer(""), ApprovalDecision::Deny);
        assert_eq!(parse_approval_answer("n"), ApprovalDecision::Deny);
        assert_eq!(parse_approval_answer("no"), ApprovalDecision::Deny);
        assert_eq!(parse_approval_answer("maybe"), ApprovalDecision::Deny);
    }

    #[tokio::test]
    async fn ask_json_mode_collects_output_and_never_auto_approves() {
        let (mut client, mut server) = tokio::io::duplex(16 * 1024);

        let server_task = tokio::spawn(async move {
            // 1. Hello
            let Frame::Request(req) = helios_ipc::read_frame(&mut server).await.unwrap().unwrap().unwrap() else {
                panic!("expected hello request");
            };
            assert!(matches!(req.call, Call::Hello { .. }));
            helios_ipc::write_frame(&mut server, &Frame::Response(Response::ok(req.id, json!({ "ok": true }))))
                .await
                .unwrap();

            // 2. Subscribe to ai.event
            let Frame::Request(req) = helios_ipc::read_frame(&mut server).await.unwrap().unwrap().unwrap() else {
                panic!("expected subscribe request");
            };
            assert_eq!(req.call, Call::Subscribe { topics: vec![AI_EVENT_TOPIC.into()] });
            helios_ipc::write_frame(&mut server, &Frame::Response(Response::ok(req.id, json!({ "subscribed": true }))))
                .await
                .unwrap();

            // 3. StartRun
            let Frame::Request(req) = helios_ipc::read_frame(&mut server).await.unwrap().unwrap().unwrap() else {
                panic!("expected start_run request");
            };
            assert_eq!(
                req.call,
                Call::Ai {
                    request: AiRequest::StartRun {
                        session_id: Some("sess-9".into()),
                        prompt: "clean temp".into(),
                        mode: AiMode::Act,
                    }
                }
            );

            // Send an early RunStarted event BEFORE StartRun response to verify buffering.
            helios_ipc::write_frame(
                &mut server,
                &Frame::Event(Event {
                    topic: AI_EVENT_TOPIC.into(),
                    payload: serde_json::to_value(AiEvent::RunStarted {
                        run_id: "run-1".into(),
                        session_id: "sess-9".into(),
                    })
                    .unwrap(),
                }),
            )
            .await
            .unwrap();

            helios_ipc::write_frame(
                &mut server,
                &Frame::Response(Response::ok(
                    req.id,
                    AiStartRunResult { run_id: "run-1".into(), session_id: "sess-9".into() },
                )),
            )
            .await
            .unwrap();

            // Stream step + approval + token + finish.
            let events = vec![
                AiEvent::StepStarted {
                    run_id: "run-1".into(),
                    step_id: "st-1".into(),
                    tier: StepTier::Native,
                    tool_name: "shell_run".into(),
                    summary: "Running command".into(),
                },
                AiEvent::ApprovalRequired {
                    run_id: "run-1".into(),
                    approval_id: "appr-1".into(),
                    risk: RiskLevel::Destructive,
                    tool_name: "shell_run".into(),
                    title: "Delete temp files".into(),
                    preview: "Remove-Item temp".into(),
                },
            ];
            for event in events {
                helios_ipc::write_frame(
                    &mut server,
                    &Frame::Event(Event {
                        topic: AI_EVENT_TOPIC.into(),
                        payload: serde_json::to_value(event).unwrap(),
                    }),
                )
                .await
                .unwrap();
            }

            // Client MUST send ResolveApproval with Deny in --json mode.
            let Frame::Request(resolve_req) = helios_ipc::read_frame(&mut server).await.unwrap().unwrap().unwrap()
            else {
                panic!("expected resolve_approval request");
            };
            assert_eq!(
                resolve_req.call,
                Call::Ai {
                    request: AiRequest::ResolveApproval {
                        approval_id: "appr-1".into(),
                        decision: ApprovalDecision::Deny,
                    }
                }
            );
            helios_ipc::write_frame(
                &mut server,
                &Frame::Response(Response::ok(resolve_req.id, json!({ "resolved": true }))),
            )
            .await
            .unwrap();

            for event in [
                AiEvent::StepFinished {
                    run_id: "run-1".into(),
                    step_id: "st-1".into(),
                    ok: false,
                    summary: "Denied by user".into(),
                    duration_ms: 4,
                },
                AiEvent::TokenDelta { run_id: "run-1".into(), text: "Cancelled ".into() },
                AiEvent::TokenDelta { run_id: "run-1".into(), text: "action.".into() },
                AiEvent::RunFinished {
                    run_id: "run-1".into(),
                    status: RunStatus::Completed,
                    final_text: "Cancelled action.".into(),
                    error: None,
                },
            ] {
                helios_ipc::write_frame(
                    &mut server,
                    &Frame::Event(Event {
                        topic: AI_EVENT_TOPIC.into(),
                        payload: serde_json::to_value(event).unwrap(),
                    }),
                )
                .await
                .unwrap();
            }
        });

        let result = run_ask_stream(
            &mut client,
            AskOptions {
                prompt: "clean temp".into(),
                mode: AiMode::Act,
                session_id: Some("sess-9".into()),
                json_mode: true,
                interactive: false,
                listen_ctrl_c: false,
            },
        )
        .await
        .unwrap();

        server_task.await.unwrap();

        assert_eq!(result["run_id"], "run-1");
        assert_eq!(result["session_id"], "sess-9");
        assert_eq!(result["status"], "completed");
        assert_eq!(result["text"], "Cancelled action.");
        assert_eq!(result["steps"].as_array().unwrap().len(), 2);
        let approvals = result["approvals"].as_array().unwrap();
        assert_eq!(approvals.len(), 1);
        assert_eq!(approvals[0]["approval_id"], "appr-1");
        assert_eq!(approvals[0]["decision"], "deny");
        assert_eq!(approvals[0]["auto_denied"], true);
    }
}
