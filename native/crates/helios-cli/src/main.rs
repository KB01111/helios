//! Helios operator and plugin development commands.
mod ai;
mod operator;
use ai::AiCommand;
use operator::*;
use serde_json::{Value, json};

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use helios_ipc::{Call, Frame, Outcome, PROTOCOL_VERSION, Request};
use helios_permissions::Grants;
use helios_plugin_host::{Manifest, PluginHost};
use tokio::net::windows::named_pipe::ClientOptions;

#[derive(Parser)]
#[command(name = "helios", version, about = "Inspect and control Helios Desktop and Core")]
struct Cli {
    /// Emit one JSON document, including on operational failures.
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Live health. An unavailable process is represented by null.
    Status,
    /// Check local files and live services. --fix creates a missing theme and asks the guard to repair stale records.
    Doctor {
        #[arg(long)]
        fix: bool,
    },
    /// Ask the installed guard to return control to Explorer.
    Recover,
    #[command(subcommand)]
    Workspace(Workspace),
    #[command(subcommand)]
    Wm(Wm),
    #[command(subcommand)]
    Theme(ThemeCommand),
    #[command(subcommand)]
    Plugin(PluginCommand),
    /// Inspect and interact with Helios AI.
    #[command(subcommand)]
    Ai(AiCommand),
    #[command(subcommand)]
    Diag(Diag),
    /// Checks a plugin folder's manifest and module without running it.
    Validate { folder: PathBuf },
    /// Runs a plugin in-process under its manifest's limits, then prints stats.
    Run {
        folder: PathBuf,
        /// Command to invoke. Without one, lists the plugin's commands.
        #[arg(long)]
        invoke: Option<String>,
        /// JSON arguments for --invoke.
        #[arg(long, default_value = "null")]
        args: String,
        /// Surface to render after invoking: dynamic_bar, control_center, workspace or island.
        #[arg(long)]
        render: Option<String>,
        /// Grant every permission the manifest requests (development only).
        #[arg(long)]
        grant_all: bool,
    },
    /// Connects to the running Helios Core and prints its health.
    Ping {
        #[arg(long)]
        pipe: Option<String>,
    },
    /// Lists the plugins the running Helios Core knows about.
    Plugins {
        #[arg(long)]
        pipe: Option<String>,
    },
}

fn main() -> std::process::ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) if error.use_stderr() && std::env::args_os().any(|arg| arg == "--json") => {
            println!("{}", json!({"error": error.to_string()}));
            return std::process::ExitCode::from(2);
        }
        Err(error) => error.exit(),
    };
    let json = cli.json;
    let ai_ask = matches!(&cli.command, Command::Ai(AiCommand::Ask { .. }));
    match run(cli) {
        Ok(value) => {
            if json {
                println!("{value}");
            } else if !value.is_null() {
                println!("{}", serde_json::to_string_pretty(&value).expect("JSON value"));
            }
            if json && ai_ask && value["status"] == json!(helios_ipc::ai::RunStatus::Failed) {
                return std::process::ExitCode::FAILURE;
            }
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            if json {
                println!("{}", json!({"error":format!("{error:#}")}));
            } else {
                eprintln!("{error:#}");
            }
            std::process::ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<Value> {
    let dir = || data_dir(cli.data_dir.clone());
    match cli.command {
        Command::Status => return Ok(status()),
        Command::Doctor { fix } => return doctor(&dir()?, fix),
        Command::Recover => return recover(&dir()?, false),
        Command::Workspace(command) => return workspace(command),
        Command::Wm(command) => return wm(command),
        Command::Theme(command) => return theme(&dir()?, command),
        Command::Plugin(command) => return plugin(command),
        Command::Ai(command) => return ai::run(command, cli.json),
        Command::Diag(Diag::Export { path }) => return export(&dir()?, &path),
        Command::Validate { folder } => {
            let manifest = Manifest::load(&folder)?;
            let host = PluginHost::new().map_err(|error| anyhow::anyhow!("{error:#}"))?;
            let grants = Grants::new(manifest.permissions.clone(), &manifest.permissions);
            let (id, version) = (manifest.id.clone(), manifest.version.clone());
            host.load(&folder, manifest, grants)?;
            if cli.json {
                return Ok(json!({"id":id,"version":version,"valid":true}));
            }
            println!("{id} {version}: manifest and module are valid");
        }
        Command::Run { folder, invoke, args, render, grant_all } => {
            serde_json::from_str::<serde_json::Value>(&args).context("--args must be JSON")?;
            let manifest = Manifest::load(&folder)?;
            let granted = if grant_all { manifest.permissions.clone() } else { Default::default() };
            let grants = Grants::new(manifest.permissions.clone(), &granted);
            let host = PluginHost::new().map_err(|error| anyhow::anyhow!("{error:#}"))?;
            let mut plugin = host.load(&folder, manifest, grants)?;
            if cli.json {
                let mut value = match invoke {
                    Some(command) => json!({"result": plugin.invoke(&command, &args)?}),
                    None => json!({"commands": plugin.commands()?}),
                };
                if let Some(surface) = render {
                    value["widget"] = json!(plugin.render(&surface)?);
                }
                value["stats"] = json!(plugin.stats());
                return Ok(value);
            }
            match &invoke {
                Some(command) => println!("{}", plugin.invoke(command, &args)?),
                None => {
                    for command in plugin.commands()? {
                        println!("{:<24} {}", command.id, command.title);
                    }
                }
            }
            if let Some(surface) = render {
                println!("{}", serde_json::to_string_pretty(&plugin.render(&surface)?)?);
            }
            eprintln!("{}", serde_json::to_string(plugin.stats())?);
        }
        Command::Ping { pipe } => return ask(pipe, Call::Health),
        Command::Plugins { pipe } => return ask(pipe, Call::ListPlugins),
    }
    Ok(Value::Null)
}

fn ask(pipe: Option<String>, call: Call) -> anyhow::Result<serde_json::Value> {
    let timeout_ms =
        if matches!(&call, Call::Ai { request: helios_ipc::ai::AiRequest::ReloadMcp }) { 30_000u32 } else { 5_000 };
    let deadline = Duration::from_millis(u64::from(timeout_ms) + 1000);
    let name = match pipe {
        Some(name) => name,
        None => helios_core_pipe()?,
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        tokio::time::timeout(deadline, async {
            let mut client =
                ClientOptions::new().open(&name).with_context(|| format!("Helios Core is not running at {name}"))?;
            let mut answer = async |id: u64, call: Call| -> anyhow::Result<serde_json::Value> {
                helios_ipc::write_frame(
                    &mut client,
                    &Frame::Request(Request { id, timeout_ms: Some(timeout_ms), call }),
                )
                .await?;
                loop {
                    let frame = tokio::time::timeout(deadline, helios_ipc::read_frame(&mut client))
                        .await
                        .context("no answer")??
                        .context("connection closed")??;
                    if let Frame::Response(response) = frame
                        && response.id == id
                    {
                        return match response.outcome {
                            Outcome::Ok(value) => Ok(value),
                            Outcome::Error(error) => bail!("{:?}: {}", error.code, error.message),
                        };
                    }
                }
            };
            answer(1, Call::Hello { protocol: PROTOCOL_VERSION, client: "helios-cli".into() }).await?;
            answer(2, call).await
        })
        .await
        .context("Core request timed out")?
    })
}

fn helios_core_pipe() -> anyhow::Result<String> {
    // Same derivation as helios-core: one pipe per user SID.
    Ok(helios_core::security::default_pipe_name()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::CliAiMode;

    #[test]
    fn recovery_is_explicit_and_never_implicit_in_doctor() {
        let cli = Cli::try_parse_from(["helios", "--json", "recover"]).unwrap();
        assert!(cli.json && matches!(cli.command, Command::Recover));
        assert!(matches!(Cli::try_parse_from(["helios", "doctor"]).unwrap().command, Command::Doctor { fix: false }));
        assert!(Cli::try_parse_from(["helios", "recover", "--fix"]).is_err());
    }

    #[test]
    fn ai_subcommands_and_flags_parse() {
        let cli = Cli::try_parse_from(["helios", "ai", "status"]).unwrap();
        assert!(!cli.json);
        assert!(matches!(cli.command, Command::Ai(AiCommand::Status)));

        let cli = Cli::try_parse_from(["helios", "--json", "ai", "status"]).unwrap();
        assert!(cli.json);
        assert!(matches!(cli.command, Command::Ai(AiCommand::Status)));

        let cli = Cli::try_parse_from(["helios", "ai", "status", "--json"]).unwrap();
        assert!(cli.json);
        assert!(matches!(cli.command, Command::Ai(AiCommand::Status)));

        assert!(matches!(
            Cli::try_parse_from(["helios", "ai", "enable"]).unwrap().command,
            Command::Ai(AiCommand::Enable)
        ));
        assert!(matches!(
            Cli::try_parse_from(["helios", "ai", "disable"]).unwrap().command,
            Command::Ai(AiCommand::Disable)
        ));

        let cli = Cli::try_parse_from(["helios", "ai", "ask", "switch to work"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Ai(AiCommand::Ask { ref prompt, mode: CliAiMode::Auto, session: None })
                if prompt == "switch to work"
        ));

        let cli = Cli::try_parse_from([
            "helios",
            "--json",
            "ai",
            "ask",
            "explain layout",
            "--mode",
            "chat",
            "--session",
            "sess-42",
        ])
        .unwrap();
        assert!(cli.json);
        assert!(matches!(
            cli.command,
            Command::Ai(AiCommand::Ask { ref prompt, mode: CliAiMode::Chat, session: Some(ref s) })
                if prompt == "explain layout" && s == "sess-42"
        ));

        let cli = Cli::try_parse_from(["helios", "ai", "ask", "tile code", "--mode", "act"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Ai(AiCommand::Ask { ref prompt, mode: CliAiMode::Act, session: None })
                if prompt == "tile code"
        ));
        assert!(Cli::try_parse_from(["helios", "ai", "ask", "hi", "--mode", "invalid"]).is_err());

        assert!(matches!(
            Cli::try_parse_from(["helios", "ai", "stop"]).unwrap().command,
            Command::Ai(AiCommand::Stop { run_id: None })
        ));
        assert!(matches!(
            Cli::try_parse_from(["helios", "ai", "stop", "--run-id", "run-7"]).unwrap().command,
            Command::Ai(AiCommand::Stop { run_id: Some(ref id) }) if id == "run-7"
        ));

        assert!(matches!(
            Cli::try_parse_from(["helios", "ai", "tools"]).unwrap().command,
            Command::Ai(AiCommand::Tools)
        ));
        assert!(matches!(
            Cli::try_parse_from(["helios", "ai", "mcp-reload"]).unwrap().command,
            Command::Ai(AiCommand::McpReload)
        ));
        assert!(matches!(
            Cli::try_parse_from(["helios", "ai", "history"]).unwrap().command,
            Command::Ai(AiCommand::History { clear: false })
        ));
        assert!(matches!(
            Cli::try_parse_from(["helios", "ai", "history", "--clear"]).unwrap().command,
            Command::Ai(AiCommand::History { clear: true })
        ));
    }
}
