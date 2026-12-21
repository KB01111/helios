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

use helios_ipc::{PluginInfo, PluginState, PluginStats, ResourceState};
use helios_permissions::{Capability, CapabilitySet, Grants};
use helios_plugin_host::{MANIFEST_FILE, Manifest, Plugin, PluginError, PluginHost};
use serde::{Deserialize, Serialize};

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

pub struct Slot {
    pub directory: PathBuf,
    pub bundled: bool,
    pub manifest: Result<Manifest, String>,
    enabled: bool,
    granted: CapabilitySet,
    plugin: Option<Plugin>,
    suspended: bool,
    error: Option<String>,
    /// Stats survive restarts of the instance; kept here when the Plugin is dropped.
    stats: PluginStats,
}

impl Slot {
    fn grants(&self) -> Option<Grants> {
        self.manifest.as_ref().ok().map(|manifest| Grants::new(manifest.permissions.clone(), &self.granted))
    }

    pub fn state(&self) -> PluginState {
        match &self.manifest {
            Err(_) => PluginState::Invalid,
            Ok(_) if !self.enabled => PluginState::Disabled,
            Ok(_) if !self.grants().is_some_and(|grants| grants.is_complete()) => PluginState::NeedsConsent,
            Ok(_) if self.plugin.as_ref().is_some_and(Plugin::is_faulted) => PluginState::Faulted,
            Ok(_) if self.error.is_some() && self.plugin.is_none() => PluginState::Invalid,
            Ok(_) if self.suspended => PluginState::Suspended,
            Ok(_) if self.plugin.as_ref().is_some_and(Plugin::is_running) => PluginState::Running,
            Ok(_) => PluginState::Ready,
        }
    }

    pub fn info(&self) -> PluginInfo {
        let (id, name, version, description, runtime, requested, surfaces) = match &self.manifest {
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
                let folder =
                    self.directory.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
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
            error: self.manifest.as_ref().err().cloned().or_else(|| self.error.clone()),
            stats: self.plugin.as_ref().map(|plugin| plugin.stats().clone()).unwrap_or_else(|| self.stats.clone()),
        }
    }

    /// Runs `f` against a live plugin, loading it on first use.
    pub fn with_plugin<R>(
        &mut self,
        host: &PluginHost,
        f: impl FnOnce(&mut Plugin) -> Result<R, PluginError>,
    ) -> Result<R, SlotError> {
        match self.state() {
            PluginState::Invalid => return Err(SlotError::Invalid(self.info().error.unwrap_or_default())),
            PluginState::Disabled => return Err(SlotError::Disabled),
            PluginState::NeedsConsent => return Err(SlotError::NeedsConsent),
            PluginState::Suspended => return Err(SlotError::Suspended),
            PluginState::Faulted => return Err(SlotError::Plugin(PluginError::Faulted)),
            PluginState::Ready | PluginState::Running => {}
        }
        if self.plugin.is_none() {
            let manifest = self.manifest.clone().map_err(SlotError::Invalid)?;
            let grants = self.grants().expect("manifest is valid");
            match host.load(&self.directory, manifest, grants) {
                Ok(plugin) => self.plugin = Some(plugin),
                Err(error) => {
                    // Loading failures (bad module, integrity) are permanent until the files change.
                    self.error = Some(error.to_string());
                    return Err(SlotError::Plugin(error));
                }
            }
        }
        let plugin = self.plugin.as_mut().expect("loaded above");
        let result = f(plugin).map_err(SlotError::Plugin);
        self.stats = plugin.stats().clone();
        result
    }

    /// Frees the plugin's instance and memory. Stats are kept.
    pub fn stop(&mut self) {
        if let Some(plugin) = &mut self.plugin {
            self.stats = plugin.stats().clone();
            plugin.stop();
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
            SlotError::Plugin(error) => error.code(),
        }
    }
}

pub struct Registry {
    state_directory: PathBuf,
    slots: HashMap<String, Arc<Mutex<Slot>>>,
    order: Vec<String>,
    settings: Settings,
}

impl Registry {
    /// Scans both folders. In safe mode only bundled plugins load; user plugins are listed but stay off.
    pub fn scan(bundled: Option<&Path>, user: Option<&Path>, state_directory: &Path, safe_mode: bool) -> Registry {
        let settings = read_settings(&state_directory.join(SETTINGS_FILE));
        let mut registry = Registry {
            state_directory: state_directory.to_owned(),
            slots: HashMap::new(),
            order: Vec::new(),
            settings,
        };
        for (root, is_bundled) in [(bundled, true), (user, false)] {
            let Some(root) = root else { continue };
            let Ok(entries) = std::fs::read_dir(root) else { continue };
            let mut folders: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path())
                .filter(|path| path.join(MANIFEST_FILE).is_file())
                .collect();
            folders.sort();
            for directory in folders {
                if registry.order.len() >= MAX_PLUGINS {
                    tracing::warn!("ignoring plugins beyond the first {MAX_PLUGINS}");
                    break;
                }
                registry.add(directory, is_bundled, safe_mode);
            }
        }
        registry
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
            // A user plugin cannot shadow a bundled one (bundled folders are scanned first).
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
            directory,
            bundled,
            manifest,
            enabled,
            granted: saved.map(|saved| saved.granted).unwrap_or_default(),
            plugin: None,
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
        self.slots.values().filter(|slot| lock(slot).plugin.as_ref().is_some_and(Plugin::is_running)).count() as u32
    }

    /// Turns a plugin on or off. Enabling stores the user's grants; disabling drops the instance immediately.
    pub fn set_enabled(&mut self, id: &str, enabled: bool, granted: &[String]) -> Result<PluginInfo, String> {
        let slot = self.get(id).ok_or_else(|| format!("no plugin with id {id}"))?;
        let mut slot = lock(&slot);
        let mut set = CapabilitySet::new();
        for key in granted {
            set.insert(Capability::from_key(key).ok_or_else(|| format!("unknown permission {key}"))?);
        }
        // A failed persistence attempt must not change the live sandbox or its permissions.
        let mut settings = self.settings.clone();
        settings.version = 1;
        let granted = if enabled { set.clone() } else { slot.granted.clone() };
        settings.plugins.insert(id.to_owned(), PluginSettings { enabled, granted });
        write_settings(&self.state_directory.join(SETTINGS_FILE), &settings).map_err(|error| error.to_string())?;
        self.settings = settings;
        slot.enabled = enabled;
        if enabled {
            slot.granted = set;
            slot.error = None;
            if let Some(plugin) = &mut slot.plugin {
                plugin.reset_faults();
            }
        }
        // Grants may have changed, so the next use loads a fresh instance with the new set.
        slot.plugin = None;
        Ok(slot.info())
    }

    /// Applies the shell's session state. Returns the ids whose state changed.
    pub fn apply_policy(&self, state: ResourceState) -> Vec<String> {
        let mut changed = Vec::new();
        for id in &self.order {
            let mut slot = lock(&self.slots[id]);
            let suspend = state == ResourceState::Recovery && !slot.bundled
                || state.suspends_gaming_plugins()
                    && slot.manifest.as_ref().is_ok_and(|manifest| manifest.suspend_during_gaming);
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
}
