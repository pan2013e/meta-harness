use crate::TurnStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequestCaller {
    pub turn_id: String,
    pub handle: String,
}

/// The chat only needs routing and visibility. Results and permissions stay
/// with the individual messages and turns.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequestTurnView {
    pub request_id: String,
    pub handle: String,
    pub status: TurnStatus,
    pub helper: bool,
    pub callers: Vec<RequestCaller>,
    pub report_for: Option<String>,
    pub reveal: bool,
}

pub type RequestTurns = std::collections::BTreeMap<String, RequestTurnView>;
