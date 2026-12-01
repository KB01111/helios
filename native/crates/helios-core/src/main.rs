use std::path::PathBuf;
use std::time::Duration;

use clap::Parser;
use helios_core::registry::Registry;
use helios_core::security;
use helios_core::server::{self, Options, Shared};

/// Helios Core: hosts sandboxed Helios plugins for the current user.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Folder with the plugins that ship inside the Helios package.
    #[arg(long)]
    bundled_plugins: Option<PathBuf>,
    /// Folder with plugins the user installed.
    #[arg(long)]
    user_plugins: Option<PathBuf>,
    /// Folder for plugins.json and the log.
    #[arg(long)]
    state: PathBuf,
    /// Pipe name. Defaults to the per-user name helios-core-<user SID> under the local pipe namespace.
    #[arg(long)]
    pipe: Option<String>,
    /// Exit when this process (the Helios shell) exits.
    #[arg(long)]
    parent_pid: Option<u32>,
    /// Exit after this many seconds without clients. 0 keeps running.
    #[arg(long, default_value_t = 60)]
    idle_exit_secs: u64,
    /// Load only bundled plugins.
    #[arg(long)]
    safe_mode: bool,
}

const PIPE_PREFIX: &str = r"\\.\pipe\";

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    std::fs::create_dir_all(&args.state)?;
    init_logging(&args.state);

    let pipe_name = match args.pipe {
        Some(name) if name.starts_with(PIPE_PREFIX) => name,
        Some(name) => anyhow::bail!("pipe names must start with {PIPE_PREFIX}, got {name}"),
        None => security::default_pipe_name()?,
    };
    let registry =
        Registry::scan(args.bundled_plugins.as_deref(), args.user_plugins.as_deref(), &args.state, args.safe_mode);
    let shared = Shared::new(registry, args.safe_mode)?;

    // Two worker threads are plenty: the core is idle almost all the time and plugin calls use the blocking pool.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    runtime.block_on(async {
        if let Some(pid) = args.parent_pid {
            let shared = shared.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(error) = security::wait_for_process_exit(pid) {
                    tracing::warn!("cannot watch the shell process {pid}: {error}");
                }
                tracing::info!("the shell exited");
                shared.request_shutdown();
            });
        }
        let options = Options {
            pipe_name,
            idle_exit: (args.idle_exit_secs > 0).then(|| Duration::from_secs(args.idle_exit_secs)),
            safe_mode: args.safe_mode,
        };
        server::run(shared, options).await
    })?;
    // The parent watcher may still be blocked in WaitForSingleObject; do not wait for it.
    runtime.shutdown_timeout(Duration::from_millis(100));
    Ok(())
}

/// Logs to `helios-core.log` in the state folder, starting a new file when the old one passes 1 MiB.
fn init_logging(state: &std::path::Path) {
    let path = state.join("helios-core.log");
    if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > 1024 * 1024) {
        let _ = std::fs::rename(&path, state.join("helios-core.old.log"));
    }
    let Ok(file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
    let filter = tracing_subscriber::EnvFilter::try_from_env("HELIOS_CORE_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(std::sync::Mutex::new(file)).init();
}
