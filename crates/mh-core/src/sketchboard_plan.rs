use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::whiteboard::{WhiteboardDetail, WhiteboardEdgeDirection, WhiteboardNodeKind};

const MAX_TASKS: usize = 64;
const CONSULT_HOPS: u32 = 6;

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanSelection {
    Group { group_id: String },
    Cards { card_ids: Vec<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanPreview {
    pub board_id: String,
    pub revision: i64,
    pub group_id: Option<String>,
    pub hop_budget: u32,
    pub tasks: Vec<PlanTaskSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanTaskSpec {
    pub card_id: String,
    pub title: String,
    pub dependencies: Vec<String>,
    pub estimated_input_tokens: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlanRunStatus {
    Running,
    Paused,
    Cancelled,
    Completed,
}

impl PlanRunStatus {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Running | Self::Paused)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlanTaskStatus {
    Pending,
    Running,
    Done,
    Failed,
    Interrupted,
    Blocked,
    Skipped,
}

impl PlanTaskStatus {
    pub fn completed(self) -> bool {
        matches!(self, Self::Done | Self::Skipped)
    }

    pub fn locks_card(self) -> bool {
        matches!(
            self,
            Self::Running | Self::Done | Self::Failed | Self::Interrupted
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanTask {
    #[serde(flatten)]
    pub spec: PlanTaskSpec,
    pub status: PlanTaskStatus,
    pub assignee: Option<String>,
    pub turn_id: Option<String>,
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanRun {
    pub id: String,
    pub session_id: String,
    pub board_id: String,
    pub group_id: Option<String>,
    pub status: PlanRunStatus,
    pub budget: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<crate::task::WorkflowSnapshot>,
    pub tasks: Vec<PlanTask>,
}

impl PlanRun {
    pub fn new(
        session_id: String,
        preview: PlanPreview,
        assignments: &BTreeMap<String, String>,
    ) -> Self {
        Self {
            id: format!("plan_{}", uuid::Uuid::new_v4().simple()),
            session_id,
            board_id: preview.board_id,
            group_id: preview.group_id,
            status: PlanRunStatus::Running,
            budget: preview.hop_budget,
            workflow: None,
            tasks: preview
                .tasks
                .into_iter()
                .map(|spec| PlanTask {
                    assignee: assignments.get(&spec.card_id).cloned(),
                    spec,
                    status: PlanTaskStatus::Pending,
                    turn_id: None,
                    outcome: None,
                })
                .collect(),
        }
    }

    pub fn update_dependencies(&mut self) {
        let mut statuses = BTreeMap::new();
        for task in &mut self.tasks {
            if matches!(
                task.status,
                PlanTaskStatus::Pending | PlanTaskStatus::Blocked
            ) {
                let blocked = task.spec.dependencies.iter().any(|id| {
                    statuses.get(id).is_none_or(|status| {
                        matches!(
                            status,
                            PlanTaskStatus::Failed
                                | PlanTaskStatus::Interrupted
                                | PlanTaskStatus::Blocked
                        )
                    })
                });
                task.status = if blocked {
                    PlanTaskStatus::Blocked
                } else {
                    PlanTaskStatus::Pending
                };
            }
            statuses.insert(task.spec.card_id.clone(), task.status);
        }
    }

    pub fn ready(&self) -> impl Iterator<Item = &PlanTask> {
        self.tasks.iter().filter(|task| {
            task.status == PlanTaskStatus::Pending
                && task.spec.dependencies.iter().all(|id| {
                    self.tasks.iter().any(|dependency| {
                        dependency.spec.card_id == *id && dependency.status.completed()
                    })
                })
        })
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PlanError {
    #[error("Select an existing Sketchboard group.")]
    GroupNotFound,
    #[error("A selected card no longer exists.")]
    CardNotFound,
    #[error("Select between 1 and {MAX_TASKS} note or checklist cards.")]
    TaskCount,
    #[error("Include both ends of the dependency from {0} to {1}.")]
    OutsideSelection(String, String),
    #[error("The selected task dependencies contain a cycle.")]
    Cycle,
}

pub fn preview(
    board: &WhiteboardDetail,
    selection: PlanSelection,
) -> Result<PlanPreview, PlanError> {
    let nodes: BTreeMap<_, _> = board
        .document
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let can_execute = |id: &str| {
        nodes.get(id).is_some_and(|node| {
            matches!(
                node.kind,
                WhiteboardNodeKind::Note | WhiteboardNodeKind::Checklist
            ) && node.status != Some(crate::WhiteboardCardStatus::Done)
                && (node.checklist.is_empty() || node.checklist.iter().any(|item| !item.done))
        })
    };
    let (selected, group_id): (BTreeSet<_>, _) = match selection {
        PlanSelection::Group { group_id } => {
            if nodes
                .get(group_id.as_str())
                .is_none_or(|node| node.kind != WhiteboardNodeKind::Group)
            {
                return Err(PlanError::GroupNotFound);
            }
            let mut groups = BTreeSet::from([group_id.as_str()]);
            loop {
                let count = groups.len();
                for node in &board.document.nodes {
                    if node.kind == WhiteboardNodeKind::Group
                        && node
                            .group_id
                            .as_deref()
                            .is_some_and(|parent| groups.contains(parent))
                    {
                        groups.insert(node.id.as_str());
                    }
                }
                if groups.len() == count {
                    break;
                }
            }
            let selected = nodes
                .values()
                .filter(|node| {
                    can_execute(&node.id)
                        && node
                            .group_id
                            .as_deref()
                            .is_some_and(|group| groups.contains(group))
                })
                .map(|node| node.id.clone())
                .collect();
            (selected, Some(group_id))
        }
        PlanSelection::Cards { card_ids } => {
            if card_ids.iter().any(|id| !nodes.contains_key(id.as_str())) {
                return Err(PlanError::CardNotFound);
            }
            (
                card_ids.into_iter().filter(|id| can_execute(id)).collect(),
                None,
            )
        }
    };
    if selected.is_empty() || selected.len() > MAX_TASKS {
        return Err(PlanError::TaskCount);
    }

    let mut prerequisites: BTreeMap<_, BTreeSet<_>> = selected
        .iter()
        .map(|id| (id.as_str(), BTreeSet::new()))
        .collect();
    for edge in &board.document.edges {
        if edge.direction == WhiteboardEdgeDirection::Undirected
            || !can_execute(&edge.from_node_id)
            || !can_execute(&edge.to_node_id)
        {
            continue;
        }
        let from = edge.from_node_id.as_str();
        let to = edge.to_node_id.as_str();
        match (selected.contains(from), selected.contains(to)) {
            (true, true) => {
                prerequisites
                    .get_mut(to)
                    .expect("selected card")
                    .insert(from);
                if edge.direction == WhiteboardEdgeDirection::Bidirectional {
                    prerequisites
                        .get_mut(from)
                        .expect("selected card")
                        .insert(to);
                }
            }
            (true, false) | (false, true) => {
                return Err(PlanError::OutsideSelection(
                    nodes[from].title.clone(),
                    nodes[to].title.clone(),
                ));
            }
            (false, false) => {}
        }
    }

    let mut emitted = BTreeSet::new();
    let mut tasks = Vec::with_capacity(selected.len());
    while tasks.len() < selected.len() {
        let Some((&id, dependencies)) = prerequisites
            .iter()
            .find(|&(&id, dependencies)| !emitted.contains(id) && dependencies.is_subset(&emitted))
        else {
            return Err(PlanError::Cycle);
        };
        emitted.insert(id);
        let node = nodes[id];
        let estimated_input_tokens = crate::tokens::estimate_tokens(&node.title)
            + crate::tokens::estimate_tokens(&node.body)
            + node
                .checklist
                .iter()
                .map(|item| crate::tokens::estimate_tokens(&item.text))
                .sum::<u64>();
        tasks.push(PlanTaskSpec {
            card_id: id.to_owned(),
            title: node.title.clone(),
            estimated_input_tokens,
            dependencies: dependencies.iter().map(|id| (*id).to_owned()).collect(),
        });
    }
    Ok(PlanPreview {
        board_id: board.summary.id.clone(),
        revision: board.summary.revision,
        group_id,
        hop_budget: tasks.len() as u32 + CONSULT_HOPS,
        tasks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn board(edges: &[(&str, &str)]) -> WhiteboardDetail {
        let node = |id: &str, kind: &str| {
            json!({
                "id": id, "title": id, "kind": kind, "group_id": "phase",
                "x": 0.0, "y": 0.0, "w": 100.0, "h": 100.0,
                "author_kind": "user", "author_id": "user", "created_at": 1, "updated_at": 1
            })
        };
        let edges: Vec<_> = edges
            .iter()
            .enumerate()
            .map(|(i, (from, to))| {
                json!({
                    "id": format!("edge_{i}"), "from_node_id": from, "to_node_id": to,
                    "author_kind": "user", "author_id": "user", "created_at": 1, "updated_at": 1
                })
            })
            .collect();
        serde_json::from_value(json!({
            "id": "board", "title": "Plan", "revision": 3, "node_count": 5, "group_count": 1,
            "edge_count": edges.len(), "created_by": "user", "updated_by": "user", "created_at": 1, "updated_at": 1,
            "document": { "nodes": [node("phase", "group"), node("b", "checklist"),
                node("a", "note"), node("c", "note"), node("chart", "mermaid")], "edges": edges }
        })).unwrap()
    }

    #[test]
    fn orders_dependencies_and_excludes_diagrams() {
        let plan = preview(
            &board(&[("b", "a"), ("a", "chart")]),
            PlanSelection::Group {
                group_id: "phase".into(),
            },
        )
        .unwrap();
        assert_eq!(
            plan.tasks
                .iter()
                .map(|task| task.card_id.as_str())
                .collect::<Vec<_>>(),
            ["b", "a", "c"]
        );
        assert_eq!(plan.tasks[1].dependencies, ["b"]);
        assert_eq!(plan.hop_budget, 9);
    }

    #[test]
    fn rejects_cycles_and_missing_prerequisites() {
        let all = PlanSelection::Group {
            group_id: "phase".into(),
        };
        assert_eq!(
            preview(&board(&[("b", "a"), ("a", "b")]), all),
            Err(PlanError::Cycle)
        );
        let one = PlanSelection::Cards {
            card_ids: vec!["a".into()],
        };
        assert_eq!(
            preview(&board(&[("b", "a")]), one),
            Err(PlanError::OutsideSelection("b".into(), "a".into()))
        );
    }
}
