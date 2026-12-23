//! Secure API key storage backed by Windows Credential Manager with environment-variable fallback.
//!
//! Raw API keys are NEVER written to disk by Helios AI, NEVER returned by `list_configured_providers`,
//! and NEVER logged.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree, CredReadW,
    CredWriteW,
};

const TARGET_PREFIX: &str = "HeliosAI/";
const TARGET_FILTER: &str = "HeliosAI/*";
const CRED_USERNAME: &str = "helios-ai";
/// Windows generic credential blob maximum (5 * 512 bytes).
const MAX_SECRET_BYTES: usize = 2560;

/// Known providers checked during environment-variable fallback and enumeration.
pub const KNOWN_PROVIDERS: [&str; 5] = ["openai", "anthropic", "gemini", "openrouter", "custom"];

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("invalid provider name '{0}'")]
    InvalidProvider(String),
    #[error("API key must not be empty")]
    EmptySecret,
    #[error("API key exceeds maximum credential blob size ({MAX_SECRET_BYTES} bytes)")]
    TooLarge,
    #[error("Windows Credential Manager error: {0}")]
    Os(#[from] io::Error),
    #[error("stored credential is not valid UTF-8")]
    InvalidUtf8,
}

/// Wrapper for a secret string whose `Debug` and `Display` implementations always redact the value.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Returns a constant redacted placeholder that leaks zero characters of the secret.
pub fn redact_secret(secret: &str) -> &'static str {
    if secret.is_empty() { "<empty>" } else { "[REDACTED]" }
}

/// Scrubs any occurrences of the given secrets from a log or error message.
pub fn redact_text(text: &str, secrets: &[&str]) -> String {
    let mut sanitized = text.to_owned();
    for secret in secrets {
        if !secret.is_empty() {
            sanitized = sanitized.replace(secret, "[REDACTED]");
        }
    }
    sanitized
}

/// Maps a provider name to its fallback environment variable name, if any.
pub fn env_var_for_provider(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "openai" => Some("OPENAI_API_KEY"),
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "gemini" => Some("GEMINI_API_KEY"),
        "openrouter" => Some("OPENROUTER_API_KEY"),
        _ => None,
    }
}

fn normalize_provider(provider: &str) -> Result<String, SecretError> {
    let normalized = provider.trim().to_ascii_lowercase();
    let valid = !normalized.is_empty()
        && normalized.len() <= 64
        && normalized.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'));
    if !valid {
        return Err(SecretError::InvalidProvider(provider.to_owned()));
    }
    Ok(normalized)
}

fn target_name(provider: &str) -> Result<String, SecretError> {
    let normalized = normalize_provider(provider)?;
    Ok(format!("{TARGET_PREFIX}{normalized}"))
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Stores a provider API key in the current user's Windows Credential Manager under `HeliosAI/<provider>`.
pub fn set_api_key(provider: &str, key: &str) -> Result<(), SecretError> {
    let target = target_name(provider)?;
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err(SecretError::EmptySecret);
    }
    let mut secret_bytes = trimmed.as_bytes().to_vec();
    if secret_bytes.len() > MAX_SECRET_BYTES {
        return Err(SecretError::TooLarge);
    }

    let mut target_wide = to_wide_nul(&target);
    let mut user_wide = to_wide_nul(CRED_USERNAME);

    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target_wide.as_mut_ptr(),
        UserName: user_wide.as_mut_ptr(),
        CredentialBlobSize: secret_bytes.len() as u32,
        CredentialBlob: secret_bytes.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..CREDENTIALW::default()
    };

    // SAFETY: `target_wide`, `user_wide`, and `secret_bytes` remain alive and valid for the duration
    // of `CredWriteW`, and `target_wide`/`user_wide` are NUL-terminated UTF-16 buffers.
    let ok = unsafe { CredWriteW(&credential, 0) };
    // Best-effort clear of our temporary copy before returning.
    secret_bytes.fill(0);
    if ok == 0 {
        return Err(SecretError::Os(io::Error::last_os_error()));
    }
    Ok(())
}

/// Reads a provider API key from Windows Credential Manager only (no env fallback).
pub fn read_stored_api_key(provider: &str) -> Result<Option<SecretString>, SecretError> {
    let target = target_name(provider)?;
    let target_wide = to_wide_nul(&target);
    let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();

    // SAFETY: `target_wide` is NUL-terminated UTF-16; on success Windows allocates `cred_ptr`,
    // which we unconditionally free with `CredFree`.
    let ok = unsafe { CredReadW(target_wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
    if ok == 0 {
        // SAFETY: `GetLastError` is always safe to call immediately after a failed Win32 API call.
        let code = unsafe { GetLastError() };
        if code == ERROR_NOT_FOUND {
            return Ok(None);
        }
        return Err(SecretError::Os(io::Error::from_raw_os_error(code as i32)));
    }

    // SAFETY: `CredReadW` succeeded so `cred_ptr` is non-null and valid until `CredFree`.
    let bytes = unsafe {
        let cred = cred_ptr.as_ref().ok_or_else(|| SecretError::Os(io::Error::other("Missing credential")))?;
        let result = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize).to_vec()
        };
        CredFree(cred_ptr.cast());
        result
    };

    let value = String::from_utf8(bytes).map_err(|_| SecretError::InvalidUtf8)?;
    let trimmed = value.trim();
    if trimmed.is_empty() { Ok(None) } else { Ok(Some(SecretString::new(trimmed.to_owned()))) }
}

/// Resolves a provider API key, checking Windows Credential Manager first and then the
/// corresponding environment variable fallback (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, etc.).
pub fn get_api_key(provider: &str) -> Result<Option<SecretString>, SecretError> {
    let stored = read_stored_api_key(provider);
    if matches!(stored, Ok(Some(_))) {
        return stored;
    }
    if let Some(env_var) = env_var_for_provider(provider)
        && let Ok(val) = std::env::var(env_var)
    {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Ok(Some(SecretString::new(trimmed.to_owned())));
        }
    }
    stored
}

/// Deletes a provider API key from Windows Credential Manager. Succeeds idempotently if absent.
pub fn clear_api_key(provider: &str) -> Result<(), SecretError> {
    let target = target_name(provider)?;
    let target_wide = to_wide_nul(&target);

    // SAFETY: `target_wide` is NUL-terminated UTF-16.
    let ok = unsafe { CredDeleteW(target_wide.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok == 0 {
        // SAFETY: immediate Win32 error check.
        let code = unsafe { GetLastError() };
        if code == ERROR_NOT_FOUND {
            return Ok(());
        }
        return Err(SecretError::Os(io::Error::from_raw_os_error(code as i32)));
    }
    Ok(())
}

/// Lists provider names that currently have an API key configured (in Windows Credential Manager
/// or via environment variable fallback). Never returns raw key values.
pub fn list_configured_providers() -> Vec<String> {
    let mut configured = BTreeSet::new();

    // 1. Enumerate all `HeliosAI/*` credentials in Windows Credential Manager.
    let filter_wide = to_wide_nul(TARGET_FILTER);
    let mut count: u32 = 0;
    let mut creds_ptr: *mut *mut CREDENTIALW = ptr::null_mut();

    // SAFETY: `filter_wide` is NUL-terminated UTF-16; on success Windows allocates `creds_ptr`
    // containing `count` non-null `CREDENTIALW` pointers, freed with a single `CredFree`.
    let ok = unsafe { CredEnumerateW(filter_wide.as_ptr(), 0, &mut count, &mut creds_ptr) };
    if ok != 0 && !creds_ptr.is_null() {
        unsafe {
            let slice = std::slice::from_raw_parts(creds_ptr, count as usize);
            for &entry_ptr in slice {
                if entry_ptr.is_null() {
                    continue;
                }
                let entry = &*entry_ptr;
                if entry.Type != CRED_TYPE_GENERIC || entry.TargetName.is_null() || entry.CredentialBlobSize == 0 {
                    continue;
                }
                let len = (0..).take_while(|&i| *entry.TargetName.add(i) != 0).count();
                let target = String::from_utf16_lossy(std::slice::from_raw_parts(entry.TargetName, len));
                if let Some(provider) = target.strip_prefix(TARGET_PREFIX)
                    && let Ok(normalized) = normalize_provider(provider)
                {
                    configured.insert(normalized);
                }
            }
            CredFree(creds_ptr.cast());
        }
    }

    // 2. Check environment-variable fallbacks for known providers.
    for provider in KNOWN_PROVIDERS {
        if let Some(env_var) = env_var_for_provider(provider)
            && std::env::var(env_var).is_ok_and(|v| !v.trim().is_empty())
        {
            configured.insert(provider.to_owned());
        }
    }

    configured.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestCredGuard(String);
    impl Drop for TestCredGuard {
        fn drop(&mut self) {
            let _ = clear_api_key(&self.0);
        }
    }

    #[test]
    fn env_var_mapping_matches_spec() {
        assert_eq!(env_var_for_provider("openai"), Some("OPENAI_API_KEY"));
        assert_eq!(env_var_for_provider("ANTHROPIC"), Some("ANTHROPIC_API_KEY"));
        assert_eq!(env_var_for_provider("gemini"), Some("GEMINI_API_KEY"));
        assert_eq!(env_var_for_provider("openrouter"), Some("OPENROUTER_API_KEY"));
        assert_eq!(env_var_for_provider("ollama"), None);
    }

    #[test]
    fn secret_string_and_redaction_never_leak_raw_value() {
        let secret = SecretString::new("sk-test-super-secret-value-12345");
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
        assert_eq!(format!("{secret}"), "[REDACTED]");
        assert_eq!(redact_secret(secret.expose()), "[REDACTED]");
        assert_eq!(redact_secret(""), "<empty>");
        let log_line = "request failed with key sk-test-super-secret-value-12345 in header";
        let clean = redact_text(log_line, &[secret.expose()]);
        assert!(!clean.contains("sk-test-super-secret"));
        assert!(clean.contains("[REDACTED]"));
    }

    #[test]
    fn validates_provider_names_and_empty_secrets() {
        assert!(matches!(set_api_key("", "abc"), Err(SecretError::InvalidProvider(_))));
        assert!(matches!(set_api_key("bad/provider", "abc"), Err(SecretError::InvalidProvider(_))));
        assert!(matches!(set_api_key("openai", "   "), Err(SecretError::EmptySecret)));
    }

    #[test]
    fn credential_manager_round_trip_and_cleanup() {
        let provider = format!("helios_unit_test_{}", std::process::id());
        let _guard = TestCredGuard(provider.clone());

        clear_api_key(&provider).unwrap();
        assert!(read_stored_api_key(&provider).unwrap().is_none());

        set_api_key(&provider, "test-secret-key-xyz").unwrap();
        let read_back = get_api_key(&provider).unwrap().expect("stored key should be found");
        assert_eq!(read_back.expose(), "test-secret-key-xyz");

        let configured = list_configured_providers();
        assert!(configured.contains(&provider), "configured providers should include test provider");
        assert!(
            configured.iter().all(|p| !p.contains("test-secret-key-xyz")),
            "list_configured_providers must never leak raw secret values"
        );

        clear_api_key(&provider).unwrap();
        assert!(read_stored_api_key(&provider).unwrap().is_none());
        // Clearing again is idempotent.
        clear_api_key(&provider).unwrap();
    }
}
