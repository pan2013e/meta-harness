use serde::{Deserialize, Deserializer, Serialize};

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhiteboardNodeKind {
    Note,
    Checklist,
    CodeRef,
    Mermaid,
    Group,
}

impl WhiteboardNodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Checklist => "checklist",
            Self::CodeRef => "code_ref",
            Self::Mermaid => "mermaid",
            Self::Group => "group",
        }
    }

    pub fn default_size(self) -> (f64, f64) {
        match self {
            Self::Note => (288.0, 144.0),
            Self::Checklist => (288.0, 176.0),
            Self::CodeRef => (304.0, 128.0),
            Self::Mermaid => (432.0, 240.0),
            Self::Group => (640.0, 440.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhiteboardCardStatus {
    Draft,
    Agreed,
    Blocked,
    Done,
}

impl WhiteboardCardStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Agreed => "agreed",
            Self::Blocked => "blocked",
            Self::Done => "done",
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhiteboardEdgeDirection {
    #[default]
    Directed,
    Bidirectional,
    Undirected,
}

impl WhiteboardEdgeDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Directed => "directed",
            Self::Bidirectional => "bidirectional",
            Self::Undirected => "undirected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhiteboardAuthorKind {
    User,
    Agent,
}

impl WhiteboardAuthorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "agent" => Self::Agent,
            _ => Self::User,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhiteboardPlacementHint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhiteboardChecklistItem {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhiteboardChecklistItemInput {
    #[serde(default)]
    pub id: Option<String>,
    pub text: String,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub assignee: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhiteboardAnnotation {
    pub id: String,
    pub author_kind: WhiteboardAuthorKind,
    pub author_id: String,
    pub text: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhiteboardCodeRef {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WhiteboardNode {
    pub id: String,
    pub kind: WhiteboardNodeKind,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WhiteboardCardStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checklist: Vec<WhiteboardChecklistItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_ref: Option<WhiteboardCodeRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<WhiteboardAnnotation>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub author_kind: WhiteboardAuthorKind,
    pub author_id: String,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub size_locked: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhiteboardEdge {
    pub id: String,
    pub from_node_id: String,
    pub to_node_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub direction: WhiteboardEdgeDirection,
    pub author_kind: WhiteboardAuthorKind,
    pub author_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct WhiteboardDocument {
    #[serde(default)]
    pub nodes: Vec<WhiteboardNode>,
    #[serde(default)]
    pub edges: Vec<WhiteboardEdge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_layout_anchor: Option<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhiteboardSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub is_default: bool,
    pub revision: i64,
    pub node_count: usize,
    pub group_count: usize,
    pub edge_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
    pub created_by: String,
    pub updated_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WhiteboardDetail {
    #[serde(flatten)]
    pub summary: WhiteboardSummary,
    pub document: WhiteboardDocument,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhiteboardRevisionEntry {
    pub id: i64,
    pub board_id: String,
    pub revision: i64,
    pub actor_kind: WhiteboardAuthorKind,
    pub actor_id: String,
    pub summary: String,
    #[serde(default)]
    pub changed_node_ids: Vec<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WhiteboardMutationOp {
    AddNode {
        #[serde(default)]
        id: Option<String>,
        kind: WhiteboardNodeKind,
        title: String,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        status: Option<WhiteboardCardStatus>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        group_id: Option<String>,
        #[serde(default)]
        checklist: Option<Vec<WhiteboardChecklistItemInput>>,
        #[serde(default)]
        code_ref: Option<WhiteboardCodeRef>,
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        w: Option<f64>,
        #[serde(default)]
        h: Option<f64>,
        #[serde(default)]
        locked: Option<bool>,
        #[serde(default)]
        placement: Option<WhiteboardPlacementHint>,
    },
    UpdateNode {
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        body: Option<String>,
        #[serde(default, deserialize_with = "deserialize_double_option")]
        status: Option<Option<WhiteboardCardStatus>>,
        #[serde(default, deserialize_with = "deserialize_double_option")]
        color: Option<Option<String>>,
        #[serde(default, deserialize_with = "deserialize_double_option")]
        group_id: Option<Option<String>>,
        #[serde(default)]
        checklist: Option<Vec<WhiteboardChecklistItemInput>>,
        #[serde(default, deserialize_with = "deserialize_double_option")]
        code_ref: Option<Option<WhiteboardCodeRef>>,
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        w: Option<f64>,
        #[serde(default)]
        h: Option<f64>,
        #[serde(default)]
        locked: Option<bool>,
    },
    DeleteNode {
        id: String,
    },
    FitNode {
        id: String,
    },
    AddAnnotation {
        node_id: String,
        text: String,
    },
    AddEdge {
        #[serde(default)]
        id: Option<String>,
        from_node_id: String,
        to_node_id: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        direction: Option<WhiteboardEdgeDirection>,
    },
    UpdateEdge {
        id: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        direction: Option<WhiteboardEdgeDirection>,
    },
    DeleteEdge {
        id: String,
    },
    AutoArrange {
        #[serde(default)]
        group_id: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhiteboardMutationOutcome {
    pub board: WhiteboardDetail,
    pub revision_entry: WhiteboardRevisionEntry,
    pub added_node_ids: Vec<String>,
    pub updated_node_ids: Vec<String>,
    pub deleted_node_ids: Vec<String>,
    pub added_edge_ids: Vec<String>,
    pub updated_edge_ids: Vec<String>,
    pub deleted_edge_ids: Vec<String>,
    pub annotated_node_ids: Vec<String>,
}
