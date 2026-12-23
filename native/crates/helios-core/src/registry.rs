//! Installed plugins, their user settings, and their lifecycle.
//!
//! Plugins come from two folders: the bundled folder inside the Helios package (first-party, read-only) and the
//! user folder under LocalState. Each plugin lives in its own subfolder with a `helios-plugin.toml`.
//!
//! Enabled state and permission grants are stored in `plugins.json`, written atomically (temp file and rename) so
//! a crash mid-write never loses them. Bundled plugins that request no permissions are enabled by default;
//! everything else starts disabled until the user turns it on and grants what it asks for.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use helios_ipc::ai::AI_PLUGIN_ID;
use helios_ipc::{PluginInfo, PluginState, PluginStats, ResourceState};
use helios_permissions::{Capability, CapabilitySet, Grants};
use helios_plugin_host::{MANIFEST_FILE, Manifest, Plugin, PluginError, PluginHost};
use serde::{Deserialize, Serialize};

fn native_settings_key(id: &str) -> String {
    format!("native:{id}")
}

const SETTINGS_FILE: &str = "plugins.json";
const MAX_PLUGINS: usize = 64;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Settings {
    version: u32,
    plugins: BTreeMap<String, PluginSettings>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct PluginSettings {
    enabled: bool,
    #[serde(default)]
    granted: CapabilitySet,
}

struct WasmSlot {
    directory: PathBuf,
    manifest: Result<Manifest, String>,
    plugin: Option<Plugin>,
}

enum SlotKind {
    Wasm(Box<WasmSlot>),
    Native { id: String, name: String, version: String, description: String, running: bool },
}

pub struct Slot {
    pub bundled: bool,
    kind: SlotKind,
    enabled: bool,
    granted: CapabilitySet,
    suspended: bool,
    error: Option<String>,
    /// Stats survive restarts of the instance; kept here when the Plugin is dropped.
    stats: PluginStats,
}

impl Slot {
    pub fn is_native(&self) -> bool {
        matches!(self.kind, SlotKind::Native { .. })
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn error(&self) -> Option<&str> {
        match &self.kind {
            SlotKind::Wasm(wasm) => wasm.manifest.as_ref().err().map(String::as_str).or(self.error.as_deref()),
            SlotKind::Native { .. } => self.error.as_deref(),
        }
    }

    pub fn set_native_running(&mut self, is_running: bool, error: Option<String>) {
        if let SlotKind::Native { running, .. } = &mut self.kind {
            *running = is_running;
            self.error = error;
        }
    }

    fn is_running(&self) -> bool {
        match &self.kind {
            SlotKind::Wasm(wasm) => wasm.plugin.as_ref().is_some_and(Plugin::is_running),
            SlotKind::Native { running, .. } => *running,
        }
    }

    fn grants(&self) -> Option<Grants> {
        match &self.kind {
            SlotKind::Wasm(wasm) => {
                wasm.manifest.as_ref().ok().map(|manifest| Grants::new(manifest.permissions.clone(), &self.granted))
            }
            SlotKind::Native { .. } => None,
        }
    }

    pub fn state(&self) -> PluginState {
        match &self.kind {
            SlotKind::Wasm(wasm) => match &wasm.manifest {
                Err(_) => PluginState::Invalid,
                Ok(_) if !self.enabled => PluginState::Disabled,
                Ok(_) if !self.grants().is_some_and(|grants| grants.is_complete()) => PluginState::NeedsConsent,
                Ok(_) if wasm.plugin.as_ref().is_some_and(Plugin::is_faulted) => PluginState::Faulted,
                Ok(_) if self.error.is_some() && wasm.plugin.is_none() => PluginState::Invalid,
                Ok(_) if self.suspended => PluginState::Suspended,
                Ok(_) if wasm.plugin.as_ref().is_some_and(Plugin::is_running) => PluginState::Running,
                Ok(_) => PluginState::Ready,
            },
            SlotKind::Native { running, .. } => {
                if !self.enabled {
                    PluginState::Disabled
                } else if self.suspended {
                    PluginState::Suspended
                } else if *running {
                    PluginState::Running
                } else {
                    PluginState::Ready
                }
            }
        }
    }

    pub fn info(&self) -> PluginInfo {
        match &self.kind {
            SlotKind::Wasm(wasm) => {
                let (id, name, version, description, runtime, requested, surfaces) = match &wasm.manifest {
                    Ok(manifest) => (
                        manifest.id.clone(),
                        manifest.name.clone(),
                        manifest.version.clone(),
                        manifest.description.clone(),
                        manifest.runtime.as_str().to_owned(),
                        manifest.permissions.iter().map(|c| c.key().to_owned()).collect(),
                        manifest.surfaces.clone(),
                    ),
                    Err(_) => {
                        let folder = wasm
                            .directory
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        (folder.clone(), folder, String::new(), String::new(), String::new(), Vec::new(), Vec::new())
                    }
                };
                PluginInfo {
                    id,
                    name,
                    version,
                    description,
                    runtime,
                    bundled: self.bundled,
                    state: self.state(),
                    requested,
                    granted: self.granted.iter().map(|c| c.key().to_owned()).collect(),
                    surfaces,
                    error: wasm.manifest.as_ref().err().cloned().or_else(|| self.error.clone()),
                    stats: wasm
                        .plugin
                        .as_ref()
                        .map(|plugin| plugin.stats().clone())
                        .unwrap_or_else(|| self.stats.clone()),
                }
            }
            SlotKind::Native { id, name, version, description, .. } => PluginInfo {
                id: id.clone(),
                name: name.clone(),
                version: version.clone(),
                description: description.clone(),
                runtime: "native".to_owned(),
                bundled: self.bundled,
                state: self.state(),
                requested: Vec::new(),
                granted: Vec::new(),
                surfaces: Vec::new(),
                error: self.error.clone(),
                stats: self.stats.clone(),
            },
        }
    }

    /// Runs `f` against a live WASM plugin, loading it on first use.
    pub fn with_plugin<R>(
        &mut self,
        host: &PluginHost,
        f: impl FnOnce(&mut Plugin) -> Result<R, PluginError>,
    ) -> Result<R, SlotError> {
        if self.is_native() {
            return Err(SlotError::NativeUnsupported);
        }
        match self.state() {
            PluginState::Invalid => return Err(SlotError::Invalid(self.info().error.unwrap_or_default())),
            PluginState::Disabled => return Err(SlotError::Disabled),
            PluginState::NeedsConsent => return Err(SlotError::NeedsConsent),
            PluginState::Suspended => return Err(SlotError::Suspended),
            PluginState::Faulted => return Err(SlotError::Plugin(PluginError::Faulted)),
            PluginState::Ready | PluginState::Running => {}
        }
        let grants = self.grants().expect("manifest is valid");
        let SlotKind::Wasm(wasm) = &mut self.kind else {
            return Err(SlotError::NativeUnsupported);
        };
        if wasm.plugin.is_none() {
            let manifest = wasm.manifest.clone().map_err(SlotError::Invalid)?;
            match host.load(&wasm.directory, manifest, grants) {
                Ok(loaded) => wasm.plugin = Some(loaded),
                Err(error) => {
                    // Loading failures (bad module, integrity) are permanent until the files change.
                    self.error = Some(error.to_string());
                    return Err(SlotError::Plugin(error));
                }
            }
        }
        let loaded = wasm.plugin.as_mut().expect("loaded above");
        let result = f(loaded).map_err(SlotError::Plugin);
        self.stats = loaded.stats().clone();
        result
    }

    /// Frees the plugin's instance and memory. Stats are kept.
    pub fn stop(&mut self) {
        match &mut self.kind {
            SlotKind::Wasm(wasm) => {
                if let Some(plugin) = &mut wasm.plugin {
                    self.stats = plugin.stats().clone();
                    plugin.stop();
                }
            }
            SlotKind::Native { running, .. } => {
                *running = false;
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SlotError {
    #[error("the plugin is invalid: {0}")]
    Invalid(String),
    #[error("the plugin is turned off")]
    Disabled,
    #[error("the plugin needs permissions you have not granted")]
    NeedsConsent,
    #[error("the plugin is suspended while a game is running")]
    Suspended,
    #[error("native plugins do not support WASM invoke/render; use the native plugin method")]
    NativeUnsupported,
    #[error(transparent)]
    Plugin(PluginError),
}

impl SlotError {
    pub fn code(&self) -> helios_ipc::ErrorCode {
        use helios_ipc::ErrorCode;
        match self {
            SlotError::Invalid(_) => ErrorCode::PluginFailed,
            SlotError::Disabled => ErrorCode::Disabled,
            SlotError::NeedsConsent => ErrorCode::PermissionDenied,
            SlotError::Suspended => ErrorCode::Suspended,
            SlotError::NativeUnsupported => ErrorCode::InvalidRequest,
            SlotError::Plugin(error) => error.code(),
        }
    }
}

pub struct Registry {
    state_directory: PathBuf,
    safe_mode: bool,
    slots: HashMap<String, Arc<Mutex<Slot>>>,
    order: Vec<String>,
    settings: Settings,
}

impl Registry {
    /// Scans both folders and registers built-in native plugins.
    ///
    /// In safe mode only bundled WASM plugins load; user plugins and native AI stay off.
    pub fn scan(bundled: Option<&Path>, user: Option<&Path>, state_directory: &Path, safe_mode: bool) -> Registry {
        let settings = read_settings(&state_directory.join(SETTINGS_FILE));
        let mut registry = Registry {
            state_directory: state_directory.to_owned(),
            safe_mode,
            slots: HashMap::new(),
            order: Vec::new(),
            settings,
        };
        registry.scan_folder(bundled, true, safe_mode);
        registry.add_builtin_native(safe_mode);
        registry.scan_folder(user, false, safe_mode);
        registry
    }

    fn scan_folder(&mut self, root: Option<&Path>, is_bundled: bool, safe_mode: bool) {
        let Some(root) = root else { return };
        let Ok(entries) = std::fs::read_dir(root) else { return };
        let mut folders: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .filter(|path| path.join(MANIFEST_FILE).is_file())
            .collect();
        folders.sort();
        for directory in folders {
            if self.order.len() >= MAX_PLUGINS {
                tracing::warn!("ignoring plugins beyond the first {MAX_PLUGINS}");
                break;
            }
            self.add(directory, is_bundled, safe_mode);
        }
    }

    fn add_builtin_native(&mut self, safe_mode: bool) {
        if self.slots.contains_key(AI_PLUGIN_ID) {
            return;
        }
        let saved = self.settings.plugins.get(&native_settings_key(AI_PLUGIN_ID)).cloned();
        // Built-in Helios AI is opt-in (disabled by default) and NEVER auto-starts in Safe Mode.
        let enabled = saved.as_ref().is_some_and(|s| s.enabled) && !safe_mode;
        let slot = Slot {
            bundled: true,
            kind: SlotKind::Native {
                id: AI_PLUGIN_ID.to_owned(),
                name: "Helios AI".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                description: "Built-in AI assistant and MCP host".to_owned(),
                running: false,
            },
            enabled,
            granted: saved.map(|s| s.granted).unwrap_or_default(),
            suspended: false,
            error: safe_mode.then(|| "Safe mode: Helios AI is disabled".to_owned()),
            stats: PluginStats::default(),
        };
        self.order.push(AI_PLUGIN_ID.to_owned());
        self.slots.insert(AI_PLUGIN_ID.to_owned(), Arc::new(Mutex::new(slot)));
    }

    fn add(&mut self, directory: PathBuf, bundled: bool, safe_mode: bool) {
        let manifest = Manifest::load(&directory).map_err(|error| error.to_string());
        let id = match &manifest {
            Ok(manifest) => manifest.id.clone(),
            Err(error) => {
                tracing::warn!(directory = %directory.display(), "invalid plugin manifest: {error}");
                format!("invalid.{}", self.order.len())
            }
        };
        if self.slots.contains_key(&id) {
            // A user plugin cannot shadow a bundled or built-in native plugin.
            tracing::warn!(%id, directory = %directory.display(), "duplicate plugin id ignored");
            return;
        }
        let saved = self.settings.plugins.get(&id).cloned();
        let requests_nothing = manifest.as_ref().is_ok_and(|manifest| manifest.permissions.is_empty());
        let enabled = match saved.as_ref() {
            Some(saved) => saved.enabled,
            None => bundled && requests_nothing,
        } && !(safe_mode && !bundled);
        let slot = Slot {
            bundled,
            kind: SlotKind::Wasm(Box::new(WasmSlot { directory, manifest, plugin: None })),
            enabled,
            granted: saved.map(|saved| saved.granted).unwrap_or_default(),
            suspended: false,
            error: (safe_mode && !bundled).then(|| "Safe mode: third-party plugins are off".to_owned()),
            stats: PluginStats::default(),
        };
        self.order.push(id.clone());
        self.slots.insert(id, Arc::new(Mutex::new(slot)));
    }

    pub fn get(&self, id: &str) -> Option<Arc<Mutex<Slot>>> {
        self.slots.get(id).cloned()
    }

    pub fn ids(&self) -> &[String] {
        &self.order
    }

    pub fn infos(&self) -> Vec<PluginInfo> {
        self.order.iter().map(|id| lock(&self.slots[id]).info()).collect()
    }

    pub fn running(&self) -> u32 {
        self.slots.values().filter(|slot| lock(slot).is_running()).count() as u32
    }

    /// Turns a plugin on or off. Enabling stores the user's grants; disabling drops the instance immediately.
    pub fn set_enabled(&mut self, id: &str, enabled: bool, granted: &[String]) -> Result<PluginInfo, String> {
        let slot = self.get(id).ok_or_else(|| format!("no plugin with id {id}"))?;
        let mut slot = lock(&slot);
        if slot.is_native() && enabled && self.safe_mode {
            return Err(format!("{id} cannot be enabled in safe mode"));
        }
        let mut set = CapabilitySet::new();
        for key in granted {
            set.insert(Capability::from_key(key).ok_or_else(|| format!("unknown permission {key}"))?);
        }
        // A failed persistence attempt must not change the live sandbox or its permissions.
        let mut settings = self.settings.clone();
        settings.version = 1;
        let granted = if enabled { set.clone() } else { slot.granted.clone() };
        let key = if slot.is_native() { native_settings_key(id) } else { id.to_owned() };
        settings.plugins.insert(key, PluginSettings { enabled, granted });
        write_settings(&self.state_directory.join(SETTINGS_FILE), &settings).map_err(|error| error.to_string())?;
        self.settings = settings;
        slot.enabled = enabled;
        if enabled {
            slot.granted = set;
            slot.error = None;
            if let SlotKind::Wasm(wasm) = &mut slot.kind
                && let Some(plugin) = &mut wasm.plugin
            {
                plugin.reset_faults();
            }
        }
        // Grants may have changed, so the next use loads a fresh instance with the new set.
        match &mut slot.kind {
            SlotKind::Wasm(wasm) => wasm.plugin = None,
            SlotKind::Native { running, .. } => {
                if !enabled {
                    *running = false;
                }
            }
        }
        Ok(slot.info())
    }

    /// Applies the shell's session state. Returns the ids whose state changed.
    pub fn apply_policy(&self, state: ResourceState) -> Vec<String> {
        let mut changed = Vec::new();
        for id in &self.order {
            let mut slot = lock(&self.slots[id]);
            let suspend_during_gaming = match &slot.kind {
                SlotKind::Wasm(wasm) => wasm.manifest.as_ref().is_ok_and(|manifest| manifest.suspend_during_gaming),
                SlotKind::Native { .. } => false,
            };
            let suspend = state == ResourceState::Recovery && !slot.bundled
                || state.suspends_gaming_plugins() && suspend_during_gaming;
            if suspend != slot.suspended {
                slot.suspended = suspend;
                if suspend {
                    slot.stop(); // Releases the plugin's memory for the length of the game.
                }
                changed.push(id.clone());
            }
        }
        changed
    }
}

pub fn lock(slot: &Mutex<Slot>) -> std::sync::MutexGuard<'_, Slot> {
    // A panic while holding a slot cannot corrupt it in a way that matters more than losing the shell's plugins.
    slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn read_settings(path: &Path) -> Settings {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            tracing::warn!("{} is damaged and was reset: {error}", path.display());
            let _ = std::fs::rename(path, path.with_extension("json.corrupt"));
            Settings::default()
        }),
        Err(_) => Settings::default(),
    }
}

fn write_settings(path: &Path, settings: &Settings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, serde_json::to_vec_pretty(settings)?)?;
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str =
        "[plugin]\nid = \"%ID%\"\nname = \"N\"\nversion = \"1.0.0\"\napi_version = \"1\"\nruntime = \"wasm\"\n";

    fn plugin(root: &Path, id: &str, extra: &str) {
        let directory = root.join(id);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join(MANIFEST_FILE), MANIFEST.replace("%ID%", id) + extra).unwrap();
    }

    fn state(registry: &Registry, id: &str) -> PluginState {
        lock(&registry.get(id).unwrap()).state()
    }

    #[test]
    fn defaults_and_persistence() {
        let temp = tempfile::tempdir().unwrap();
        let (bundled, user, state_dir) = (temp.path().join("b"), temp.path().join("u"), temp.path().join("s"));
        plugin(&bundled, "helios.quiet", "");
        plugin(&bundled, "helios.loud", "[permissions]\nnotifications = true\n");
        plugin(&user, "someone.widget", "");
        std::fs::create_dir_all(user.join("broken")).unwrap();
        std::fs::write(user.join("broken").join(MANIFEST_FILE), "nonsense").unwrap();

        let mut registry = Registry::scan(Some(&bundled), Some(&user), &state_dir, false);
        assert_eq!(state(&registry, "helios.quiet"), PluginState::Ready);
        assert_eq!(state(&registry, "helios.loud"), PluginState::Disabled, "permissions need consent first");
        assert_eq!(state(&registry, "someone.widget"), PluginState::Disabled, "third-party plugins start off");
        assert!(registry.infos().iter().any(|info| info.state == PluginState::Invalid));

        registry.set_enabled("helios.loud", true, &[]).unwrap();
        assert_eq!(state(&registry, "helios.loud"), PluginState::NeedsConsent);
        registry.set_enabled("helios.loud", true, &["notifications".into()]).unwrap();
        assert_eq!(state(&registry, "helios.loud"), PluginState::Ready);
        registry.set_enabled("someone.widget", true, &[]).unwrap();
        assert!(registry.set_enabled("someone.widget", true, &["kernel".into()]).is_err());

        let reopened = Registry::scan(Some(&bundled), Some(&user), &state_dir, false);
        assert_eq!(state(&reopened, "helios.loud"), PluginState::Ready);
        assert_eq!(state(&reopened, "someone.widget"), PluginState::Ready);

        let safe = Registry::scan(Some(&bundled), Some(&user), &state_dir, true);
        assert_eq!(state(&safe, "someone.widget"), PluginState::Disabled, "safe mode keeps user plugins off");
        assert_eq!(state(&safe, "helios.loud"), PluginState::Ready);
    }

    #[test]
    fn failed_write_leaves_the_live_plugin_disabled() {
        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path().join("blocked");
        std::fs::write(&state_dir, "not a directory").unwrap();
        plugin(temp.path(), "sample.widget", "");
        let mut registry = Registry::scan(None, Some(temp.path()), &state_dir, false);
        assert!(registry.set_enabled("sample.widget", true, &[]).is_err());
        assert_eq!(state(&registry, "sample.widget"), PluginState::Disabled);
        assert!(registry.settings.plugins.is_empty());
    }

    #[test]
    fn games_suspend_only_plugins_that_ask() {
        let temp = tempfile::tempdir().unwrap();
        plugin(temp.path(), "helios.stays", "[lifecycle]\nsuspend_during_gaming = false\n");
        plugin(temp.path(), "helios.sleeps", "");
        let registry = Registry::scan(Some(temp.path()), None, &temp.path().join("s"), false);
        assert_eq!(registry.apply_policy(ResourceState::Game), vec!["helios.sleeps".to_owned()]);
        assert_eq!(state(&registry, "helios.sleeps"), PluginState::Suspended);
        assert_eq!(state(&registry, "helios.stays"), PluginState::Ready);
        assert_eq!(registry.apply_policy(ResourceState::Foreground), vec!["helios.sleeps".to_owned()]);
        assert_eq!(state(&registry, "helios.sleeps"), PluginState::Ready);
    }

    #[test]
    fn damaged_settings_are_reset() {
        let temp = tempfile::tempdir().unwrap();
        plugin(temp.path(), "helios.quiet", "");
        let state_dir = temp.path().join("s");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(state_dir.join(SETTINGS_FILE), "{not json").unwrap();
        let registry = Registry::scan(Some(temp.path()), None, &state_dir, false);
        assert_eq!(state(&registry, "helios.quiet"), PluginState::Ready);
        assert!(state_dir.join("plugins.json.corrupt").exists());
    }

    #[test]
    fn helios_ai_native_plugin_defaults_persistence_and_safe_mode() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("u");
        let state_dir = temp.path().join("s");
        // Attempt to shadow helios.ai with a user plugin must be ignored.
        plugin(&user, AI_PLUGIN_ID, "");
        let mut legacy = Settings::default();
        legacy.plugins.insert(AI_PLUGIN_ID.into(), PluginSettings { enabled: true, granted: CapabilitySet::new() });
        write_settings(&state_dir.join(SETTINGS_FILE), &legacy).unwrap();

        let mut registry = Registry::scan(None, Some(&user), &state_dir, false);
        let info = lock(&registry.get(AI_PLUGIN_ID).unwrap()).info();
        assert_eq!(info.id, AI_PLUGIN_ID);
        assert_eq!(info.name, "Helios AI");
        assert_eq!(info.runtime, "native");
        assert!(info.bundled);
        assert_eq!(info.state, PluginState::Disabled, "helios.ai must start disabled by default");

        // Native slot rejects WASM with_plugin cleanly.
        let host = PluginHost::new().unwrap();
        let wasm_err = lock(&registry.get(AI_PLUGIN_ID).unwrap()).with_plugin(&host, |p| p.commands());
        assert!(matches!(wasm_err, Err(SlotError::NativeUnsupported)));

        // Enable persists in plugins.json.
        let enabled_info = registry.set_enabled(AI_PLUGIN_ID, true, &[]).unwrap();
        assert_eq!(enabled_info.state, PluginState::Ready);

        let reopened = Registry::scan(None, Some(&user), &state_dir, false);
        assert_eq!(state(&reopened, AI_PLUGIN_ID), PluginState::Ready);

        // Safe mode forces helios.ai disabled and refuses enabling it.
        let mut safe = Registry::scan(None, Some(&user), &state_dir, true);
        assert_eq!(state(&safe, AI_PLUGIN_ID), PluginState::Disabled);
        assert!(safe.set_enabled(AI_PLUGIN_ID, true, &[]).is_err());
        assert_eq!(state(&safe, AI_PLUGIN_ID), PluginState::Disabled);

        // Disabling persists back to plugins.json.
        let mut registry2 = Registry::scan(None, Some(&user), &state_dir, false);
        let disabled_info = registry2.set_enabled(AI_PLUGIN_ID, false, &[]).unwrap();
        assert_eq!(disabled_info.state, PluginState::Disabled);
        let reopened2 = Registry::scan(None, Some(&user), &state_dir, false);
        assert_eq!(state(&reopened2, AI_PLUGIN_ID), PluginState::Disabled);
    }
}
