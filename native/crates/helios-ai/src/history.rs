//! Atomic bounded JSON session history persistence (`%LOCALAPPDATA%\Helios\ai\sessions.json`).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::{self, ConfigError, atomic_write};

pub const MAX_SESSIONS: usize = 50;
pub const MAX_MESSAGES_PER_SESSION: usize = 200;
const MAX_TITLE_CHARS: usize = 80;
const HISTORY_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    #[error("config directory error: {0}")]
    Config(#[from] ConfigError),
    #[error("invalid session id")]
    InvalidSessionId,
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
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    sessions: Vec<SessionRecord>,
}

fn default_version() -> u32 {
    HISTORY_SCHEMA_VERSION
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
        Self { path: dir.join("sessions.json") }
    }

    pub fn default_location() -> Result<Self, HistoryError> {
        Ok(Self { path: config::sessions_path()? })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    // Lock a stable sibling because atomic replacement changes the data file's identity.
    fn lock_transaction(&self) -> Result<fs::File, HistoryError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    fn load_file(&self) -> Result<SessionFile, HistoryError> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(SessionFile::default()),
            Err(err) => Err(HistoryError::Io(err)),
        }
    }

    fn save_file(&self, file: &SessionFile) -> Result<(), HistoryError> {
        let bytes = serde_json::to_vec_pretty(file)?;
        atomic_write(&self.path, &bytes)?;
        Ok(())
    }

    /// Lists all sessions ordered most-recently-updated first.
    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>, HistoryError> {
        let mut file = self.load_file()?;
        file.sessions.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms).then_with(|| a.id.cmp(&b.id)));
        Ok(file.sessions.iter().map(SessionSummary::from).collect())
    }

    /// Fetches a full session by ID, if it exists.
    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>, HistoryError> {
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

    /// Atomically clears all stored sessions.
    pub fn clear_all(&self) -> Result<(), HistoryError> {
        let _transaction = self.lock_transaction()?;
        self.save_file(&SessionFile::default())
    }
}

/// Top-level convenience wrappers backed by `%LOCALAPPDATA%\Helios\ai\sessions.json`.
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
}
