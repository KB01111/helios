//! Runs real WebAssembly components: the Helios Focus plugin and a fixture that tries to escape or exhaust the
//! sandbox. Both are built for wasm32-wasip2 on first use (`rustup target add wasm32-wasip2`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use helios_permissions::{Capability, CapabilitySet, Grants};
use helios_plugin_host::{Manifest, PluginError, PluginHost};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Builds a guest crate once and returns its .wasm.
fn build_guest(crate_dir: &Path, artifact: &str) -> PathBuf {
    let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("guests");
    let status = Command::new(env!("CARGO"))
        .args(["build", "--release", "--target", "wasm32-wasip2", "--manifest-path"])
        .arg(crate_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .status()
        .expect("run cargo for the guest");
    assert!(status.success(), "building {artifact} failed; is the wasm32-wasip2 target installed?");
    target_dir.join("wasm32-wasip2/release").join(artifact)
}

fn focus_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_guest(&repo().join("plugins/focus"), "helios_focus.wasm"))
}

fn misbehaving_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        build_guest(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/misbehaving"), "misbehaving.wasm")
    })
}

/// Lays a plugin out the way Helios installs it: a folder with the manifest and plugin.wasm.
fn install(wasm: &Path, manifest: &str) -> (tempfile::TempDir, Manifest) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::copy(wasm, directory.path().join("plugin.wasm")).unwrap();
    std::fs::write(directory.path().join("helios-plugin.toml"), manifest).unwrap();
    let manifest = Manifest::load(directory.path()).unwrap();
    (directory, manifest)
}

fn host() -> PluginHost {
    PluginHost::new().unwrap()
}

fn no_grants(manifest: &Manifest) -> Grants {
    Grants::new(manifest.permissions.clone(), &CapabilitySet::new())
}

fn misbehaving_manifest() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/misbehaving/helios-plugin.toml"))
        .unwrap()
}

#[test]
fn focus_plugin_runs_commands_and_renders_widgets() {
    let manifest_text = std::fs::read_to_string(repo().join("plugins/focus/helios-plugin.toml")).unwrap();
    let (directory, manifest) = install(focus_wasm(), &manifest_text);
    let host = host();
    let grants = no_grants(&manifest);
    let mut plugin = host.load(directory.path(), manifest, grants).unwrap();
    assert!(!plugin.is_running(), "plugins start on demand");

    let commands = plugin.commands().unwrap();
    assert!(commands.iter().any(|command| command.id == "focus.start" && command.plugin == "helios.focus"));
    assert!(plugin.is_running());

    // Idle sessions keep the bar empty.
    assert_eq!(plugin.render("dynamic_bar").unwrap(), None);
    assert_eq!(plugin.invoke("focus.start", r#"{"minutes": 50}"#).unwrap(), "Focus session started: 50 minutes");

    let bar = plugin.render("dynamic_bar").unwrap().expect("a running session shows in the bar");
    let time = bar.nodes.iter().find(|node| node.key == "time").unwrap();
    assert!(time.text.as_deref().unwrap().starts_with("50:00") || time.text.as_deref().unwrap().starts_with("49:5"));
    assert_eq!(bar.refresh_after_ms, Some(1000));

    let island = plugin.render("island").unwrap().unwrap();
    assert!(island.nodes.iter().any(|node| node.action.as_deref() == Some("focus.toggle")));
    assert_eq!(plugin.invoke("focus.toggle", "null").unwrap(), "Focus session paused");
    assert_eq!(plugin.invoke("focus.stop", "null").unwrap(), "Focus session ended");
    assert!(plugin.invoke("focus.toggle", "null").is_err());

    let stats = plugin.stats();
    assert_eq!(stats.instantiations, 1);
    assert!(stats.fuel_consumed > 0);
    assert!(stats.peak_memory_bytes > 0 && stats.peak_memory_bytes <= 8 * 1024 * 1024);
    // A command that returns an error is a normal result; failures count traps and budget overruns only.
    assert_eq!(stats.failures, 0);

    plugin.stop();
    assert!(!plugin.is_running());
}

#[test]
fn runaway_plugin_is_interrupted_and_recovers() {
    let (directory, manifest) = install(misbehaving_wasm(), &misbehaving_manifest());
    let host = host();
    let grants = no_grants(&manifest);
    let mut plugin = host.load(directory.path(), manifest, grants).unwrap();

    let started = Instant::now();
    let error = plugin.invoke("spin", "null").unwrap_err();
    assert!(matches!(error, PluginError::BudgetExceeded(40)), "{error}");
    assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
    assert!(!plugin.is_running(), "a trapped instance is discarded");

    // The next call gets a fresh instance.
    assert_eq!(plugin.invoke("ok", "null").unwrap(), "fine");
    assert_eq!(plugin.stats().instantiations, 2);
}

#[test]
fn memory_limit_is_enforced() {
    let (directory, manifest) = install(misbehaving_wasm(), &misbehaving_manifest());
    let host = host();
    let grants = no_grants(&manifest);
    let mut plugin = host.load(directory.path(), manifest, grants).unwrap();
    let error = plugin.invoke("hog", "null").unwrap_err();
    assert!(matches!(error, PluginError::MemoryExceeded(16)), "{error}");
    assert!(plugin.stats().peak_memory_bytes <= 16 * 1024 * 1024);
}

#[test]
fn sandbox_has_no_files_network_or_environment() {
    let (directory, manifest) = install(misbehaving_wasm(), &misbehaving_manifest());
    let host = host();
    let grants = no_grants(&manifest);
    let mut plugin = host.load(directory.path(), manifest, grants).unwrap();
    // These come back as the guest's own Err results, not traps: the calls simply fail inside the sandbox.
    let file = plugin.invoke("read", "null").unwrap_err().to_string();
    assert!(file.contains("filesystem denied"), "{file}");
    let net = plugin.invoke("net", "null").unwrap_err().to_string();
    assert!(net.contains("network denied"), "{net}");
    assert_eq!(plugin.invoke("env", "null").unwrap(), "0 variables");
}

#[test]
fn repeated_crashes_fault_the_plugin() {
    let (directory, manifest) = install(misbehaving_wasm(), &misbehaving_manifest());
    let host = host();
    let grants = no_grants(&manifest);
    let mut plugin = host.load(directory.path(), manifest, grants).unwrap();
    for _ in 0..3 {
        assert!(matches!(plugin.invoke("crash", "null").unwrap_err(), PluginError::Trapped(_)));
    }
    assert!(plugin.is_faulted());
    assert!(matches!(plugin.invoke("ok", "null").unwrap_err(), PluginError::Faulted));
    plugin.reset_faults();
    assert_eq!(plugin.invoke("ok", "null").unwrap(), "fine");
}

#[test]
fn invalid_widgets_are_rejected() {
    let (directory, manifest) = install(misbehaving_wasm(), &misbehaving_manifest());
    let host = host();
    let grants = no_grants(&manifest);
    let mut plugin = host.load(directory.path(), manifest, grants).unwrap();
    assert!(matches!(plugin.render("island").unwrap_err(), PluginError::InvalidWidget(_)));
    assert!(matches!(plugin.render("workspace").unwrap_err(), PluginError::InvalidWidget(_)));
}

#[test]
fn failing_init_is_reported() {
    let text = format!("{}\n[config]\nfail_init = \"yes\"\n", misbehaving_manifest());
    let (directory, manifest) = install(misbehaving_wasm(), &text);
    let host = host();
    let grants = no_grants(&manifest);
    let mut plugin = host.load(directory.path(), manifest, grants).unwrap();
    assert!(
        matches!(plugin.invoke("ok", "null").unwrap_err(), PluginError::InitFailed(message) if message == "refusing to start")
    );
}

#[test]
fn integrity_and_consent_are_checked_before_compiling() {
    let tampered = format!("{}\n[integrity]\nsha256 = \"{}\"\n", misbehaving_manifest(), "0".repeat(64));
    let (directory, manifest) = install(misbehaving_wasm(), &tampered);
    let grants = no_grants(&manifest);
    assert!(matches!(host().load(directory.path(), manifest, grants), Err(PluginError::IntegrityMismatch)));

    let wants_notifications =
        misbehaving_manifest().replace("[resources]", "[permissions]\nnotifications = true\n\n[resources]");
    let (directory, manifest) = install(misbehaving_wasm(), &wants_notifications);
    let grants = no_grants(&manifest);
    assert!(matches!(host().load(directory.path(), manifest.clone(), grants), Err(PluginError::NeedsConsent)));

    // With the grant, notification nodes become legal.
    let granted: CapabilitySet = [Capability::Notifications].into_iter().collect();
    let grants = Grants::new(manifest.permissions.clone(), &granted);
    let mut plugin = host().load(directory.path(), manifest, grants).unwrap();
    assert!(plugin.render("island").unwrap().is_some());
}

#[test]
fn garbage_modules_are_invalid() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("plugin.wasm"), b"\0asm not really").unwrap();
    let manifest = Manifest::parse(&misbehaving_manifest()).unwrap();
    let grants = no_grants(&manifest);
    assert!(matches!(host().load(directory.path(), manifest, grants), Err(PluginError::InvalidModule(_))));
}
