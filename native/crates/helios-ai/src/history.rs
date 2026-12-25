//! Atomic bounded JSON session history persistence (`%LOCALAPPDATA%\Helios\ai\sessions-v2.json`).
//! Keep protected history separate from legacy workers that replay every saved turn.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::{self, ConfigError, atomic_write};

pub const MAX_SESSIONS: usize = 50;
pub const MAX_MESSAGES_PER_SESSION: usize = 200;
const MAX_TITLE_CHARS: usize = 80;
const LEGACY_SESSIONS_FILE_NAME: &str = "sessions.json";
const LEGACY_SCHEMA_VERSION: u32 = 1;
const HISTORY_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    #[error("config directory error: {0}")]
    Config(#[from] ConfigError),
    #[error("invalid session id")]
    InvalidSessionId,
    #[error("unsupported session history version {found} (expected {expected})")]
    UnsupportedVersion { found: u32, expected: u32 },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessage {
    pub role: String,
    pub content: String,
    pub timestamp_ms: u64,
    /// Fingerprint of the model and exact effective endpoint that received this
    /// turn. Legacy and local-only messages remain visible but are never replayed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub title: String,
    pub updated_at_ms: u64,
    pub messages: Vec<SessionMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub updated_at_ms: u64,
    pub message_count: usize,
}

impl From<&SessionRecord> for SessionSummary {
    fn from(record: &SessionRecord) -> Self {
        Self {
            id: record.id.clone(),
            title: record.title.clone(),
            updated_at_ms: record.updated_at_ms,
            message_count: record.messages.len(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionFile {
    #[serde(default = "legacy_version")]
    version: u32,
    #[serde(default)]
    sessions: Vec<SessionRecord>,
}

fn legacy_version() -> u32 {
    LEGACY_SCHEMA_VERSION
}

impl Default for SessionFile {
    fn default() -> Self {
        Self { version: HISTORY_SCHEMA_VERSION, sessions: Vec::new() }
    }
}

/// Returns current UNIX epoch time in milliseconds.
pub fn now_millis() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn derive_title(content: &str) -> String {
    let collapsed: String = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "New session".to_owned();
    }
    let mut chars = collapsed.chars();
    let truncated: String = chars.by_ref().take(MAX_TITLE_CHARS).collect();
    if chars.next().is_some() { format!("{truncated}…") } else { truncated }
}

/// File-backed bounded session store rooted at a specific directory.
#[derive(Debug, Clone)]
pub struct HistoryStore {
    path: PathBuf,
}

impl HistoryStore {
    pub fn in_dir(dir: &Path) -> Self {
        Self { path: dir.join(config::SESSIONS_FILE_NAME) }
    }

    pub fn default_location() -> Result<Self, HistoryError> {
        Ok(Self { path: config::sessions_path()? })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn legacy_path(&self) -> PathBuf {
        self.path.with_file_name(LEGACY_SESSIONS_FILE_NAME)
    }

    // Lock a stable sibling because atomic replacement changes the data file's identity.
    fn lock_path(path: &Path) -> Result<fs::File, HistoryError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    fn lock_transaction(&self) -> Result<fs::File, HistoryError> {
        Self::lock_path(&self.path)
    }

    fn read_version(path: &Path, expected: u32) -> Result<Option<SessionFile>, HistoryError> {
        match fs::read(path) {
            Ok(bytes) => {
                let file: SessionFile = serde_json::from_slice(&bytes)?;
                if file.version != expected {
                    return Err(HistoryError::UnsupportedVersion { found: file.version, expected });
                }
                Ok(Some(file))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(HistoryError::Io(err)),
        }
    }

    // Call only under the v2 transaction lock. Import the old file once, including
    // an empty snapshot, and never trust legacy scope metadata. Taking the old
    // writer's stable lock prevents a concurrent old write during the snapshot.
    fn load_file(&self) -> Result<SessionFile, HistoryError> {
        if let Some(file) = Self::read_version(&self.path, HISTORY_SCHEMA_VERSION)? {
            return Ok(file);
        }
        let legacy = self.legacy_path();
        let _legacy_lock = Self::lock_path(&legacy)?;
        let mut file = Self::read_version(&legacy, LEGACY_SCHEMA_VERSION)?.unwrap_or_default();
        file.version = HISTORY_SCHEMA_VERSION;
        for session in &mut file.sessions {
            let drop_count = session.messages.len().saturating_sub(MAX_MESSAGES_PER_SESSION);
            session.messages.drain(0..drop_count);
            for message in &mut session.messages {
                message.context_scope = None;
            }
        }
        file.sessions.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms).then_with(|| a.id.cmp(&b.id)));
        file.sessions.truncate(MAX_SESSIONS);
        // Existing legacy history stays intact for downgrade. A malformed source
        // or failed write returns an error; neither file is silently overwritten.
        self.save_file(&file)?;
        Ok(file)
    }

    fn save_file(&self, file: &SessionFile) -> Result<(), HistoryError> {
        let bytes = serde_json::to_vec_pretty(file)?;
        atomic_write(&self.path, &bytes)?;
        Ok(())
    }

    /// Lists all sessions ordered most-recently-updated first.
    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>, HistoryError> {
        let _transaction = self.lock_transaction()?;
        let mut file = self.load_file()?;
        file.sessions.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms).then_with(|| a.id.cmp(&b.id)));
        Ok(file.sessions.iter().map(SessionSummary::from).collect())
    }

    /// Fetches a full session by ID, if it exists.
    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>, HistoryError> {
        let _transaction = self.lock_transaction()?;
        let file = self.load_file()?;
        Ok(file.sessions.into_iter().find(|s| s.id == session_id))
    }

    /// Creates a new session or appends one message to an existing session, enforcing
    /// [`MAX_MESSAGES_PER_SESSION`] and [`MAX_SESSIONS`], and writes atomically.
    pub fn create_or_append(
        &self,
        session_id: &str,
        role: &str,
        content: &str,
        timestamp_ms: u64,
    ) -> Result<SessionRecord, HistoryError> {
        self.append_messages(
            session_id,
            &[SessionMessage { role: role.to_owned(), content: content.to_owned(), timestamp_ms, context_scope: None }],
        )
    }

    /// Creates a new session or appends a batch of messages atomically.
    pub fn append_messages(
        &self,
        session_id: &str,
        messages: &[SessionMessage],
    ) -> Result<SessionRecord, HistoryError> {
        let sid = session_id.trim();
        if sid.is_empty() || sid.len() > 128 {
            return Err(HistoryError::InvalidSessionId);
        }

        let _transaction = self.lock_transaction()?;
        let mut file = self.load_file()?;
        let latest_ts = messages.iter().map(|m| m.timestamp_ms).max().unwrap_or_else(now_millis);

        let record = if let Some(existing) = file.sessions.iter_mut().find(|s| s.id == sid) {
            existing.messages.extend(messages.iter().cloned());
            if existing.messages.len() > MAX_MESSAGES_PER_SESSION {
                let drop_count = existing.messages.len() - MAX_MESSAGES_PER_SESSION;
                existing.messages.drain(0..drop_count);
            }
            if existing.title == "New session"
                && let Some(first_user) = existing.messages.iter().find(|m| m.role == "user")
            {
                existing.title = derive_title(&first_user.content);
            }
            existing.updated_at_ms = existing.updated_at_ms.max(latest_ts);
            existing.clone()
        } else {
            let mut bounded: Vec<SessionMessage> = messages.to_vec();
            if bounded.len() > MAX_MESSAGES_PER_SESSION {
                let drop_count = bounded.len() - MAX_MESSAGES_PER_SESSION;
                bounded.drain(0..drop_count);
            }
            let title = bounded
                .iter()
                .find(|m| m.role == "user")
                .or_else(|| bounded.first())
                .map(|m| derive_title(&m.content))
                .unwrap_or_else(|| "New session".to_owned());
            let new_record = SessionRecord { id: sid.to_owned(), title, updated_at_ms: latest_ts, messages: bounded };
            file.sessions.push(new_record.clone());
            new_record
        };

        // Keep sessions sorted descending by updated_at_ms and bounded to MAX_SESSIONS.
        file.sessions.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms).then_with(|| a.id.cmp(&b.id)));
        file.sessions.truncate(MAX_SESSIONS);

        self.save_file(&file)?;
        Ok(record)
    }

    /// Clears both protected sessions and the retained legacy history.
    pub fn clear_all(&self) -> Result<(), HistoryError> {
        let _transaction = self.lock_transaction()?;
        let legacy = self.legacy_path();
        let _legacy_lock = Self::lock_path(&legacy)?;
        // Persist an empty v2 file first, so even if deletion fails or a rollback
        // creates a new legacy file, protected history is never reimported.
        self.save_file(&SessionFile::default())?;
        match fs::remove_file(legacy) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(HistoryError::Io(err)),
        }
    }
}

/// Top-level convenience wrappers backed by `%LOCALAPPDATA%\Helios\ai\sessions-v2.json`.
pub fn list_sessions() -> Result<Vec<SessionSummary>, HistoryError> {
    HistoryStore::default_location()?.list_sessions()
}

pub fn get_session(session_id: &str) -> Result<Option<SessionRecord>, HistoryError> {
    HistoryStore::default_location()?.get_session(session_id)
}

pub fn create_or_append(
    session_id: &str,
    role: &str,
    content: &str,
    timestamp_ms: u64,
) -> Result<SessionRecord, HistoryError> {
    HistoryStore::default_location()?.create_or_append(session_id, role, content, timestamp_ms)
}

pub fn clear_all() -> Result<(), HistoryError> {
    HistoryStore::default_location()?.clear_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn concurrent_clones_preserve_each_append() {
        let dir = tempfile::tempdir().unwrap();
        let store = HistoryStore::in_dir(dir.path());
        std::thread::scope(|scope| {
            let start = std::sync::Barrier::new(8);
            let start = std::sync::Arc::new(start);
            for i in 0..8 {
                let store = store.clone();
                let start = start.clone();
                scope.spawn(move || {
                    start.wait();
                    store.create_or_append("shared", "user", &format!("message {i}"), i).unwrap();
                });
            }
        });
        assert_eq!(store.get_session("shared").unwrap().unwrap().messages.len(), 8);
    }

    #[test]
    fn session_crud_ordering_and_clear() {
        let dir = tempdir().unwrap();
        let store = HistoryStore::in_dir(dir.path());

        assert!(store.list_sessions().unwrap().is_empty());
        assert!(store.get_session("s1").unwrap().is_none());

        store.create_or_append("s1", "user", "Switch to work mode", 1000).unwrap();
        store.create_or_append("s1", "assistant", "Switched to Work mode.", 1005).unwrap();
        store.create_or_append("s2", "user", "Check helios status", 2000).unwrap();

        let list = store.list_sessions().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "s2");
        assert_eq!(list[1].id, "s1");
        assert_eq!(list[1].message_count, 2);
        assert_eq!(list[1].title, "Switch to work mode");

        let detail = store.get_session("s1").unwrap().unwrap();
        assert_eq!(detail.messages.len(), 2);
        assert_eq!(detail.messages[0].role, "user");
        assert_eq!(detail.messages[1].role, "assistant");

        store.clear_all().unwrap();
        assert!(store.list_sessions().unwrap().is_empty());
        assert!(store.get_session("s1").unwrap().is_none());
    }

    #[test]
    fn enforces_max_sessions_and_max_messages_bounds() {
        let dir = tempdir().unwrap();
        let store = HistoryStore::in_dir(dir.path());

        // Exceed MAX_SESSIONS
        for i in 0..(MAX_SESSIONS + 15) {
            store.create_or_append(&format!("session-{i:03}"), "user", &format!("hello {i}"), 1000 + i as u64).unwrap();
        }
        let list = store.list_sessions().unwrap();
        assert_eq!(list.len(), MAX_SESSIONS);
        // Most recent session is kept, oldest evicted
        assert_eq!(list[0].id, format!("session-{:03}", MAX_SESSIONS + 14));
        assert!(store.get_session("session-000").unwrap().is_none());

        // Exceed MAX_MESSAGES_PER_SESSION
        let msgs: Vec<SessionMessage> = (0..(MAX_MESSAGES_PER_SESSION + 25))
            .map(|i| SessionMessage {
                role: if i % 2 == 0 { "user".into() } else { "assistant".into() },
                content: format!("msg-{i}"),
                timestamp_ms: 50_000 + i as u64,
                context_scope: None,
            })
            .collect();
        let rec = store.append_messages("bounded", &msgs).unwrap();
        assert_eq!(rec.messages.len(), MAX_MESSAGES_PER_SESSION);
        assert_eq!(rec.messages[0].content, "msg-25");
        assert_eq!(rec.messages.last().unwrap().content, format!("msg-{}", MAX_MESSAGES_PER_SESSION + 24));
    }

    fn legacy_snapshot() -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "sessions": [{
                "id": "legacy", "title": "Old prompt", "updated_at_ms": 1,
                "messages": [{
                    "role": "user", "content": "Old prompt", "timestamp_ms": 1,
                    "context_scope": "untrusted-old-scope"
                }]
            }]
        }))
        .unwrap()
    }

    #[test]
    fn protected_history_isolated_from_legacy_worker_after_upgrade_and_rollback() {
        let dir = tempdir().unwrap();
        let legacy = dir.path().join("sessions.json");
        let original = legacy_snapshot();
        fs::write(&legacy, &original).unwrap();
        let store = HistoryStore::in_dir(dir.path());
        let migrated = store.get_session("legacy").unwrap().unwrap();
        assert_eq!(migrated.messages[0].content, "Old prompt");
        assert_eq!(migrated.messages[0].context_scope, None);
        assert!(dir.path().join("sessions-v2.json").is_file());
        assert_eq!(fs::read(&legacy).unwrap(), original);

        store
            .append_messages(
                "legacy",
                &[
                    SessionMessage {
                        role: "user".into(),
                        content: "private unsent prompt".into(),
                        timestamp_ms: 2,
                        context_scope: None,
                    },
                    SessionMessage {
                        role: "assistant".into(),
                        content: "scoped reply".into(),
                        timestamp_ms: 3,
                        context_scope: Some("current-model".into()),
                    },
                ],
            )
            .unwrap();
        // An older worker only reads/writes sessions.json. It cannot see either new turn,
        // and overwriting its own file after rollback cannot erase the new scope metadata.
        assert_eq!(fs::read(&legacy).unwrap(), original);
        fs::write(&legacy, br#"{"version":1,"sessions":[]}"#).unwrap();

        let reupgraded = HistoryStore::in_dir(dir.path());
        let record = reupgraded.get_session("legacy").unwrap().unwrap();
        assert_eq!(record.messages.len(), 3);
        assert_eq!(record.messages[1].content, "private unsent prompt");
        assert_eq!(record.messages[2].context_scope.as_deref(), Some("current-model"));
    }

    #[test]
    fn concurrent_migration_preserves_imported_history_and_new_appends() {
        let dir = tempdir().unwrap();
        let legacy = dir.path().join("sessions.json");
        let original = legacy_snapshot();
        fs::write(&legacy, &original).unwrap();
        let store = HistoryStore::in_dir(dir.path());
        std::thread::scope(|scope| {
            let start = std::sync::Arc::new(std::sync::Barrier::new(8));
            for i in 0..8 {
                let store = store.clone();
                let start = start.clone();
                scope.spawn(move || {
                    start.wait();
                    store.create_or_append("legacy", "user", &format!("new {i}"), 2 + i).unwrap();
                });
            }
        });
        let record = store.get_session("legacy").unwrap().unwrap();
        assert_eq!(record.messages.len(), 9);
        assert_eq!(record.messages[0].context_scope, None);
        assert_eq!(fs::read(&legacy).unwrap(), original);
    }

    #[test]
    fn clear_history_does_not_restore_a_legacy_snapshot() {
        let dir = tempdir().unwrap();
        let legacy = dir.path().join("sessions.json");
        fs::write(&legacy, legacy_snapshot()).unwrap();
        let store = HistoryStore::in_dir(dir.path());
        assert_eq!(store.list_sessions().unwrap().len(), 1);
        store.clear_all().unwrap();
        assert!(!legacy.exists());
        // A rollback worker may create its own new history. Do not silently import
        // it or resurrect deleted history once the protected store was initialized.
        fs::write(&legacy, legacy_snapshot()).unwrap();
        assert!(HistoryStore::in_dir(dir.path()).list_sessions().unwrap().is_empty());
    }

    #[test]
    fn invalid_protected_file_never_falls_back_to_legacy_history() {
        let dir = tempdir().unwrap();
        let legacy = dir.path().join("sessions.json");
        let original = legacy_snapshot();
        fs::write(&legacy, &original).unwrap();
        let store = HistoryStore::in_dir(dir.path());
        let protected = dir.path().join("sessions-v2.json");
        for invalid in [b"invalid".as_slice(), br#"{"version":1,"sessions":[]}"#, br#"{"sessions":[]}"#] {
            fs::write(&protected, invalid).unwrap();
            assert!(store.get_session("legacy").is_err());
            assert!(store.create_or_append("new", "user", "new", 2).is_err());
            assert_eq!(fs::read(&protected).unwrap(), invalid);
            assert_eq!(fs::read(&legacy).unwrap(), original);
        }
    }

    #[test]
    fn first_empty_access_is_a_persistent_migration_boundary() {
        let dir = tempdir().unwrap();
        let store = HistoryStore::in_dir(dir.path());
        assert!(store.list_sessions().unwrap().is_empty());
        assert!(dir.path().join("sessions-v2.json").is_file());
        fs::write(dir.path().join("sessions.json"), legacy_snapshot()).unwrap();
        assert!(HistoryStore::in_dir(dir.path()).list_sessions().unwrap().is_empty());
    }

    #[test]
    fn unreadable_legacy_history_is_preserved_until_explicit_clear() {
        let dir = tempdir().unwrap();
        let legacy = dir.path().join("sessions.json");
        let protected = dir.path().join("sessions-v2.json");
        fs::write(&legacy, b"invalid").unwrap();
        let store = HistoryStore::in_dir(dir.path());
        assert!(store.list_sessions().is_err());
        assert!(store.create_or_append("new", "user", "new", 2).is_err());
        assert!(!protected.exists());
        assert_eq!(fs::read(&legacy).unwrap(), b"invalid");

        store.clear_all().unwrap();
        assert!(!legacy.exists());
        assert!(store.list_sessions().unwrap().is_empty());

        // A deletion error must never be reported as a successful clear.
        fs::create_dir(&legacy).unwrap();
        assert!(store.clear_all().is_err());
        assert!(store.list_sessions().unwrap().is_empty());
        assert!(legacy.is_dir());
    }
}
