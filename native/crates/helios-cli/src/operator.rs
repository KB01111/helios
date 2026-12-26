use super::{Call, ClientOptions, Context, Duration, Subcommand, Value, ask, bail, json};
use helios_ipc::shell::{
    OperatorAction as Op, SHELL_PROTOCOL_VERSION, ShellMessage, read_shell_async, write_shell_async,
};
use helios_theme::Theme;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Workspace {
    List,
    Switch { id: String },
    Create { name: String },
    Rename { id: String, name: String },
    Delete { id: String },
}
#[derive(Subcommand)]
pub enum Wm {
    Layout {
        #[arg(value_parser = ["mosaic", "code"])]
        name: String,
    },
    Retile,
    Toggle,
}
#[derive(Subcommand)]
pub enum ThemeCommand {
    List,
    Set { name: String },
    Export { path: PathBuf },
    Import { path: PathBuf },
}
#[derive(Subcommand)]
pub enum PluginCommand {
    List,
    Enable { id: String },
    Disable { id: String },
    Inspect { id: String },
}
#[derive(Subcommand)]
pub enum Diag {
    Export {
        #[arg(default_value = "helios-diag.zip")]
        path: PathBuf,
    },
}

pub fn data_dir(explicit: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    if let Some(dir) = explicit.or_else(|| std::env::var_os("HELIOS_DATA_DIR").map(Into::into)) {
        return Ok(dir);
    }
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("Specify --data-dir")?);
    let mut candidates: Vec<_> = fs::read_dir(local.join("Packages"))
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

fn shell(action: Op) -> anyhow::Result<Value> {
    let name = helios_ipc::shell::shell_pipe_name(&helios_core::security::current_user_sid()?);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(8), async {
            const ERROR_PIPE_BUSY: i32 = 231;
            let mut client = loop {
                match ClientOptions::new().open(&name) {
                    Ok(client) => break client,
                    Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    Err(error) => return Err(error).context("Start Helios Desktop"),
                }
            };
            write_shell_async(
                &mut client,
                &ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, client: "helios-cli".into() },
            )
            .await?;
            if !matches!(
                read_shell_async(&mut client).await?,
                Some(ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, .. })
            ) {
                bail!("Incompatible desktop protocol");
            }
            write_shell_async(&mut client, &ShellMessage::Operator { action }).await?;
            loop {
                match read_shell_async(&mut client).await? {
                    Some(ShellMessage::OperatorResult { result, error: None }) => return Ok(result),
                    Some(ShellMessage::OperatorResult { error: Some(reason), .. }) => bail!("{reason}"),
                    Some(_) => continue,
                    None => bail!("Desktop disconnected. Check state before retrying."),
                }
            }
        })
        .await
        .context("Desktop did not confirm the command. Check state before retrying.")?
    })
}

pub fn status() -> Value {
    json!({"core":ask(None,Call::Health).ok(),"shell":shell(Op::Status).ok()})
}

pub fn workspace(command: Workspace) -> anyhow::Result<Value> {
    shell(match command {
        Workspace::List => Op::Workspaces,
        Workspace::Switch { id } => Op::Switch { id: (id != "desktop").then_some(id) },
        Workspace::Create { name } => Op::Create { name },
        Workspace::Rename { id, name } => Op::Rename { id, name },
        Workspace::Delete { id } => Op::Delete { id },
    })
}
pub fn wm(command: Wm) -> anyhow::Result<Value> {
    shell(match command {
        Wm::Toggle => Op::Toggle,
        Wm::Retile => Op::Retile,
        Wm::Layout { name } => Op::Layout { name },
    })
}
pub fn theme(dir: &Path, command: ThemeCommand) -> anyhow::Result<Value> {
    let file = dir.join(helios_theme::FILE_NAME);
    let selected = match command {
        ThemeCommand::List => return Ok(json!(helios_theme::PRESETS)),
        ThemeCommand::Set { name } => Theme::write_preset(&file, &name)?,
        ThemeCommand::Import { path } => Theme::import(&file, &path)?,
        ThemeCommand::Export { path } => {
            let current = Theme::load(&file)?;
            fs::File::create_new(path)?.write_all(current.to_json().as_bytes())?;
            current
        }
    };
    Ok(json!({"name":selected.name}))
}

pub fn plugin(command: PluginCommand) -> anyhow::Result<Value> {
    let list = ask(None, Call::ListPlugins)?;
    let (id, enabled) = match command {
        PluginCommand::List => return Ok(list),
        PluginCommand::Enable { id } => (id, Some(true)),
        PluginCommand::Disable { id } => (id, Some(false)),
        PluginCommand::Inspect { id } => (id, None),
    };
    let items: Vec<helios_ipc::PluginInfo> = serde_json::from_value(list)?;
    let info = items.into_iter().find(|p| p.id == id).context("Unknown plugin")?;
    let Some(enabled) = enabled else { return Ok(json!(info)) };
    if enabled && info.requested.iter().any(|key| !info.granted.contains(key)) {
        bail!("Review requested permissions in the Hub before enabling this plugin");
    }
    ask(None, Call::SetPluginEnabled { plugin: id, enabled, granted: info.granted })
}

pub(crate) fn sibling(name: &str) -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let here = exe.with_file_name(name);
    if here.is_file() {
        return Ok(here);
    }
    Ok(exe.with_file_name("HeliosDesktop").join(name))
}
/// The installed CLI is in HeliosDesktop, whereas its AI worker is in
/// HeliosCore. The unpackaged native build keeps both beside each other.
pub(crate) fn ai_worker_path() -> anyhow::Result<PathBuf> {
    Ok(ai_worker_at(&std::env::current_exe()?))
}

fn ai_worker_at(exe: &Path) -> PathBuf {
    let dir = exe.parent().unwrap_or_else(|| Path::new(""));
    if dir.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.eq_ignore_ascii_case("HeliosDesktop"))
        && let Some(root) = dir.parent()
    {
        return root.join("HeliosCore").join("helios-ai.exe");
    }
    let beside = dir.join("helios-ai.exe");
    if beside.is_file() { beside } else { dir.join("HeliosCore").join("helios-ai.exe") }
}

fn orphaned_windows() -> Option<bool> {
    match std::process::Command::new(sibling("helios-guard.exe").ok()?).arg("--check-parking").status().ok()?.code()? {
        0 => Some(false),
        20 => Some(true),
        _ => None,
    }
}

pub fn recover(dir: &Path, stale: bool) -> anyhow::Result<Value> {
    let mut command = std::process::Command::new(sibling("helios-guard.exe")?);
    command.args(["--recover", "--quiet", "--record"]).arg(dir.join("taskbar-guard.json"));
    if stale {
        command.args(["--only-stale", "--no-marker"]);
    }
    let exit = command.status().context("Install helios-guard.exe beside helios.exe or in HeliosDesktop")?;
    if !exit.success() {
        bail!("Guard could not verify recovery ({exit})")
    }
    Ok(json!({"guardExit":0,"staleOnly":stale}))
}

fn look_valid(value: &Value) -> bool {
    value["version"] == 1
        && ["fill", "text", "subtext", "accent"]
            .iter()
            .all(|k| value[*k].as_str().and_then(helios_theme::Color::parse).is_some())
        && value["island"]["shape"].is_string()
        && value["dock"]["shape"].is_string()
        && ["width", "height", "radius", "top"].iter().all(|k| value["island"][*k].is_number())
        && value["dock"]["gap"].is_number()
        && value["dock"].get("zoom").is_none_or(Value::is_boolean)
}

fn mcp_config_path() -> Option<PathBuf> {
    helios_ai::config::mcp_config_path().ok()
}

fn check_mcp_config_valid(path: &Path) -> Option<bool> {
    if matches!(path.try_exists(), Ok(false)) {
        return None;
    }
    Some(helios_ai::mcp::read_config(path).is_ok())
}

fn helios_ai_doctor(core_connected: bool) -> anyhow::Result<Value> {
    let installed = ai_worker_path()?.is_file();
    let status = if core_connected {
        ask(None, Call::Ai { request: helios_ipc::ai::AiRequest::GetStatus })
            .ok()
            .and_then(|value| serde_json::from_value::<helios_ipc::ai::AiStatus>(value).ok())
            .map(|ai| super::ai::status_label(&ai))
            .unwrap_or("unavailable")
    } else {
        "unavailable"
    };
    let mcp_config_valid = mcp_config_path().and_then(|path| check_mcp_config_valid(&path));
    Ok(json!({
        "installed": installed,
        "status": status,
        "mcpConfigValid": mcp_config_valid,
    }))
}

// Inspect only startup fields. Never launch the shell or invoke its quarantine-on-load path.
fn startup_settings(path: &Path) -> &'static str {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return "missing",
        Err(_) => return "unreadable",
    };
    use std::io::Read;
    let mut bytes = Vec::new();
    const LIMIT: u64 = 256 * 1024;
    if file.take(LIMIT + 1).read_to_end(&mut bytes).is_err() {
        return "unreadable";
    }
    if bytes.len() as u64 > LIMIT {
        return "too large";
    }
    let Ok(Value::Object(fields)) = serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
    else {
        return "invalid JSON object";
    };
    if ["windowed", "replaceTaskbar", "island", "nativeDock", "tiling", "desktopAltTab", "overviewSwipe"]
        .iter()
        .any(|k| fields.get(*k).is_some_and(|v| !v.is_boolean()))
        || fields.get("quickAccessShortcut").is_some_and(|v| !v.is_string())
        || fields.get("takeoverFailures").is_some_and(|v| v.as_u64().is_none_or(|n| n > 255))
    {
        return "invalid startup fields";
    }
    "readable"
}

pub fn doctor(dir: &Path, fix: bool) -> anyhow::Result<Value> {
    let file = dir.join(helios_theme::FILE_NAME);
    let record = dir.join("taskbar-guard.json");
    let repair = if fix {
        let created = Theme::ensure_file(&file)?;
        let guard = if record.exists() || orphaned_windows() == Some(true) { Some(recover(dir, true)?) } else { None };
        Some(json!({"createdMissingTheme":created,"guard":guard}))
    } else {
        None
    };
    let health = status();
    let core_connected = !health["core"].is_null();
    let look = dir.join("PixelPerch/helios-look.json");
    let plugins = ask(None, Call::ListPlugins)
        .ok()
        .and_then(|list| serde_json::from_value::<Vec<helios_ipc::PluginInfo>>(list).ok());
    let issues = plugins.map(|list| {
        list.into_iter()
            .filter(|p| {
                matches!(
                    p.state,
                    helios_ipc::PluginState::Invalid
                        | helios_ipc::PluginState::Faulted
                        | helios_ipc::PluginState::NeedsConsent
                ) || p.granted.iter().any(|grant| !p.requested.contains(grant))
            })
            .map(|p| p.id)
            .collect::<Vec<_>>()
    });
    let helios_ai = helios_ai_doctor(core_connected)?;
    Ok(json!({"shellConnected":!health["shell"].is_null(),"coreConnected":core_connected,
        "themeReadable":Theme::load(&file).is_ok(),"lookV1":look.exists().then(||fs::read(&look).ok().and_then(|b|serde_json::from_slice::<Value>(&b).ok()).is_some_and(|v|look_valid(&v))),
        "shellStartupSettings": startup_settings(&dir.join("shell-state.json")),
        "recoveryMarker":dir.join("taskbar-recovered.json").exists(),
        "quickAccessStatus":health["shell"]["quickAccessStatus"],
        "workAreaMatchesReserve":health["shell"]["workAreaMatchesReserve"],
        "quickAccessHotkey":health["shell"]["quickAccessHotkey"],"takeover":health["shell"]["takeover"],
        "orphanedWindows":orphaned_windows(), "guardInstalled":sibling("helios-guard.exe")?.is_file(),"guardRecord":record.exists(),
        "pixelperchInstalled":sibling("pixelperch.exe")?.is_file(),"pixelperch":health["shell"]["pixelperch"],
        "heliosAi":helios_ai,
        "pluginsNeedingReview":issues,"repair":repair}))
}

pub fn export(dir: &Path, path: &Path) -> anyhow::Result<Value> {
    let mut report = doctor(dir, false)?;
    // No raw log lines, panic payloads, third-party IDs, paths, or memory dumps.
    if let Some(list) = report["pluginsNeedingReview"].as_array() {
        report["pluginsNeedingReview"] = json!(list.len());
    }
    let log = dir.join("shell-crash.log");
    let mut counts = [0usize; 2];
    if log.metadata().is_ok_and(|m| m.len() <= 1024 * 1024) {
        for line in fs::read_to_string(log)?.lines() {
            if let Ok(v) = serde_json::from_str::<Value>(line)
                && v["event"] == "panic"
            {
                counts[usize::from(v["thread"] == "ui")] += 1;
            }
        }
    }
    let mut zip = zip::ZipWriter::new(fs::File::create_new(path)?);
    for (name, value) in [
        ("doctor.json", report),
        ("crashes.json", json!({"ui":counts[1],"worker":counts[0]})),
        (
            "environment.json",
            json!({"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"version":env!("CARGO_PKG_VERSION")}),
        ),
    ] {
        zip.start_file(
            name,
            zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )?;
        serde_json::to_writer_pretty(&mut zip, &value)?;
    }
    zip.finish()?;
    Ok(json!({"path":path}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("helios-cli-test-{}-{nanos}-{name}", std::process::id()))
    }

    #[test]
    fn doctor_checks_native_dock_without_changing_the_startup_file() {
        let path = unique_temp_path("shell-state.json");
        for (contents, expected) in [
            ("{}", "readable"),
            (r#"{"nativeDock":false}"#, "readable"),
            (r#"{"nativeDock":true,"overviewSwipe":false}"#, "readable"),
            (r#"{"nativeDock":"false"}"#, "invalid startup fields"),
            (r#"{"nativeDock":null}"#, "invalid startup fields"),
            (r#"{"overviewSwipe":1}"#, "invalid startup fields"),
        ] {
            fs::write(&path, contents).unwrap();
            assert_eq!(startup_settings(&path), expected);
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
        }
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn ai_worker_resolves_packaged_and_flat_layouts_without_false_presence() {
        let root = unique_temp_path("ai-layout");
        let desktop = root.join("HeliosDesktop");
        let core = root.join("HeliosCore");
        fs::create_dir_all(&desktop).unwrap();
        fs::create_dir_all(&core).unwrap();
        let packaged = core.join("helios-ai.exe");
        let cli = desktop.join("helios.exe");
        assert_eq!(ai_worker_at(&cli), packaged);
        assert!(!ai_worker_at(&cli).is_file());
        fs::write(&packaged, b"fixture").unwrap();
        assert!(ai_worker_at(&cli).is_file());
        assert_eq!(ai_worker_at(&root.join("helios.exe")), packaged);
        let flat = root.join("helios-ai.exe");
        fs::write(&flat, b"fixture").unwrap();
        assert_eq!(ai_worker_at(&root.join("helios.exe")), flat);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn mcp_config_validation_handles_absent_valid_and_invalid_files() {
        let missing = unique_temp_path("missing-mcp.json");
        assert_eq!(check_mcp_config_valid(&missing), None);

        let valid = unique_temp_path("valid-mcp.json");
        fs::write(&valid, r#"{"mcpServers":{}}"#).unwrap();
        assert_eq!(check_mcp_config_valid(&valid), Some(true));
        fs::write(&valid, r#"{"mcpServers":{"github":{}}}"#).unwrap();
        assert_eq!(check_mcp_config_valid(&valid), Some(false));
        fs::write(&valid, "\u{feff}{}").unwrap();
        assert_eq!(check_mcp_config_valid(&valid), Some(true));
        let _ = fs::remove_file(&valid);

        let array_json = unique_temp_path("array-mcp.json");
        fs::write(&array_json, r#"[]"#).unwrap();
        assert_eq!(check_mcp_config_valid(&array_json), Some(false));
        let _ = fs::remove_file(&array_json);

        let broken = unique_temp_path("broken-mcp.json");
        fs::write(&broken, "{not json").unwrap();
        assert_eq!(check_mcp_config_valid(&broken), Some(false));
        let _ = fs::remove_file(&broken);
    }
}
