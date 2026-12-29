use crate::SwitchError;
use mh_core::IsolationMode;
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitchToolScope {
    pub workspace_read: bool,
    pub is_orchestrator: bool,
    pub isolation_mode: IsolationMode,
    pub has_project_memory: bool,
    pub is_side_chat: bool,
    pub can_publish_pr: bool,
    pub task_read_only: bool,
}

const NO_PROJECT_MEMORY: &str = "Project memory is available only in project sessions.";

pub(super) fn no_project_memory() -> SwitchError {
    SwitchError::Validation(NO_PROJECT_MEMORY.into())
}

impl SwitchToolScope {
    pub(super) fn denial(self, tool: &str) -> Option<&'static str> {
        if tool == "workspace_read_text" && !self.workspace_read {
            return Some("Workspace text reads require a consult or a read-only side chat.");
        }
        if self.is_side_chat
            && !matches!(
                tool,
                "chat_list_peers"
                    | "chat_read_messages"
                    | "attachment_read"
                    | "workspace_read_text"
                    | "trajectory_list"
                    | "trajectory_read"
                    | "whiteboard_list"
                    | "whiteboard_read"
                    | "memory_recall"
                    | "skill_list"
                    | "skill_read"
                    | "quota_get_status"
            )
        {
            return Some("Side chats have read-only tools.");
        }
        if self.task_read_only
            && (matches!(
                tool,
                "session_update_from_base"
                    | "git_publish_pr"
                    | "memory_record_fact"
                    | "memory_curate_job"
            ) || matches!(
                tool,
                "job_create" | "job_update" | "job_delete" | "job_run_now" | "job_cancel_run"
            ))
        {
            return Some("The owner selected a read-only task mode.");
        }
        if crate::job_actions::TOOLS.contains(&tool) && !self.has_project_memory {
            return Some("Scheduled jobs require a project session.");
        }
        match tool {
            "git_publish_pr"
                if !self.can_publish_pr
                    || self.isolation_mode != IsolationMode::WorktreePerMember =>
            {
                Some(
                    "PR publishing requires an unrestricted managed turn with agent GitHub access.",
                )
            }

            "session_update_from_base"
                if !self.is_orchestrator
                    || !self.has_project_memory
                    || self.isolation_mode != IsolationMode::WorktreePerMember =>
            {
                Some(
                    "Only the active orchestrator of an isolated project chat can request a base update.",
                )
            }
            "orchestrator_dispatch" if !self.is_orchestrator => {
                Some("Only the session orchestrator can dispatch agents.")
            }
            "memory_curate_job" if !self.is_orchestrator => {
                Some("Only the session orchestrator can curate completed jobs.")
            }
            "models_list_catalog" if !self.is_orchestrator => {
                Some("Only the session orchestrator can list the model catalog.")
            }
            "whiteboard_create_board" if !self.is_orchestrator => {
                Some("Only the session orchestrator can create new whiteboards.")
            }
            "peer_consult" if self.isolation_mode == IsolationMode::SharedCwd => Some(
                "Synchronous consultations require isolated worktrees. Use chat_send_message in shared folder sessions.",
            ),
            "memory_recall" | "memory_record_fact" | "memory_curate_job"
                if !self.has_project_memory =>
            {
                Some(NO_PROJECT_MEMORY)
            }
            _ => None,
        }
    }
}

const SWITCH_TOOL_NAMES: &[&str] = &[
    "workspace_read_text",
    "chat_list_peers",
    "chat_read_messages",
    "attachment_read",
    "chat_send_message",
    "user_ask_question",
    "session_read",
    "session_update_from_base",
    "git_publish_pr",
    "peer_consult",
    "trajectory_list",
    "trajectory_read",
    "memory_recall",
    "memory_record_fact",
    "quota_get_status",
    "models_list_catalog",
    "skill_list",
    "skill_read",
    "orchestrator_dispatch",
    "memory_curate_job",
    "whiteboard_list",
    "whiteboard_read",
    "whiteboard_mutate",
    "whiteboard_create_board",
];

pub fn is_registered_switch_tool(name: &str) -> bool {
    SWITCH_TOOL_NAMES.contains(&name) || crate::job_actions::TOOLS.contains(&name)
}

pub fn list_switch_tools_for_scope(scope: SwitchToolScope) -> Vec<Value> {
    list_switch_tools()
        .into_iter()
        .filter(|tool| {
            tool["name"]
                .as_str()
                .is_some_and(|name| scope.denial(name).is_none())
        })
        .collect()
}

pub fn list_switch_tools() -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name":"workspace_read_text",
            "description":"Read UTF-8 text in this checkout without a shell. Use a relative file path. Pages are limited to 32 KiB and files to 8 MiB. Continue at next_line when present.",
            "inputSchema":{"type":"object","properties":{
                "path":{"type":"string","minLength":1,"maxLength":4096},
                "line":{"type":"integer","minimum":1,"default":1},
                "limit":{"type":"integer","minimum":1,"maximum":200,"default":100}
            },"required":["path"],"additionalProperties":false}
        }),
        json!({
            "name": "chat_list_peers",
            "description": "List all session group-chat members, roles, live states, active models, and worktree branches.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "chat_read_messages",
            "description": "Read recent messages from the session group chat.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "before_seq": { "type": "integer" }
                }
            }
        }),
        json!({
            "name": "chat_send_message",
            "description": "Post a message into the group chat and asynchronously trigger any @mentioned recipients.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": { "type": "array", "items": { "type": "string" } },
                    "content": { "type": "string" }
                },
                "required": ["content"]
            }
        }),
        json!({
            "name": "user_ask_question",
            "description": "Ask the user one task question or confirmation in the current chat and wait for an answer, decline, or cancellation. For multiple-choice questions, pass up to eight text choices in options; an optional custom free-text alternative (Other) is enabled by default (allow_other: true) so the user can always type their own answer. Never request credentials.",
            "inputSchema": {
                "type": "object", "properties": {
                    "question": { "type": "string" },
                    "options": { "type": "array", "items": { "type": "string" }, "maxItems": 8 },
                    "allow_other": { "type": "boolean", "default": true }
                }, "required": ["question"], "additionalProperties": false
            }
        }),
        json!({
            "name": "attachment_read",
            "description": "Read a bounded page of an attachment shared in this chat as Base64.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "attachment_id": {"type": "string"},
                    "offset_bytes": {"type": "integer", "minimum": 0},
                    "max_bytes": {"type": "integer", "minimum": 1, "maximum": 16384}
                },
                "required": ["attachment_id"]
            }
        }),
        json!({
            "name": "session_read",
            "description": "Read chat history from another Meta-Harness session whose exact ID the user shared in this chat.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 25 },
                    "before_seq": { "type": "integer" }
                },
                "required": ["session_id"]
            }
        }),
        json!({
            "name": "peer_consult",
            "description": "Synchronously consult another session member mid-turn and await their answer (protected against deadlock cycles).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string" },
                    "question": { "type": "string" },
                    "context_turn_id": { "type": "string" }
                },
                "required": ["target", "question"]
            }
        }),
        json!({
            "name": "trajectory_list",
            "description": "List recent turn trajectories for this session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "member": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                }
            }
        }),
        json!({
            "name": "trajectory_read",
            "description": "Read a peer harness's trajectory at summary, tool_calls, diffs, or paginated full detail.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "turn_id": { "type": "string" },
                    "detail": { "type": "string", "enum": ["summary", "tool_calls", "diffs", "full"] },
                    "page": { "type": "integer", "minimum": 0 }
                },
                "required": ["turn_id"]
            }
        }),
        json!({
            "name": "memory_recall",
            "description": "Query high-level project episodic memory (who did what job, touched modules, and project facts).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                }
            }
        }),
        json!({
            "name": "memory_record_fact",
            "description": "Suggest a durable project fact for owner review. To correct an outdated agent-authored fact, pass its ID and updated_at from memory_recall so the correction replaces it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "category": { "type": "string" },
                    "summary": { "type": "string" },
                    "fact_id": { "type": "string" },
                    "expected_updated_at": { "type": "integer" }
                },
                "required": ["summary"]
            }
        }),
        json!({
            "name": "quota_get_status",
            "description": "Retrieve normalized subscription usage and 5h/weekly headroom across all configured adapters.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "models_list_catalog",
            "description": "List discovered ACP configOptions (models, reasoning efforts) and strengths per adapter/member.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "skill_list",
            "description": "List all enabled Agent Skills available in this session (including preinstalled Meta-Harness Docs, user-installed skills, and repo-local .agents/skills).",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "skill_read",
            "description": "Read a skill's SKILL.md or supporting reference/script file (e.g. 'references/architecture-and-crates.md').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "skill": { "type": "string", "description": "Skill slug/id (e.g. 'meta-harness-docs')" },
                    "path": { "type": "string", "description": "Relative file inside the skill folder (defaults to 'SKILL.md')" }
                },
                "required": ["skill"]
            }
        }),
        json!({
            "name": "orchestrator_dispatch",
            "description": "Dispatch tasks to executor worktrees. Each member's last direct user turn takes precedence over proposed model and effort in this chat.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "rationale": { "type": "string" },
                    "dispatches": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "target": { "type": "string" },
                                "model": { "type": "string" },
                                "effort": { "type": "string" },
                                "task_brief": { "type": "string" },
                                "mode": { "type": "string", "enum": ["parallel", "sequential"] },
                                "read_only": { "type": "boolean" },
                                "writable_paths": { "type": "array", "items": { "type": "string" } },
                                "read_only_paths": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["target", "task_brief"]
                        }
                    }
                },
                "required": ["rationale", "dispatches"]
            }
        }),
        json!({
            "name": "memory_curate_job",
            "description": "Record a curated high-level episodic memory entry summarizing a completed job.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "member_handle": { "type": "string" },
                    "turn_id": { "type": "string" },
                    "task_brief": { "type": "string" },
                    "curated_summary": { "type": "string" },
                    "touched_modules": { "type": "array", "items": { "type": "string" } },
                    "outcome": { "type": "string" },
                    "project_fact": { "type": "string" }
                },
                "required": ["member_handle", "curated_summary"]
            }
        }),
        json!({
            "name": "whiteboard_list",
            "description": "List available Sketchboards for this project or Quick Session with revision and card counts. Link to a board in chat with [Board title](#sketchboard/<board_id>).",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "whiteboard_read",
            "description": "Read Sketchboard cards and arrows (defaults to the active board and omits layout coordinates). Pass detail=\"full\", group_id, or node_ids for full card text. Link to a card in chat with [Card title](#sketchboard/<board_id>/<card_id>).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board_id": { "type": "string" },
                    "detail": { "type": "string", "enum": ["summary", "full"] },
                    "group_id": { "type": "string" },
                    "node_ids": { "type": "array", "items": { "type": "string" } }
                }
            }
        }),
        json!({
            "name": "whiteboard_mutate",
            "description": "Batch-edit whiteboard cards and arrows. Omit coordinates and dimensions by default; the server sizes from content and places related cards together. Use group_id or placement.relative_to to express placement intent. The result includes final card geometry. Agents cannot edit or delete human-locked cards; add annotations or arrows instead.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board_id": { "type": "string" },
                    "expected_revision": { "type": "integer", "minimum": 1 },
                    "ops": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "op": {
                                    "type": "string",
                                    "enum": [
                                        "add_node",
                                        "update_node",
                                        "fit_node",
                                        "delete_node",
                                        "add_annotation",
                                        "add_edge",
                                        "update_edge",
                                        "delete_edge",
                                        "auto_arrange"
                                    ]
                                }
                            },
                            "required": ["op"]
                        }
                    }
                },
                "required": ["expected_revision", "ops"]
            }
        }),
        json!({
            "name": "whiteboard_create_board",
            "description": "Create a new named whiteboard for this project or Quick Session and optionally set it as the session's active board.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "set_active": { "type": "boolean" }
                },
                "required": ["title"]
            }
        }),
    ];
    tools.push(json!({
        "name": "git_publish_pr",
        "description": "Publish one managed commit (default HEAD) or selected workspace paths on a remote GitHub base. Leaves the managed checkout and integration unchanged.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "commit": { "type": "string", "description": "HEAD or the full ID of a single commit" },
                "paths": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                "base": { "type": "string" },
                "branch": { "type": "string" },
                "title": { "type": "string" },
                "body": { "type": "string" },
                "draft": { "type": "boolean" }
            },
            "required": ["base", "branch", "title", "body"],
            "additionalProperties": false
        }
    }));
    tools.extend(crate::job_actions::tools());
    tools.push(json!({"name":"session_update_from_base",
        "description":"Propose an update from the project base branch. The owner can approve now. The update waits for any occupied checkouts.",
        "inputSchema":{"type":"object","properties":{},"additionalProperties":false}}));
    tools
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn registered_switch_tool_matches_catalog() {
        let tools = list_switch_tools();
        let catalog_names: HashSet<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        let registered = SWITCH_TOOL_NAMES
            .iter()
            .chain(crate::job_actions::TOOLS)
            .copied()
            .collect::<HashSet<_>>();
        assert_eq!(catalog_names, registered);
        assert_eq!(catalog_names.len(), tools.len());
        for name in &catalog_names {
            assert!(is_registered_switch_tool(name), "missing {name}");
        }
        assert!(!is_registered_switch_tool("not_a_switch_tool"));
    }
}
