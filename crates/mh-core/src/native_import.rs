use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::TrajectoryEventKind;

pub const NATIVE_ADAPTERS: [&str; 3] = ["codex", "claude", "antigravity"];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NativeProfile {
    Default,
    Separate,
}

#[derive(Debug, Clone, Serialize)]
pub struct NativeSession {
    pub native_id: String,
    pub title: String,
    pub cwd: Option<String>,
    pub updated_at: i64,
    pub message_count: usize,
    pub step_count: usize,
    pub size_bytes: u64,
    #[serde(skip)]
    pub internal: bool,
}

#[derive(Debug, Clone)]
pub struct NativeTranscript {
    pub session: NativeSession,
    pub entries: Vec<NativeEntry>,
}

#[derive(Debug, Clone)]
pub struct NativeEntry {
    pub created_at: i64,
    pub content: NativeContent,
}

#[derive(Debug, Clone)]
pub enum NativeContent {
    User(String),
    Assistant(String),
    Step(TrajectoryEventKind, Value),
}
