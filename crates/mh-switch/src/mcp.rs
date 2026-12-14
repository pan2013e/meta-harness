use std::sync::Arc;

use serde_json::{Value, json};

use mh_core::{
    DispatchTaskSpec, IsolationMode, TrajectoryDetailLevel, WhiteboardAuthorKind, WhiteboardDetail,
    WhiteboardEdgeDirection, WhiteboardMutationOp, WhiteboardNode, WsEvent,
};
use mh_store::{CreateWhiteboardParams, PatchSessionParams, RecordEpisodicJobParams};

use crate::orchestrator::truncate_str;
use crate::{SwitchEngine, SwitchError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitchToolScope {
    pub is_orchestrator: bool,
    pub isolation_mode: IsolationMode,
    pub has_project_memory: bool,
    pub is_side_chat: bool,
    pub can_publish_pr: bool,
    pub task_read_only: bool,
}

const NO_PROJECT_MEMORY: &str = "Project memory is available only in project sessions.";

fn no_project_memory() -> SwitchError {
    SwitchError::Validation(NO_PROJECT_MEMORY.into())
}

impl SwitchToolScope {
    fn denial(self, tool: &str) -> Option<&'static str> {
        if self.is_side_chat
            && !matches!(
                tool,
                "chat_list_peers"
                    | "chat_read_messages"
                    | "attachment_read"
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

pub async fn execute_mcp_tool(
    engine: &Arc<SwitchEngine>,
    session_id: &str,
    caller: &str,
    tool_name: &str,
    args: Value,
) -> Result<Value, SwitchError> {
    let session = engine.store.get_session(session_id)?;
    let parent = session
        .side_chat_parent_id
        .as_deref()
        .map(|id| engine.store.get_session(id))
        .transpose()?;
    let reference_session = parent.as_ref().unwrap_or(&session);
    if let Some(reason) = engine.tool_scope(&session, caller).await.denial(tool_name) {
        return Err(SwitchError::Validation(reason.into()));
    }
    let active_turn = if matches!(
        tool_name,
        "chat_send_message"
            | "attachment_read"
            | "peer_consult"
            | "user_ask_question"
            | "memory_record_fact"
            | "orchestrator_dispatch"
            | "memory_curate_job"
            | "whiteboard_mutate"
            | "whiteboard_create_board"
            | "job_create"
            | "job_update"
            | "job_delete"
            | "job_run_now"
            | "job_cancel_run"
            | "session_update_from_base"
            | "git_publish_pr"
    ) {
        Some(
            engine
                .require_active_mcp_turn(session_id, caller, None)
                .await?,
        )
    } else if matches!(tool_name, "skill_list" | "skill_read" | "whiteboard_read") {
        engine
            .require_active_mcp_turn(session_id, caller, None)
            .await
            .ok()
    } else {
        None
    };
    if let Some(turn) = &active_turn
        && !matches!(
            tool_name,
            "attachment_read" | "skill_list" | "skill_read" | "whiteboard_read"
        )
    {
        turn.activity.mark_uncertain_effects();
    }
    let _paused = active_turn
        .as_ref()
        .filter(|_| matches!(tool_name, "peer_consult" | "user_ask_question"))
        .map(|turn| turn.activity.pause());

    if crate::job_actions::TOOLS.contains(&tool_name) {
        return engine
            .execute_job_tool(&session, caller, active_turn.as_ref(), tool_name, args)
            .await;
    }

    match tool_name {
        "git_publish_pr" => {
            engine
                .publish_managed_pr(
                    &session,
                    caller,
                    active_turn.as_ref().ok_or(SwitchError::Cancelled)?,
                    args,
                )
                .await
        }
        "session_update_from_base" => {
            engine
                .propose_base_update(
                    &session,
                    caller,
                    active_turn.as_ref().ok_or(SwitchError::Cancelled)?,
                )
                .await
        }
        "chat_list_peers" => {
            let members = engine.store.list_members(&reference_session.id)?;
            let available = engine.available_members(&members).await;
            let statuses = engine.get_member_statuses(&reference_session.id).await;
            let list: Vec<Value> = members
                .into_iter()
                .filter(|m| available.contains(&m.handle))
                .map(|m| {
                    let (st, turn_id) = statuses
                        .get(&m.handle)
                        .cloned()
                        .unwrap_or((mh_core::MemberStatus::Hibernated, None));
                    let turn = turn_id.as_deref().map(|id| engine.store.get_trajectory(id)).transpose()?;
                    Ok::<_, mh_store::StoreError>(                    json!({
                        "handle": m.handle,
                        "adapter_id": m.adapter_id,
                        "display_name": m.display_name,
                        "role": m.role,
                        "available": true,
                        "status": st,
                        "current_turn_id": turn_id,
                        "active_model": turn.as_ref().and_then(|turn| turn.model.as_deref()).or(m.active_model.as_deref()),
                        "active_effort": turn.as_ref().and_then(|turn| turn.effort.as_deref()).or(m.active_effort.as_deref()),
                        "default_model": m.active_model,
                        "default_effort": m.active_effort,
                        "worktree_branch": m.worktree_branch,
                    }))
                })
                .collect::<Result<_, _>>()?;
            Ok(json!({ "peers": list }))
        }
        "chat_read_messages" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(40) as u32;
            let before_seq = args.get("before_seq").and_then(|v| v.as_i64());
            let msgs = engine
                .store
                .list_messages(&reference_session.id, before_seq, limit)?;
            Ok(json!({ "messages": msgs }))
        }
        "user_ask_question" => {
            let mut field = json!({"type":"string", "title":"Your answer", "minLength":1});
            let allow_other = match args.get("allow_other") {
                None | Some(Value::Null) => true,
                Some(value) => value.as_bool().ok_or_else(|| {
                    SwitchError::Validation("allow_other must be a boolean.".into())
                })?,
            };
            if let Some(options) = args.get("options") {
                let options = options
                    .as_array()
                    .filter(|options| options.len() <= 8)
                    .ok_or_else(|| {
                        SwitchError::Validation("Provide up to eight text choices.".into())
                    })?;
                if !options.is_empty() {
                    field["enum"] = json!(options);
                    if allow_other {
                        field["x-allow-custom"] = json!(true);
                    }
                }
            }
            let question = mh_core::Question::from_form(
                args["question"].as_str().unwrap_or_default(),
                &json!({"type":"object", "properties":{"answer":field}, "required":["answer"]}),
            )
            .map_err(SwitchError::Validation)?;
            Ok(json!(engine.ask_user(session_id, caller, question).await?))
        }
        "attachment_read" => {
            let id = args
                .get("attachment_id")
                .and_then(Value::as_str)
                .ok_or_else(|| SwitchError::Validation("attachment_id is required.".into()))?;
            let range = |key: &str, default: u32| -> Result<u32, SwitchError> {
                args.get(key).map_or(Ok(default), |value| {
                    value
                        .as_u64()
                        .and_then(|value| u32::try_from(value).ok())
                        .ok_or_else(|| SwitchError::Validation(format!("Invalid {key}.")))
                })
            };
            let offset = range("offset_bytes", 0)?;
            let limit = range("max_bytes", 16 * 1024)?;
            for source in std::iter::once(&session).chain(parent.as_ref()) {
                if let Some(page) = engine
                    .store
                    .attachment_page(&source.id, id, offset, limit)?
                {
                    return Ok(page);
                }
            }
            Err(SwitchError::NotFound(
                "Attachment not found in this chat.".into(),
            ))
        }
        "session_read" => {
            let target = args
                .get("session_id")
                .and_then(Value::as_str)
                .filter(|id| {
                    !id.is_empty()
                        && id.len() <= 64
                        && id
                            .bytes()
                            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
                })
                .ok_or_else(|| SwitchError::Validation("Provide an exact session ID.".into()))?;
            if target != session_id && !engine.store.user_shared_session_id(session_id, target)? {
                return Err(SwitchError::Validation(
                    "The user must share that session ID in this chat before agents can read it."
                        .into(),
                ));
            }
            let target_session = engine.store.get_session(target)?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(15)
                .clamp(1, 25) as u32;
            let before = args.get("before_seq").and_then(Value::as_i64);
            let mut messages = engine.store.list_messages(target, before, limit + 1)?;
            let has_more = messages.len() > limit as usize;
            if has_more {
                messages.remove(0);
            }
            let next_before_seq = messages
                .first()
                .filter(|_| has_more)
                .map(|message| message.seq);
            let messages = messages.into_iter().map(|message| json!({
                "seq": message.seq, "sender": message.sender_id, "sender_kind": message.sender_kind,
                "kind": message.kind, "content": truncate_str(&message.content, 2_000),
                "created_at": message.created_at
            })).collect::<Vec<_>>();
            Ok(
                json!({ "session_id": target, "title": target_session.title, "messages": messages, "next_before_seq": next_before_seq }),
            )
        }
        "chat_send_message" => {
            let content = args
                .get("content")
                .and_then(|v| v.as_str())
                .ok_or_else(|| SwitchError::Validation("missing `content`".into()))?
                .to_string();
            let to: Vec<String> = args
                .get("to")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.trim_start_matches('@').to_string()))
                        .collect()
                })
                .unwrap_or_default();

            engine
                .send_peer_message(
                    session_id,
                    caller,
                    to,
                    content,
                    active_turn.as_ref().ok_or(SwitchError::Cancelled)?,
                )
                .await
        }
        "peer_consult" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or_else(|| SwitchError::Validation("missing `target`".into()))?
                .trim_start_matches('@')
                .to_string();
            let question = args
                .get("question")
                .and_then(|v| v.as_str())
                .ok_or_else(|| SwitchError::Validation("missing `question`".into()))?
                .to_string();
            let context_turn_id = args
                .get("context_turn_id")
                .and_then(|v| v.as_str())
                .map(str::to_string);

            engine
                .run_peer_consult(
                    session_id,
                    caller,
                    &target,
                    &question,
                    context_turn_id,
                    active_turn.as_ref().ok_or(SwitchError::Cancelled)?,
                )
                .await
        }
        "trajectory_list" => {
            let member = args
                .get("member")
                .or_else(|| args.get("harness"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim_start_matches('@'));
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as u32;
            let list = engine
                .store
                .list_trajectories(&reference_session.id, member, limit)?;
            Ok(json!({ "trajectories": list }))
        }
        "trajectory_read" => {
            let turn_id = args
                .get("turn_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| SwitchError::Validation("missing `turn_id`".into()))?;
            if engine.store.get_trajectory(turn_id)?.session_id != reference_session.id {
                return Err(SwitchError::NotFound(format!("trajectory {turn_id}")));
            }
            let detail_str = args
                .get("detail")
                .and_then(|v| v.as_str())
                .unwrap_or("summary");
            let page = args.get("page").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let detail = TrajectoryDetailLevel::parse(detail_str);

            let res = engine
                .store
                .read_trajectory_paginated(turn_id, detail, page, 16_384)?;

            Ok(json!({
                "trajectory": res.trajectory,
                "detail": res.detail,
                "page": res.page,
                "has_more": res.has_more,
                "events": res.events,
            }))
        }
        "memory_recall" => {
            let query = args.get("query").and_then(|v| v.as_str());
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as u32;
            let project_id = session
                .project_id
                .as_deref()
                .ok_or_else(no_project_memory)?;
            let jobs = engine.store.recall_jobs(project_id, query, limit)?;
            let facts = engine.store.recall_facts(project_id, query, 20)?;
            Ok(json!({ "jobs": jobs, "facts": facts }))
        }
        "memory_record_fact" => {
            let project_id = session
                .project_id
                .as_deref()
                .ok_or_else(no_project_memory)?;
            let category = args.get("category").and_then(|v| v.as_str());
            let summary = args
                .get("summary")
                .and_then(|v| v.as_str())
                .ok_or_else(|| SwitchError::Validation("missing `summary`".into()))?;
            let turn = active_turn.as_ref().ok_or(SwitchError::Cancelled)?;
            if args.get("fact_id").is_none() {
                let category = category.unwrap_or("architecture");
                engine
                    .with_active_mcp_turn(session_id, caller, turn, || {
                        engine
                            .store
                            .suggest_project_fact(project_id, category, summary, caller)?;
                        Ok(())
                    })
                    .await?;
                return Ok(json!({"status":"suggested", "summary":summary}));
            }
            let fact = if let Some(fact_id) = args.get("fact_id").and_then(Value::as_str) {
                let updated_at = args.get("expected_updated_at").and_then(Value::as_i64)
                    .ok_or_else(|| SwitchError::Validation("Read the fact with memory_recall and supply its updated_at as expected_updated_at.".into()))?;
                engine.store.revise_fact(
                    project_id,
                    fact_id,
                    category,
                    summary,
                    Some(caller),
                    updated_at,
                )?
            } else {
                return Err(SwitchError::Validation("Supply a valid fact ID.".into()));
            };
            let _ = engine
                .events_tx
                .send(WsEvent::MemoryFactUpdated { fact: fact.clone() });
            Ok(json!({ "fact": fact }))
        }
        "quota_get_status" => {
            let cfg = engine.config.read().await.clone();
            let snapshots = engine.quota.all_snapshots(&cfg).await;
            Ok(json!({ "quotas": snapshots }))
        }
        "models_list_catalog" => {
            let cfg = engine.config.read().await.clone();
            let members = engine.store.list_members(session_id)?;
            let available = engine.available_members(&members).await;
            let mut catalog = Vec::new();
            for m in members
                .into_iter()
                .filter(|m| available.contains(&m.handle))
            {
                let opts = engine
                    .supervisor
                    .get_discovered_options(session_id, &m.handle)
                    .await;
                let char_info = cfg.adapters.get(&m.adapter_id).map(|a| &a.characteristics);
                catalog.push(json!({
                    "handle": m.handle,
                    "adapter_id": m.adapter_id,
                    "role": m.role,
                    "available": true,
                    "discovered_options": opts,
                    "characteristics": char_info,
                }));
            }
            Ok(json!({ "catalog": catalog }))
        }
        "skill_list" => {
            let member_wt = engine
                .store
                .get_member(session_id, caller)
                .ok()
                .and_then(|m| m.worktree_path)
                .map(std::path::PathBuf::from);
            let skills: Vec<mh_core::SkillSummary> = engine
                .list_session_skills(
                    &session,
                    active_turn
                        .as_ref()
                        .map(|turn| turn.workspace.as_path())
                        .or(member_wt.as_deref()),
                )?
                .into_iter()
                .filter(|s| s.enabled)
                .collect();
            Ok(json!({ "skills": skills }))
        }
        "skill_read" => {
            let skill_id = args
                .get("skill")
                .or_else(|| args.get("id"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| SwitchError::Validation("missing `skill`".into()))?;
            let rel_path = args.get("path").and_then(|v| v.as_str());
            let member_wt = engine
                .store
                .get_member(session_id, caller)
                .ok()
                .and_then(|m| m.worktree_path)
                .map(std::path::PathBuf::from);
            let detail = engine.resolve_enabled_skill_read(
                &session,
                active_turn
                    .as_ref()
                    .map(|turn| turn.workspace.as_path())
                    .or(member_wt.as_deref()),
                skill_id,
                rel_path,
            )?;
            if let Some(turn) = &active_turn {
                engine
                    .with_active_mcp_turn(session_id, caller, turn, || {
                        engine.record_skill_use(session_id, &turn.turn_id, &detail.skill);
                        Ok(())
                    })
                    .await?;
            }
            Ok(json!({
                "skill": detail.skill,
                "file_path": detail.file_path,
                "content": detail.content,
            }))
        }
        "orchestrator_dispatch" => {
            let rationale = args
                .get("rationale")
                .and_then(|v| v.as_str())
                .unwrap_or("Orchestrated dispatch")
                .to_string();
            let raw_dispatches = args
                .get("dispatches")
                .ok_or_else(|| SwitchError::Validation("missing `dispatches`".into()))?;
            let dispatches: Vec<DispatchTaskSpec> = serde_json::from_value(raw_dispatches.clone())
                .map_err(|e| SwitchError::Validation(format!("invalid dispatches: {e}")))?;
            if dispatches.is_empty() {
                return Err(SwitchError::Validation(
                    "`dispatches` array must not be empty".into(),
                ));
            }
            let dispatch_id = engine
                .submit_dispatch(
                    session_id,
                    caller,
                    rationale,
                    dispatches,
                    active_turn.as_ref(),
                )
                .await?;
            Ok(json!({ "dispatch_id": dispatch_id, "status": "scheduled" }))
        }
        "memory_curate_job" => {
            let member_handle = args
                .get("member_handle")
                .and_then(|v| v.as_str())
                .ok_or_else(|| SwitchError::Validation("missing `member_handle`".into()))?
                .trim_start_matches('@')
                .to_string();
            let curated_summary = args
                .get("curated_summary")
                .and_then(|v| v.as_str())
                .ok_or_else(|| SwitchError::Validation("missing `curated_summary`".into()))?
                .to_string();
            let turn_id = args
                .get("turn_id")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let task_brief = args
                .get("task_brief")
                .and_then(|v| v.as_str())
                .unwrap_or(&curated_summary)
                .to_string();
            let touched_modules: Vec<String> = args
                .get("touched_modules")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let outcome = args
                .get("outcome")
                .and_then(|v| v.as_str())
                .unwrap_or("completed")
                .to_string();

            let project_id = session
                .project_id
                .as_deref()
                .ok_or_else(no_project_memory)?;
            let member = engine.store.get_member(session_id, &member_handle).ok();
            let traj = turn_id
                .as_deref()
                .map(|id| engine.store.get_trajectory(id))
                .transpose()?;
            if let Some(trajectory) = &traj
                && trajectory.session_id != session_id
            {
                return Err(SwitchError::NotFound(format!(
                    "trajectory {}",
                    trajectory.turn_id
                )));
            }

            let mut job = None;
            let turn = active_turn.as_ref().ok_or(SwitchError::Cancelled)?;
            engine
                .with_active_mcp_turn(session_id, caller, turn, || {
                    job =
                        Some(
                            engine.store.record_curated_job(RecordEpisodicJobParams {
                                project_id: project_id.to_owned(),
                                session_id: Some(session_id.to_string()),
                                turn_id,
                                member_handle: member_handle.clone(),
                                adapter_id: member
                                    .as_ref()
                                    .map(|m| m.adapter_id.clone())
                                    .unwrap_or_else(|| member_handle.clone()),
                                model: traj.as_ref().and_then(|t| t.model.clone()).or_else(|| {
                                    member.as_ref().and_then(|m| m.active_model.clone())
                                }),
                                effort: traj.as_ref().and_then(|t| t.effort.clone()).or_else(
                                    || member.as_ref().and_then(|m| m.active_effort.clone()),
                                ),
                                task_brief: truncate_str(&task_brief, 240),
                                curated_summary: truncate_str(&curated_summary, 400),
                                touched_modules: touched_modules
                                    .into_iter()
                                    .filter(|module| !module.trim().is_empty())
                                    .take(8)
                                    .collect(),
                                outcome,
                                curated_by: caller.to_string(),
                                pinned: false,
                            })?,
                        );

                    if let Some(fact_text) = args.get("project_fact").and_then(|v| v.as_str())
                        && !fact_text.trim().is_empty()
                    {
                        engine.store.suggest_project_fact(
                            project_id,
                            "ownership",
                            fact_text,
                            caller,
                        )?;
                    }
                    Ok(())
                })
                .await?;
            let job = job.ok_or(SwitchError::Cancelled)?;

            let _ = engine
                .events_tx
                .send(WsEvent::MemoryJobCurated { job: job.clone() });
            Ok(json!({ "job": job }))
        }
        "whiteboard_list" => {
            let (owner_proj, owner_sess) = whiteboard_owner(reference_session);
            let boards = engine
                .store
                .list_whiteboards(owner_proj, owner_sess, false)
                .map_err(map_wb_err)?;
            let active_id = reference_session
                .active_whiteboard_id
                .as_deref()
                .filter(|id| boards.iter().any(|b| b.id == *id))
                .or_else(|| boards.first().map(|b| b.id.as_str()));
            let list: Vec<Value> = boards
                .iter()
                .map(|b| {
                    json!({
                        "id": b.id,
                        "title": b.title,
                        "revision": b.revision,
                        "node_count": b.node_count,
                        "edge_count": b.edge_count,
                        "active": active_id == Some(b.id.as_str()),
                    })
                })
                .collect();
            Ok(json!({ "boards": list }))
        }
        "whiteboard_read" => {
            let explicit_id = args.get("board_id").and_then(Value::as_str);
            let Some(board) =
                resolve_target_whiteboard(engine, reference_session, explicit_id, false)?
            else {
                return Ok(json!({ "board": null, "message": "No whiteboards exist yet." }));
            };
            let group_id = args
                .get("group_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let node_ids: Option<Vec<&str>> = args
                .get("node_ids")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect());
            let explicit_detail = args.get("detail").and_then(Value::as_str);
            let detail = match explicit_detail {
                Some("full") => "full",
                Some("summary") => "summary",
                _ if group_id.is_some() || node_ids.is_some() => "full",
                _ => "summary",
            };
            if parent.is_none()
                && let Some(turn) = active_turn.as_ref()
            {
                engine
                    .with_active_mcp_turn(session_id, caller, turn, || {
                        engine.store.set_member_whiteboard_cursor(
                            session_id,
                            caller,
                            &board.summary.id,
                            board.summary.revision,
                        )?;
                        Ok(())
                    })
                    .await?;
            }
            Ok(format_whiteboard_read_response(
                &board,
                detail,
                group_id,
                node_ids.as_deref(),
            ))
        }
        "whiteboard_mutate" => {
            let turn = active_turn.as_ref().ok_or(SwitchError::Cancelled)?;
            let explicit_id = args.get("board_id").and_then(Value::as_str);
            let expected_revision = args
                .get("expected_revision")
                .and_then(Value::as_i64)
                .ok_or_else(|| {
                    SwitchError::Validation(
                        "missing `expected_revision` (call whiteboard_read first)".into(),
                    )
                })?;
            let raw_ops = args
                .get("ops")
                .ok_or_else(|| SwitchError::Validation("missing `ops`".into()))?;
            let ops: Vec<WhiteboardMutationOp> = serde_json::from_value(raw_ops.clone())
                .map_err(|e| SwitchError::Validation(format!("invalid whiteboard ops: {e}")))?;
            let mut outcome_slot = None;
            engine
                .with_active_mcp_turn(session_id, caller, turn, || {
                    let target = resolve_target_whiteboard(engine, &session, explicit_id, true)?
                        .ok_or_else(|| SwitchError::NotFound("whiteboard".into()))?;
                    let outcome = engine
                        .store
                        .mutate_whiteboard(
                            &target.summary.id,
                            Some(expected_revision),
                            WhiteboardAuthorKind::Agent,
                            caller,
                            ops,
                        )
                        .map_err(map_wb_err)?;
                    let _ = engine.store.set_member_whiteboard_cursor(
                        session_id,
                        caller,
                        &outcome.board.summary.id,
                        outcome.board.summary.revision,
                    );
                    if outcome.revision_entry.id != 0 {
                        let revision = &outcome.revision_entry;
                        let _ = engine.events_tx.send(WsEvent::WhiteboardUpdated {
                            project_id: outcome.board.summary.project_id.clone(),
                            session_id: outcome.board.summary.session_id.clone(),
                            board: outcome.board.clone(),
                            actor_kind: WhiteboardAuthorKind::Agent,
                            actor_id: caller.to_string(),
                            changed_node_ids: revision.changed_node_ids.clone(),
                            summary: revision.summary.clone(),
                        });
                        record_sketchboard_step(
                            engine,
                            session_id,
                            &turn.turn_id,
                            &outcome.board,
                            &revision.summary,
                            &revision.changed_node_ids,
                        )?;
                    }
                    outcome_slot = Some(outcome);
                    Ok(())
                })
                .await?;

            let outcome = outcome_slot.ok_or(SwitchError::Cancelled)?;
            let geometry = outcome.board.document.nodes.iter().filter(|node| {
                outcome.added_node_ids.contains(&node.id) || outcome.updated_node_ids.contains(&node.id)
            }).map(|node| json!({"id":node.id,"x":node.x,"y":node.y,"w":node.w,"h":node.h,"size_locked":node.size_locked})).collect::<Vec<_>>();
            Ok(json!({
                "board_id": outcome.board.summary.id,
                "revision": outcome.board.summary.revision,
                "summary": outcome.revision_entry.summary,
                "added_nodes": outcome.added_node_ids,
                "updated_nodes": outcome.updated_node_ids,
                "deleted_nodes": outcome.deleted_node_ids,
                "added_edges": outcome.added_edge_ids,
                "geometry": geometry,
            }))
        }
        "whiteboard_create_board" => {
            let turn = active_turn.as_ref().ok_or(SwitchError::Cancelled)?;
            let title = args
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| SwitchError::Validation("missing `title`".into()))?
                .to_string();
            let description = args
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let set_active = args
                .get("set_active")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let (owner_proj, owner_sess) = whiteboard_owner(&session);

            let mut created_slot = None;
            engine
                .with_active_mcp_turn(session_id, caller, turn, || {
                    let board = engine
                        .store
                        .create_whiteboard(CreateWhiteboardParams {
                            project_id: owner_proj.map(str::to_string),
                            session_id: owner_sess.map(str::to_string),
                            title: title.clone(),
                            description,
                            is_default: false,
                            actor_kind: WhiteboardAuthorKind::Agent,
                            actor_id: caller.to_string(),
                        })
                        .map_err(map_wb_err)?;
                    let _ = engine.store.set_member_whiteboard_cursor(
                        session_id,
                        caller,
                        &board.summary.id,
                        board.summary.revision,
                    );
                    if set_active {
                        let updated_session = engine.store.patch_session(
                            session_id,
                            PatchSessionParams {
                                active_whiteboard_id: Some(Some(board.summary.id.clone())),
                                ..Default::default()
                            },
                        )?;
                        let _ = engine.events_tx.send(WsEvent::SessionUpdated {
                            session: updated_session,
                        });
                    }
                    let _ = engine.events_tx.send(WsEvent::WhiteboardListChanged {
                        project_id: board.summary.project_id.clone(),
                        session_id: board.summary.session_id.clone(),
                    });
                    record_sketchboard_step(
                        engine,
                        session_id,
                        &turn.turn_id,
                        &board,
                        "Created Sketchboard",
                        &[],
                    )?;
                    created_slot = Some(board);
                    Ok(())
                })
                .await?;

            let board = created_slot.ok_or(SwitchError::Cancelled)?;
            Ok(json!({
                "board_id": board.summary.id,
                "title": board.summary.title,
                "revision": board.summary.revision,
                "active": set_active,
            }))
        }
        other => Err(SwitchError::Validation(format!(
            "unknown switch MCP tool: {other}"
        ))),
    }
}

fn record_sketchboard_step(
    engine: &SwitchEngine,
    session_id: &str,
    turn_id: &str,
    board: &WhiteboardDetail,
    summary: &str,
    node_ids: &[String],
) -> Result<(), SwitchError> {
    let data = json!({
        "toolCallId": format!("mh-sketchboard-{}-{}", board.summary.id, board.summary.revision),
        "title": "Updated Sketchboard",
        "status": "completed",
        "rawOutput": {
            "kind": "sketchboard_update",
            "board_id": board.summary.id,
            "board_title": board.summary.title,
            "summary": summary,
            "changed_node_ids": node_ids
        }
    });
    for event in engine
        .store
        .append_trajectory_events(turn_id, &[(mh_core::TrajectoryEventKind::ToolCall, data)])?
    {
        let _ = engine.events_tx.send(WsEvent::TrajectoryEvent {
            session_id: session_id.into(),
            turn_id: turn_id.into(),
            event,
        });
    }
    Ok(())
}

fn whiteboard_owner(session: &mh_core::Session) -> (Option<&str>, Option<&str>) {
    if let Some(pid) = session.project_id.as_deref() {
        (Some(pid), None)
    } else {
        (None, Some(session.id.as_str()))
    }
}

fn whiteboard_matches_session(board: &WhiteboardDetail, session: &mh_core::Session) -> bool {
    if let Some(pid) = session.project_id.as_deref() {
        board.summary.project_id.as_deref() == Some(pid) && board.summary.session_id.is_none()
    } else {
        board.summary.project_id.is_none()
            && board.summary.session_id.as_deref() == Some(session.id.as_str())
    }
}

fn resolve_target_whiteboard(
    engine: &SwitchEngine,
    session: &mh_core::Session,
    explicit_board_id: Option<&str>,
    create_default_if_missing: bool,
) -> Result<Option<WhiteboardDetail>, SwitchError> {
    if let Some(board_id) = explicit_board_id.map(str::trim).filter(|s| !s.is_empty()) {
        let board = engine.store.get_whiteboard(board_id).map_err(map_wb_err)?;
        if !whiteboard_matches_session(&board, session) {
            return Err(SwitchError::NotFound(format!("whiteboard {board_id}")));
        }
        if board.summary.archived_at.is_some() {
            return Err(SwitchError::Validation(format!(
                "Whiteboard '{}' ({board_id}) is archived.",
                board.summary.title
            )));
        }
        return Ok(Some(board));
    }

    if let Some(active_id) = session.active_whiteboard_id.as_deref()
        && let Ok(board) = engine.store.get_whiteboard(active_id)
        && whiteboard_matches_session(&board, session)
        && board.summary.archived_at.is_none()
    {
        return Ok(Some(board));
    }

    let (owner_proj, owner_sess) = whiteboard_owner(session);
    let boards = engine
        .store
        .list_whiteboards(owner_proj, owner_sess, false)
        .map_err(map_wb_err)?;
    if let Some(first) = boards.first() {
        return Ok(Some(
            engine.store.get_whiteboard(&first.id).map_err(map_wb_err)?,
        ));
    }
    if create_default_if_missing {
        return engine
            .store
            .ensure_default_whiteboard(owner_proj, owner_sess, WhiteboardAuthorKind::User, "user")
            .map_err(map_wb_err);
    }
    Ok(None)
}

fn format_whiteboard_read_response(
    board: &WhiteboardDetail,
    detail: &str,
    group_id: Option<&str>,
    node_ids: Option<&[&str]>,
) -> Value {
    let filtered_nodes: Vec<&WhiteboardNode> = board
        .document
        .nodes
        .iter()
        .filter(|node| {
            let matches_group =
                group_id.is_none_or(|gid| node.id == gid || node.group_id.as_deref() == Some(gid));
            let matches_ids = node_ids.is_none_or(|ids| ids.contains(&node.id.as_str()));
            matches_group && matches_ids
        })
        .collect();
    let included_ids: std::collections::HashSet<&str> =
        filtered_nodes.iter().map(|n| n.id.as_str()).collect();

    const BUDGET_BYTES: usize = 16_384;
    let mut result = json!({
        "board_id": board.summary.id,
        "title": board.summary.title,
        "revision": board.summary.revision,
        "detail": detail,
        "nodes": [],
        "edges": [],
        "truncated": true,
        "total_nodes": filtered_nodes.len(),
        "hint": "Response capped at 16 KiB. Filter by group_id or node_ids. Oversized cards are summarized."
    });
    if !board.summary.description.trim().is_empty() {
        result["description"] = json!(board.summary.description);
    }
    let mut used_bytes = result.to_string().len();
    let initial_bytes = used_bytes;
    let mut nodes_out = Vec::new();
    let mut truncated = false;

    for node in &filtered_nodes {
        let mut encoded = if detail == "full" {
            encode_full_node(node)
        } else {
            encode_summary_node(node)
        };
        let mut bytes = encoded.to_string().len() + 1;
        if detail == "full" && initial_bytes + bytes > BUDGET_BYTES {
            encoded = encode_summary_node(node);
            encoded["detail"] = json!("summary");
            bytes = encoded.to_string().len() + 1;
            truncated = true;
        }
        if used_bytes + bytes > BUDGET_BYTES {
            truncated = true;
            break;
        }
        used_bytes += bytes;
        nodes_out.push(encoded);
    }

    let mut edges_out = Vec::new();
    for edge in &board.document.edges {
        let touches_filtered = group_id.is_none() && node_ids.is_none()
            || included_ids.contains(edge.from_node_id.as_str())
            || included_ids.contains(edge.to_node_id.as_str());
        if !touches_filtered {
            continue;
        }
        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), json!(edge.id));
        obj.insert("from".into(), json!(edge.from_node_id));
        obj.insert("to".into(), json!(edge.to_node_id));
        if !edge.label.trim().is_empty() {
            obj.insert("label".into(), json!(edge.label));
        }
        if edge.direction != WhiteboardEdgeDirection::Directed {
            obj.insert("direction".into(), json!(edge.direction));
        }
        let val = Value::Object(obj);
        let bytes = val.to_string().len() + 1;
        if used_bytes + bytes > BUDGET_BYTES {
            truncated = true;
            break;
        }
        used_bytes += bytes;
        edges_out.push(val);
    }

    result["nodes"] = Value::Array(nodes_out);
    result["edges"] = Value::Array(edges_out);
    if !truncated {
        let fields = result
            .as_object_mut()
            .expect("whiteboard response is an object");
        for key in ["truncated", "total_nodes", "hint"] {
            fields.remove(key);
        }
    }
    result
}

fn encode_summary_node(node: &WhiteboardNode) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), json!(node.id));
    obj.insert("kind".into(), json!(node.kind));
    obj.insert("title".into(), json!(node.title));
    if let Some(status) = node.status {
        obj.insert("status".into(), json!(status));
    }
    if let Some(gid) = &node.group_id {
        obj.insert("group_id".into(), json!(gid));
    }
    if node.locked {
        obj.insert("locked".into(), json!(true));
    }
    obj.insert("author".into(), json!(node.author_id));
    if !node.body.trim().is_empty() {
        obj.insert(
            "body_preview".into(),
            json!(truncate_str(node.body.trim(), 120)),
        );
    }
    if !node.checklist.is_empty() {
        let done = node.checklist.iter().filter(|item| item.done).count();
        obj.insert(
            "checklist".into(),
            json!(format!("{done}/{}", node.checklist.len())),
        );
    }
    if let Some(cref) = &node.code_ref {
        obj.insert("code_ref".into(), json!(cref));
    }
    if !node.annotations.is_empty() {
        obj.insert("annotations".into(), json!(node.annotations.len()));
    }
    Value::Object(obj)
}

fn encode_full_node(node: &WhiteboardNode) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), json!(node.id));
    obj.insert("kind".into(), json!(node.kind));
    obj.insert("title".into(), json!(node.title));
    if !node.body.is_empty() {
        obj.insert("body".into(), json!(node.body));
    }
    if let Some(status) = node.status {
        obj.insert("status".into(), json!(status));
    }
    if let Some(color) = &node.color {
        obj.insert("color".into(), json!(color));
    }
    if let Some(gid) = &node.group_id {
        obj.insert("group_id".into(), json!(gid));
    }
    if !node.checklist.is_empty() {
        obj.insert("checklist".into(), json!(node.checklist));
    }
    if let Some(cref) = &node.code_ref {
        obj.insert("code_ref".into(), json!(cref));
    }
    if !node.annotations.is_empty() {
        obj.insert("annotations".into(), json!(node.annotations));
    }
    obj.insert("author_kind".into(), json!(node.author_kind));
    obj.insert("author_id".into(), json!(node.author_id));
    obj.insert("locked".into(), json!(node.locked));
    Value::Object(obj)
}

fn map_wb_err(error: mh_store::StoreError) -> SwitchError {
    match error {
        mh_store::StoreError::NotFound(msg) => SwitchError::NotFound(msg),
        mh_store::StoreError::Conflict(msg) | mh_store::StoreError::Validation(msg) => {
            SwitchError::Validation(msg)
        }
        other => SwitchError::Store(other),
    }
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
