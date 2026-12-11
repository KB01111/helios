//! A client for Helios Core, the sandboxed plugin host the hub starts: its commands for Quick Access and its
//! declarative widgets for the top bar. Each call opens the per-user pipe, says hello and asks; Core not running is
//! an ordinary answer (no plugins), not an error the user sees. The hub owns Core's lifecycle and consent.

use std::time::Duration;

use helios_ipc::{Call, CommandInfo, Frame, Outcome, PROTOCOL_VERSION, PluginInfo, PluginState, Request, Widget};
use serde_json::Value;

/// How long one call may take, including connecting.
const TIMEOUT: Duration = Duration::from_secs(4);

/// What a call failed with: Core is not running, or it refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    Unavailable,
    Refused(String),
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => f.write_str("Helios Core is not running (open Helios to start it)"),
            Self::Refused(message) => f.write_str(message),
        }
    }
}

/// A plugin command as Quick Access lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCommand {
    pub plugin: String,
    pub id: String,
    pub title: String,
    pub keywords: String,
}

/// A plugin's widget for a surface, validated.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginWidget {
    pub plugin: String,
    pub widget: Widget,
}

/// Runs `calls` in order on one connection and returns their results. Blocks: call from a background task.
#[cfg(windows)]
/// Each call's answer, in order: a call Core refuses fails alone; losing Core fails them all.
fn ask(calls: Vec<Call>) -> Result<Vec<Result<Value, CoreError>>, CoreError> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let sid = crate::win32::current_user_sid().map_err(|_| CoreError::Unavailable)?;
    let name = format!(r"\\.\pipe\helios-core-{sid}");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| CoreError::Refused(error.to_string()))?;
    runtime.block_on(async move {
        // Core serves one client per pipe instance: while another client (the bar, the island, Quick Access, the hub)
        // holds the free one, opening says busy. Wait for it briefly instead of reporting Core gone.
        let mut tries = 0;
        let mut client = loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(&name) {
                Ok(client) => break client,
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 20 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(_) => return Err(CoreError::Unavailable),
            }
        };
        let mut answers = Vec::new();
        let hello = Call::Hello { protocol: PROTOCOL_VERSION, client: "helios-desktop".into() };
        for (index, call) in std::iter::once(hello).chain(calls).enumerate() {
            let id = index as u64 + 1;
            let request = Frame::Request(Request { id, timeout_ms: Some(TIMEOUT.as_millis() as u32), call });
            helios_ipc::write_frame(&mut client, &request).await.map_err(|_| CoreError::Unavailable)?;
            let value = loop {
                let frame = tokio::time::timeout(TIMEOUT, helios_ipc::read_frame(&mut client))
                    .await
                    .map_err(|_| CoreError::Refused("Helios Core did not answer".into()))?
                    .map_err(|_| CoreError::Unavailable)?
                    .ok_or(CoreError::Unavailable)?
                    .map_err(|error| CoreError::Refused(error.to_string()))?;
                match frame {
                    Frame::Response(response) if response.id == id => match response.outcome {
                        Outcome::Ok(value) => break Ok(value),
                        Outcome::Error(error) => break Err(CoreError::Refused(error.message)),
                    },
                    // Events and stray responses are not for this call.
                    _ => {}
                }
            };
            match index {
                // The hello: Core refusing it refuses everything.
                0 => {
                    value?;
                }
                _ => answers.push(value),
            }
        }
        Ok(answers)
    })
}

#[cfg(not(windows))]
fn ask(_calls: Vec<Call>) -> Result<Vec<Result<Value, CoreError>>, CoreError> {
    Err(CoreError::Unavailable)
}

fn one(call: Call) -> Result<Value, CoreError> {
    ask(vec![call])?.pop().unwrap_or(Err(CoreError::Unavailable))
}

/// The commands of the enabled plugins. Empty when Core is not running.
pub fn commands() -> Vec<PluginCommand> {
    let Ok(value) = one(Call::ListCommands) else { return Vec::new() };
    let commands: Vec<CommandInfo> = serde_json::from_value(value).unwrap_or_default();
    commands
        .into_iter()
        .filter(|command| helios_ipc::is_valid_id(&command.plugin) && !command.title.trim().is_empty())
        .map(|command| PluginCommand {
            keywords: command.keywords.join(" "),
            plugin: command.plugin,
            id: command.id,
            title: command.title,
        })
        .collect()
}

/// Runs a plugin command; the plugin's message on success.
pub fn invoke(plugin: &str, command: &str) -> Result<String, CoreError> {
    let value = one(Call::Invoke { plugin: plugin.into(), command: command.into(), args: Value::Null })?;
    let message = value.get("message").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    Ok(message)
}

/// The widgets the usable plugins show on `surface`, in plugin order, from the plugins in `only` when given. Empty
/// when Core is not running.
pub fn widgets(surface: &str, only: Option<&[String]>) -> Vec<PluginWidget> {
    let Ok(value) = one(Call::ListPlugins) else { return Vec::new() };
    let plugins: Vec<PluginInfo> = serde_json::from_value(value).unwrap_or_default();
    let ids: Vec<String> = plugins
        .into_iter()
        .filter(|p| matches!(p.state, PluginState::Ready | PluginState::Running))
        .filter(|p| p.surfaces.iter().any(|s| s == surface))
        .filter(|p| only.is_none_or(|only| only.contains(&p.id)))
        .map(|p| p.id)
        .collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let calls = ids.iter().map(|id| Call::Render { plugin: id.clone(), surface: surface.into() }).collect();
    let Ok(answers) = ask(calls) else { return Vec::new() };
    // A plugin that fails to render (or renders something invalid) is left out; the others still show.
    ids.into_iter()
        .zip(answers)
        .filter_map(|(plugin, value)| {
            let widget: Widget = serde_json::from_value(value.ok()?).ok()?;
            Some(PluginWidget { plugin, widget: widget.validate(false).ok()? })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only: with Core stopped this is empty; with it running, every listed command has a plugin and a title.
    #[test]
    fn lists_commands_or_nothing() {
        for command in commands() {
            assert!(!command.plugin.is_empty() && !command.title.is_empty());
        }
    }
}
