//! Helios AI worker library: policy engine, secrets, config, history, instant command grammar,
//! and (once wired) streaming providers, native tools, MCP hub, and agent runner.

pub mod config;
pub mod history;
pub mod instant;
pub mod mcp;
pub mod policy;
pub mod providers;
pub mod runner;
pub mod secrets;
pub mod tools;

impl From<policy::RiskLevel> for helios_ipc::ai::RiskLevel {
    fn from(risk: policy::RiskLevel) -> Self {
        match risk {
            policy::RiskLevel::ReadOnly => Self::ReadOnly,
            policy::RiskLevel::Mutating => Self::Mutating,
            policy::RiskLevel::Destructive => Self::Destructive,
        }
    }
}

impl From<helios_ipc::ai::RiskLevel> for policy::RiskLevel {
    fn from(risk: helios_ipc::ai::RiskLevel) -> Self {
        match risk {
            helios_ipc::ai::RiskLevel::ReadOnly => Self::ReadOnly,
            helios_ipc::ai::RiskLevel::Mutating => Self::Mutating,
            helios_ipc::ai::RiskLevel::Destructive => Self::Destructive,
        }
    }
}

impl From<instant::InstantMode> for helios_ipc::shell::ShellMode {
    fn from(mode: instant::InstantMode) -> Self {
        match mode {
            instant::InstantMode::Work => Self::Work,
            instant::InstantMode::Play => Self::Play,
            instant::InstantMode::Games => Self::Games,
        }
    }
}

impl From<history::SessionMessage> for helios_ipc::ai::AiSessionMessage {
    fn from(msg: history::SessionMessage) -> Self {
        Self { role: msg.role, content: msg.content, timestamp_ms: msg.timestamp_ms }
    }
}

impl From<history::SessionSummary> for helios_ipc::ai::AiSessionSummary {
    fn from(summary: history::SessionSummary) -> Self {
        Self {
            id: summary.id,
            title: summary.title,
            updated_at_ms: summary.updated_at_ms,
            message_count: summary.message_count,
        }
    }
}

impl From<history::SessionRecord> for helios_ipc::ai::AiSessionDetail {
    fn from(record: history::SessionRecord) -> Self {
        Self {
            id: record.id,
            title: record.title,
            updated_at_ms: record.updated_at_ms,
            messages: record.messages.into_iter().map(Into::into).collect(),
        }
    }
}
