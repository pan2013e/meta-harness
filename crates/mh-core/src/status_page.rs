use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorConfig {
    pub enabled: bool,
    pub adapter_id: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub custom_instructions: Option<String>,
    pub cooldown_secs: u64,
    pub heartbeat_secs: u64,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            adapter_id: "codex".into(),
            model: None,
            reasoning_effort: None,
            custom_instructions: None,
            cooldown_secs: 60,
            heartbeat_secs: 300,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorPhase {
    #[default]
    Paused,
    Idle,
    Updating,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorState {
    pub config: MonitorConfig,
    pub phase: MonitorPhase,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusFile {
    pub path: String,
    pub bytes: u64,
    pub binary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusRevision {
    pub revision: u64,
    pub summary: String,
    pub created_at: i64,
    pub files: Vec<StatusFile>,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusAlertSeverity {
    Info,
    Warning,
    Error,
}
