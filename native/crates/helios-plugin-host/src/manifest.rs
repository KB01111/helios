//! `helios-plugin.toml`, schema version 1. The JSON Schema in `sdk/schemas/helios-plugin.schema.json` documents the
//! same rules for editors; this parser is the authority.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use helios_permissions::{Capability, CapabilitySet};
use serde::Deserialize;

pub const MANIFEST_FILE: &str = "helios-plugin.toml";
/// The plugin API versions this host implements.
pub const SUPPORTED_API_VERSIONS: [&str; 1] = ["1"];
const MAX_MANIFEST_BYTES: u64 = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Runtime {
    Wasm,
    Native,
}

impl Runtime {
    pub fn as_str(self) -> &'static str {
        match self {
            Runtime::Wasm => "wasm",
            Runtime::Native => "native",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartPolicy {
    /// Instantiated on the first command or render, never at startup.
    #[default]
    OnDemand,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub api_version: String,
    pub runtime: Runtime,
    /// Path of the module, relative to the manifest's directory.
    pub entry: PathBuf,
    pub permissions: CapabilitySet,
    pub surfaces: Vec<String>,
    pub start: StartPolicy,
    pub suspend_during_gaming: bool,
    pub max_memory_mb: u32,
    pub execution_timeout_ms: u32,
    pub sha256: Option<String>,
    pub config: BTreeMap<String, String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("cannot read {path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("the manifest is larger than 32 KiB")]
    TooLarge,
    #[error("invalid manifest: {0}")]
    Syntax(String),
    #[error("{field}: {message}")]
    Field { field: &'static str, message: String },
}

fn field(field: &'static str, message: impl Into<String>) -> ManifestError {
    ManifestError::Field { field, message: message.into() }
}

// Raw TOML shape. Unknown keys are errors so a typo never silently drops a limit or a permission.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    plugin: RawPlugin,
    #[serde(default)]
    permissions: BTreeMap<String, bool>,
    #[serde(default)]
    ui: RawUi,
    #[serde(default)]
    lifecycle: RawLifecycle,
    #[serde(default)]
    resources: RawResources,
    #[serde(default)]
    integrity: RawIntegrity,
    #[serde(default)]
    config: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlugin {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    description: String,
    api_version: String,
    runtime: Runtime,
    #[serde(default = "default_entry")]
    entry: String,
}

fn default_entry() -> String {
    "plugin.wasm".into()
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawUi {
    #[serde(default)]
    surfaces: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLifecycle {
    #[serde(default)]
    start: StartPolicy,
    #[serde(default = "yes")]
    suspend_during_gaming: bool,
}

impl Default for RawLifecycle {
    fn default() -> Self {
        Self { start: StartPolicy::OnDemand, suspend_during_gaming: true }
    }
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawResources {
    #[serde(default = "default_memory")]
    max_memory_mb: u32,
    #[serde(default = "default_timeout")]
    execution_timeout_ms: u32,
}

impl Default for RawResources {
    fn default() -> Self {
        Self { max_memory_mb: default_memory(), execution_timeout_ms: default_timeout() }
    }
}

fn default_memory() -> u32 {
    32
}

fn default_timeout() -> u32 {
    100
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawIntegrity {
    sha256: Option<String>,
}

impl Manifest {
    pub fn load(directory: &Path) -> Result<Manifest, ManifestError> {
        let path = directory.join(MANIFEST_FILE);
        let io = |source| ManifestError::Io { path: path.clone(), source };
        if std::fs::metadata(&path).map_err(io)?.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge);
        }
        Manifest::parse(&std::fs::read_to_string(&path).map_err(io)?)
    }

    pub fn parse(text: &str) -> Result<Manifest, ManifestError> {
        if text.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge);
        }
        let raw: RawManifest = toml::from_str(text).map_err(|error| ManifestError::Syntax(error.to_string()))?;
        let plugin = raw.plugin;

        if !helios_ipc::is_valid_id(&plugin.id) || !plugin.id.contains('.') {
            return Err(field("plugin.id", "use a dotted lowercase id such as \"publisher.name\""));
        }
        if plugin.name.trim().is_empty() || plugin.name.len() > 64 {
            return Err(field("plugin.name", "must be 1 to 64 characters"));
        }
        if !is_semver(&plugin.version) {
            return Err(field("plugin.version", "must be a semantic version such as 1.0.0"));
        }
        if plugin.description.len() > 512 {
            return Err(field("plugin.description", "must be at most 512 characters"));
        }
        if !SUPPORTED_API_VERSIONS.contains(&plugin.api_version.as_str()) {
            return Err(field(
                "plugin.api_version",
                format!("this Helios supports API version {}", SUPPORTED_API_VERSIONS.join(", ")),
            ));
        }
        let entry = PathBuf::from(&plugin.entry);
        // The module must live inside the plugin's own folder.
        if entry.is_absolute()
            || entry.components().any(|part| !matches!(part, std::path::Component::Normal(_)))
            || plugin.entry.contains(':')
        {
            return Err(field("plugin.entry", "must be a relative path inside the plugin folder"));
        }

        let mut permissions = CapabilitySet::new();
        for (key, requested) in raw.permissions {
            let Some(capability) = Capability::from_key(&key) else {
                return Err(field("permissions", format!("unknown permission \"{key}\"")));
            };
            if requested {
                permissions.insert(capability);
            }
        }
        if plugin.runtime == Runtime::Wasm
            && let Some(reserved) = permissions.reserved().first()
        {
            return Err(field(
                "permissions",
                format!("\"{reserved}\" is not available to sandboxed plugins in API version 1"),
            ));
        }

        let mut surfaces = raw.ui.surfaces;
        surfaces.dedup();
        if let Some(unknown) = surfaces.iter().find(|surface| !helios_ipc::SURFACES.contains(&surface.as_str())) {
            return Err(field("ui.surfaces", format!("unknown surface \"{unknown}\"")));
        }

        let resources = raw.resources;
        if !(1..=256).contains(&resources.max_memory_mb) {
            return Err(field("resources.max_memory_mb", "must be between 1 and 256"));
        }
        if !(1..=5_000).contains(&resources.execution_timeout_ms) {
            return Err(field("resources.execution_timeout_ms", "must be between 1 and 5000"));
        }

        let sha256 = raw.integrity.sha256.map(|hash| hash.to_ascii_lowercase());
        if sha256.as_ref().is_some_and(|hash| hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(field("integrity.sha256", "must be 64 hexadecimal characters"));
        }
        if raw.config.len() > 64 || raw.config.iter().any(|(key, value)| key.len() > 64 || value.len() > 1024) {
            return Err(field("config", "at most 64 entries with short keys and values"));
        }

        Ok(Manifest {
            id: plugin.id,
            name: plugin.name.trim().to_owned(),
            version: plugin.version,
            description: plugin.description,
            api_version: plugin.api_version,
            runtime: plugin.runtime,
            entry,
            permissions,
            surfaces,
            start: raw.lifecycle.start,
            suspend_during_gaming: raw.lifecycle.suspend_during_gaming,
            max_memory_mb: resources.max_memory_mb,
            execution_timeout_ms: resources.execution_timeout_ms,
            sha256,
            config: raw.config,
        })
    }
}

/// `MAJOR.MINOR.PATCH` with an optional `-prerelease` and `+build`, without leading zeros.
fn is_semver(version: &str) -> bool {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let parts: Vec<&str> = core.split('.').collect();
    version.len() <= 64
        && parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) && (part.len() == 1 || !part.starts_with('0'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
        [plugin]
        id = "helios.focus"
        name = "Helios Focus"
        version = "1.0.0"
        api_version = "1"
        runtime = "wasm"

        [permissions]
        notifications = true
        network = false

        [ui]
        surfaces = ["island", "dynamic_bar"]

        [lifecycle]
        suspend_during_gaming = false

        [resources]
        max_memory_mb = 16
        execution_timeout_ms = 50

        [config]
        minutes = "25"
    "#;

    #[test]
    fn parses_a_valid_manifest() {
        let manifest = Manifest::parse(VALID).unwrap();
        assert_eq!(manifest.id, "helios.focus");
        assert_eq!(manifest.entry, PathBuf::from("plugin.wasm"));
        assert!(manifest.permissions.contains(Capability::Notifications));
        assert!(!manifest.permissions.contains(Capability::Network));
        assert!(!manifest.suspend_during_gaming);
        assert_eq!(manifest.max_memory_mb, 16);
        assert_eq!(manifest.config["minutes"], "25");
    }

    #[test]
    fn defaults_are_conservative() {
        let manifest = Manifest::parse(
            "[plugin]\nid = \"a.b\"\nname = \"A\"\nversion = \"0.1.0\"\napi_version = \"1\"\nruntime = \"wasm\"\n",
        )
        .unwrap();
        assert!(manifest.permissions.is_empty());
        assert!(manifest.suspend_during_gaming);
        assert_eq!((manifest.max_memory_mb, manifest.execution_timeout_ms), (32, 100));
    }

    fn error_field(text: &str) -> &'static str {
        match Manifest::parse(text) {
            Err(ManifestError::Field { field, .. }) => field,
            other => panic!("expected a field error, got {other:?}"),
        }
    }

    #[test]
    fn rejects_incompatible_api_and_bad_versions() {
        assert_eq!(error_field(&VALID.replace("api_version = \"1\"", "api_version = \"2\"")), "plugin.api_version");
        assert_eq!(error_field(&VALID.replace("\"1.0.0\"", "\"1.0\"")), "plugin.version");
        assert_eq!(error_field(&VALID.replace("\"1.0.0\"", "\"01.0.0\"")), "plugin.version");
    }

    #[test]
    fn rejects_unknown_and_reserved_permissions() {
        assert_eq!(error_field(&VALID.replace("network = false", "kernel = true")), "permissions");
        assert_eq!(error_field(&VALID.replace("network = false", "network = true")), "permissions");
    }

    #[test]
    fn rejects_escaping_entries_and_limits() {
        let entry = |path: &str| VALID.replace("runtime = \"wasm\"", &format!("runtime = \"wasm\"\nentry = '{path}'"));
        assert_eq!(error_field(&entry("../x.wasm")), "plugin.entry");
        assert_eq!(error_field(&entry("C:\\x.wasm")), "plugin.entry");
        assert_eq!(
            error_field(&VALID.replace("max_memory_mb = 16", "max_memory_mb = 4096")),
            "resources.max_memory_mb"
        );
        assert_eq!(
            error_field(&VALID.replace("execution_timeout_ms = 50", "execution_timeout_ms = 0")),
            "resources.execution_timeout_ms"
        );
    }

    #[test]
    fn rejects_typos_and_bad_ids() {
        assert!(matches!(Manifest::parse(&VALID.replace("[ui]", "[uii]")), Err(ManifestError::Syntax(_))));
        assert_eq!(error_field(&VALID.replace("helios.focus", "focus")), "plugin.id");
        assert_eq!(error_field(&VALID.replace("\"island\", ", "\"desktop\", ")), "ui.surfaces");
    }
}
