//! Helios AI configuration persistence and `provider:model` parsing.
//!
//! Configuration is stored atomically in `%LOCALAPPDATA%\Helios\ai\config.json` (overridable
//! via `HELIOS_AI_DATA_DIR` for tests) and NEVER contains API keys.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

pub const DATA_DIR_ENV: &str = "HELIOS_AI_DATA_DIR";
pub const DEFAULT_PROVIDER_MODEL: &str = "openai:gpt-4.1-mini";
pub const DEFAULT_MAX_STEPS: u32 = 10;
pub const MIN_MAX_STEPS: u32 = 1;
pub const MAX_MAX_STEPS: u32 = 50;

static ATOMIC_TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("unable to determine Helios AI data directory (LOCALAPPDATA not set)")]
    MissingDataDir,
    #[error("invalid provider:model specification '{0}' (expected '<provider>:<model>')")]
    InvalidProviderModel(String),
    #[error("unsupported AI provider '{0}'")]
    UnsupportedProvider(String),
    #[error("invalid base_url '{0}' (expected http:// or https:// URL)")]
    InvalidBaseUrl(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Supported LLM provider backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    OpenAi,
    Anthropic,
    Gemini,
    Ollama,
    LmStudio,
    OpenRouter,
    Custom,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Ollama => "ollama",
            Self::LmStudio => "lmstudio",
            Self::OpenRouter => "openrouter",
            Self::Custom => "custom",
        }
    }

    pub fn from_name(name: &str) -> Result<Self, ConfigError> {
        match name.trim().to_ascii_lowercase().as_str() {
            "openai" => Ok(Self::OpenAi),
            "anthropic" => Ok(Self::Anthropic),
            "gemini" => Ok(Self::Gemini),
            "ollama" => Ok(Self::Ollama),
            "lmstudio" => Ok(Self::LmStudio),
            "openrouter" => Ok(Self::OpenRouter),
            "custom" => Ok(Self::Custom),
            other => Err(ConfigError::UnsupportedProvider(other.to_owned())),
        }
    }

    /// Local providers (`ollama`, `lmstudio`, and optionally `custom`) can operate without an API key.
    pub fn requires_api_key(self) -> bool {
        matches!(self, Self::OpenAi | Self::Anthropic | Self::Gemini | Self::OpenRouter)
    }

    /// Default API base URL for this provider.
    pub fn default_base_url(self) -> Option<&'static str> {
        match self {
            Self::OpenAi => Some("https://api.openai.com/v1"),
            Self::Ollama => Some("http://localhost:11434/v1"),
            Self::LmStudio => Some("http://localhost:1234/v1"),
            Self::OpenRouter => Some("https://openrouter.ai/api/v1"),
            Self::Anthropic => Some("https://api.anthropic.com"),
            Self::Gemini => Some("https://generativelanguage.googleapis.com"),
            Self::Custom => None,
        }
    }
}

/// Parsed `(provider, model)` pair from a `provider:model` string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedProviderModel {
    pub provider: ProviderKind,
    pub model: String,
}

/// Parses `provider:model` syntax (splitting on the first `:` so Ollama tags like
/// `ollama:llama3.2:latest` keep their full model name).
pub fn parse_provider_model(spec: &str) -> Result<ParsedProviderModel, ConfigError> {
    let trimmed = spec.trim();
    let Some((provider_raw, model_raw)) = trimmed.split_once(':') else {
        return Err(ConfigError::InvalidProviderModel(spec.to_owned()));
    };
    let provider = ProviderKind::from_name(provider_raw)?;
    let model = model_raw.trim();
    if model.is_empty() {
        return Err(ConfigError::InvalidProviderModel(spec.to_owned()));
    }
    Ok(ParsedProviderModel { provider, model: model.to_owned() })
}

fn default_provider_model() -> String {
    DEFAULT_PROVIDER_MODEL.to_owned()
}

fn default_max_steps() -> u32 {
    DEFAULT_MAX_STEPS
}

/// Persisted Helios AI configuration (`config.json`). Never stores API keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiConfig {
    #[serde(default = "default_provider_model")]
    pub provider_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default = "default_max_steps")]
    pub max_steps: u32,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self { provider_model: default_provider_model(), base_url: None, max_steps: default_max_steps() }
    }
}

impl AiConfig {
    /// Validates `provider_model`, `base_url`, and clamps `max_steps` into `[MIN_MAX_STEPS, MAX_MAX_STEPS]`.
    pub fn validate_and_normalize(&mut self) -> Result<ParsedProviderModel, ConfigError> {
        let parsed = parse_provider_model(&self.provider_model)?;
        self.provider_model = format!("{}:{}", parsed.provider.as_str(), parsed.model);

        if let Some(raw_url) = self.base_url.take() {
            let trimmed = raw_url.trim().trim_end_matches('/').to_owned();
            if !trimmed.is_empty() {
                if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
                    return Err(ConfigError::InvalidBaseUrl(trimmed));
                }
                self.base_url = Some(trimmed);
            }
        }

        self.max_steps = self.max_steps.clamp(MIN_MAX_STEPS, MAX_MAX_STEPS);
        Ok(parsed)
    }

    pub fn parsed_provider_model(&self) -> Result<ParsedProviderModel, ConfigError> {
        parse_provider_model(&self.provider_model)
    }
}

/// Resolves the Helios AI data directory: `HELIOS_AI_DATA_DIR` if set, else `%LOCALAPPDATA%\Helios\ai`.
pub fn data_dir() -> Result<PathBuf, ConfigError> {
    if let Ok(override_dir) = std::env::var(DATA_DIR_ENV) {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    let local_app_data = std::env::var_os("LOCALAPPDATA").ok_or(ConfigError::MissingDataDir)?;
    Ok(PathBuf::from(local_app_data).join("Helios").join("ai"))
}

pub fn config_path() -> Result<PathBuf, ConfigError> {
    Ok(data_dir()?.join("config.json"))
}

pub fn mcp_config_path() -> Result<PathBuf, ConfigError> {
    Ok(data_dir()?.join("mcp.json"))
}

pub fn mcp_example_path() -> Result<PathBuf, ConfigError> {
    Ok(data_dir()?.join("mcp.example.json"))
}

pub fn sessions_path() -> Result<PathBuf, ConfigError> {
    Ok(data_dir()?.join("sessions.json"))
}

pub fn log_path() -> Result<PathBuf, ConfigError> {
    Ok(data_dir()?.join("helios-ai.log"))
}

/// Loads `config.json` from the default data directory, returning [`AiConfig::default`] if absent.
pub fn load_config() -> Result<AiConfig, ConfigError> {
    let dir = data_dir()?;
    load_config_from(&dir)
}

/// Loads `config.json` from `dir`, returning [`AiConfig::default`] if absent.
pub fn load_config_from(dir: &Path) -> Result<AiConfig, ConfigError> {
    let path = dir.join("config.json");
    match fs::read(&path) {
        Ok(bytes) => {
            let mut cfg: AiConfig = serde_json::from_slice(&bytes)?;
            cfg.validate_and_normalize()?;
            Ok(cfg)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(AiConfig::default()),
        Err(err) => Err(ConfigError::Io(err)),
    }
}

/// Validates and atomically writes `config.json` to the default data directory.
pub fn save_config(cfg: &AiConfig) -> Result<(), ConfigError> {
    let dir = data_dir()?;
    save_config_to(&dir, cfg)
}

/// Validates and atomically writes `config.json` into `dir` using a same-directory temp file + rename.
pub fn save_config_to(dir: &Path, cfg: &AiConfig) -> Result<(), ConfigError> {
    let mut normalized = cfg.clone();
    normalized.validate_and_normalize()?;
    let bytes = serde_json::to_vec_pretty(&normalized)?;
    atomic_write(&dir.join("config.json"), &bytes)?;
    Ok(())
}

/// Atomically writes `bytes` to `target` via a unique sibling temp file + `sync_all` + `rename`.
pub(crate) fn atomic_write(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = ATOMIC_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = target.file_name().and_then(|n| n.to_str()).unwrap_or("data.json");
    let temp_path = target.with_file_name(format!(".{file_name}.{}.{}.tmp", std::process::id(), seq));

    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parses_all_supported_provider_models() {
        let cases = [
            ("openai:gpt-4.1-mini", ProviderKind::OpenAi, "gpt-4.1-mini"),
            ("anthropic:claude-sonnet-4-5", ProviderKind::Anthropic, "claude-sonnet-4-5"),
            ("gemini:gemini-2.5-flash", ProviderKind::Gemini, "gemini-2.5-flash"),
            ("ollama:llama3.2", ProviderKind::Ollama, "llama3.2"),
            ("ollama:qwen2.5-coder:7b", ProviderKind::Ollama, "qwen2.5-coder:7b"),
            ("lmstudio:local-model", ProviderKind::LmStudio, "local-model"),
            ("openrouter:anthropic/claude-sonnet-4", ProviderKind::OpenRouter, "anthropic/claude-sonnet-4"),
            ("custom:my-vllm-model", ProviderKind::Custom, "my-vllm-model"),
            ("  OpenAI:gpt-4o  ", ProviderKind::OpenAi, "gpt-4o"),
        ];
        for (spec, expected_provider, expected_model) in cases {
            let parsed = parse_provider_model(spec).unwrap_or_else(|e| panic!("failed on {spec}: {e}"));
            assert_eq!(parsed.provider, expected_provider);
            assert_eq!(parsed.model, expected_model);
        }

        assert!(parse_provider_model("gpt-4.1-mini").is_err());
        assert!(parse_provider_model("openai:").is_err());
        assert!(parse_provider_model("unknown:model").is_err());
        assert!(parse_provider_model(":model").is_err());
    }

    #[test]
    fn config_round_trips_atomically_and_never_stores_keys() {
        let dir = tempdir().unwrap();

        // Missing config loads defaults.
        let default_cfg = load_config_from(dir.path()).unwrap();
        assert_eq!(default_cfg.provider_model, DEFAULT_PROVIDER_MODEL);
        assert_eq!(default_cfg.base_url, None);
        assert_eq!(default_cfg.max_steps, DEFAULT_MAX_STEPS);

        let updated = AiConfig {
            provider_model: "ollama:llama3.2:latest".to_owned(),
            base_url: Some("http://localhost:11434/v1/".to_owned()),
            max_steps: 15,
        };
        save_config_to(dir.path(), &updated).unwrap();

        let loaded = load_config_from(dir.path()).unwrap();
        assert_eq!(loaded.provider_model, "ollama:llama3.2:latest");
        assert_eq!(loaded.base_url.as_deref(), Some("http://localhost:11434/v1"));
        assert_eq!(loaded.max_steps, 15);

        let raw = fs::read_to_string(dir.path().join("config.json")).unwrap();
        assert!(!raw.contains("api_key"));
    }

    #[test]
    fn rejects_invalid_base_url_and_clamps_max_steps() {
        let dir = tempdir().unwrap();
        let bad = AiConfig {
            provider_model: "openai:gpt-4.1-mini".to_owned(),
            base_url: Some("ftp://bad.example".to_owned()),
            max_steps: 10,
        };
        assert!(matches!(save_config_to(dir.path(), &bad), Err(ConfigError::InvalidBaseUrl(_))));

        let clamped = AiConfig { provider_model: "openai:gpt-4.1-mini".to_owned(), base_url: None, max_steps: 999 };
        save_config_to(dir.path(), &clamped).unwrap();
        let loaded = load_config_from(dir.path()).unwrap();
        assert_eq!(loaded.max_steps, MAX_MAX_STEPS);
    }
}
