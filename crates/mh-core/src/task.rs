use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskMode {
    #[default]
    Build,
    Ask,
    Review,
    Plan,
}

impl TaskMode {
    pub fn read_only(self) -> bool {
        self != Self::Build
    }

    pub fn instruction(self) -> Option<&'static str> {
        match self {
            Self::Build => None,
            Self::Ask => Some(
                "Answer the request from available evidence. The owner selected Ask with read-only access.",
            ),
            Self::Review => Some(
                "Review the work from available evidence. Report findings and suggested fixes. The owner selected Review with read-only access.",
            ),
            Self::Plan => Some(
                "Propose ordered steps, dependencies and checks. The owner selected Plan with read-only access.",
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GuidanceScope {
    Chat,
    Project,
}

impl GuidanceScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Project => "project",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuidanceInput {
    pub scope: GuidanceScope,
    pub topic: String,
    pub text: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskGuidance {
    pub id: String,
    pub revision: i64,
    #[serde(flatten)]
    pub input: GuidanceInput,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TaskSettings {
    #[serde(default)]
    pub task_mode: TaskMode,
    #[serde(default)]
    pub task_guidance: Vec<TaskGuidance>,
}

/// The task's explicit instructions take precedence over advice in the prompt.
/// Keep every requirement and use the closest scope for each advice topic.
pub fn effective_guidance(rows: &[TaskGuidance]) -> Vec<TaskGuidance> {
    let mut advice = std::collections::BTreeMap::new();
    let mut requirements = Vec::new();
    for row in rows {
        if row.input.required {
            requirements.push(row.clone());
        } else {
            let topic = row.input.topic.trim().to_lowercase();
            if row.input.scope == GuidanceScope::Chat || !advice.contains_key(&topic) {
                advice.insert(topic, row.clone());
            }
        }
    }
    requirements.extend(advice.into_values());
    requirements
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowTemplate {
    ImplementReviewTest,
    InvestigateExplain,
}

impl WorkflowTemplate {
    pub fn title(self) -> &'static str {
        match self {
            Self::ImplementReviewTest => "Implement → Review → Test",
            Self::InvestigateExplain => "Investigate → Explain",
        }
    }

    pub fn steps(self) -> &'static [WorkflowRole] {
        match self {
            Self::ImplementReviewTest => &[
                WorkflowRole::Implement,
                WorkflowRole::Review,
                WorkflowRole::Test,
            ],
            Self::InvestigateExplain => &[WorkflowRole::Investigate, WorkflowRole::Explain],
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowRole {
    Implement,
    Review,
    Test,
    Investigate,
    Explain,
}

impl WorkflowRole {
    pub fn id(self) -> &'static str {
        match self {
            Self::Implement => "implement",
            Self::Review => "review",
            Self::Test => "test",
            Self::Investigate => "investigate",
            Self::Explain => "explain",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Implement => "Implement",
            Self::Review => "Review",
            Self::Test => "Test",
            Self::Investigate => "Investigate",
            Self::Explain => "Explain",
        }
    }

    pub fn mode(self) -> TaskMode {
        match self {
            Self::Implement | Self::Test => TaskMode::Build,
            Self::Review => TaskMode::Review,
            Self::Investigate | Self::Explain => TaskMode::Ask,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkflowStep {
    pub role: WorkflowRole,
    pub instruction: String,
    pub assignee: Option<String>,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Deserialize)]
pub struct StartWorkflow {
    pub template: WorkflowTemplate,
    pub task: String,
    pub steps: Vec<WorkflowStep>,
    pub check_command: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkflowSnapshot {
    pub template: WorkflowTemplate,
    pub task: String,
    pub steps: Vec<WorkflowStep>,
    pub check_command: Option<String>,
    pub guidance: Vec<TaskGuidance>,
    pub access: std::collections::BTreeMap<String, crate::AccessScopeSpec>,
    pub reviewers_shared_quota: bool,
    pub reviewed_head: Option<String>,
    pub checked_head: Option<String>,
    pub requested_fixes: Option<String>,
}
