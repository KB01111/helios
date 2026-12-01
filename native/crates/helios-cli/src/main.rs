//! `helios`: developer tool for Helios plugins and Helios Core.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use helios_ipc::{Call, Frame, Outcome, PROTOCOL_VERSION, Request};
use helios_permissions::Grants;
use helios_plugin_host::{Manifest, PluginHost};
use tokio::net::windows::named_pipe::ClientOptions;

#[derive(Parser)]
#[command(name = "helios", version, about = "Build, check and run Helios plugins")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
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

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Validate { folder } => {
            let manifest = Manifest::load(&folder)?;
            let host = PluginHost::new().map_err(|error| anyhow::anyhow!("{error:#}"))?;
            let grants = Grants::new(manifest.permissions.clone(), &manifest.permissions);
            let (id, version) = (manifest.id.clone(), manifest.version.clone());
            host.load(&folder, manifest, grants)?;
            println!("{id} {version}: manifest and module are valid");
        }
        Command::Run { folder, invoke, args, render, grant_all } => {
            serde_json::from_str::<serde_json::Value>(&args).context("--args must be JSON")?;
            let manifest = Manifest::load(&folder)?;
            let granted = if grant_all { manifest.permissions.clone() } else { Default::default() };
            let grants = Grants::new(manifest.permissions.clone(), &granted);
            let host = PluginHost::new().map_err(|error| anyhow::anyhow!("{error:#}"))?;
            let mut plugin = host.load(&folder, manifest, grants)?;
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
        Command::Ping { pipe } => println!("{}", serde_json::to_string_pretty(&ask(pipe, Call::Health)?)?),
        Command::Plugins { pipe } => println!("{}", serde_json::to_string_pretty(&ask(pipe, Call::ListPlugins)?)?),
    }
    Ok(())
}

fn ask(pipe: Option<String>, call: Call) -> anyhow::Result<serde_json::Value> {
    let name = match pipe {
        Some(name) => name,
        None => helios_core_pipe()?,
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let mut client =
            ClientOptions::new().open(&name).with_context(|| format!("Helios Core is not running at {name}"))?;
        let mut answer = async |id: u64, call: Call| -> anyhow::Result<serde_json::Value> {
            helios_ipc::write_frame(&mut client, &Frame::Request(Request { id, timeout_ms: Some(5_000), call }))
                .await?;
            loop {
                let frame = tokio::time::timeout(Duration::from_secs(6), helios_ipc::read_frame(&mut client))
                    .await
                    .context("no answer")??
                    .context("connection closed")??;
                if let Frame::Response(response) = frame {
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
}

fn helios_core_pipe() -> anyhow::Result<String> {
    // Same derivation as helios-core: one pipe per user SID.
    Ok(helios_core::security::default_pipe_name()?)
}
