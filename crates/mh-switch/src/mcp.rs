use std::sync::Arc;

use serde_json::{Value, json};

use mh_core::{
    DispatchTaskSpec, IsolationMode, MessageKind, SenderKind, TrajectoryDetailLevel, WsEvent,
};
use mh_store::{NewMessageParams, RecordEpisodicJobParams};

use crate::orchestrator::truncate_str;
use crate::{SwitchEngine, SwitchError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitchToolScope {
    pub is_orchestrator: bool,
    pub isolation_mode: IsolationMode,
    pub has_project_memory: bool,
}

const NO_PROJECT_MEMORY: &str = "Project memory is available only in project sessions.";

fn no_project_memory() -> SwitchError {
    SwitchError::Validation(NO_PROJECT_MEMORY.into())
}

impl SwitchToolScope {
    fn denial(self, tool: &str) -> Option<&'static str> {
        match tool {
            "orchestrator_dispatch" if !self.is_orchestrator => {
                Some("Only the session orchestrator can dispatch agents.")
            }
            "memory_curate_job" if !self.is_orchestrator => {
                Some("Only the session orchestrator can curate completed jobs.")
            }
            "models_list_catalog" if !self.is_orchestrator => {
                Some("Only the session orchestrator can list the model catalog.")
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
    "chat_send_message",
    "user_ask_question",
    "session_read",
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
];

pub fn is_registered_switch_tool(name: &str) -> bool {
    SWITCH_TOOL_NAMES.contains(&name)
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
    vec![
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
            "description": "Ask the user one task question or confirmation in the current chat and wait for an answer, decline, or cancellation. Use optional text choices when there are clear alternatives. Never request credentials.",
            "inputSchema": {
                "type": "object", "properties": {
                    "question": { "type": "string" },
                    "options": { "type": "array", "items": { "type": "string" }, "maxItems": 8 }
                }, "required": ["question"], "additionalProperties": false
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
            "description": "Save a durable project fact. To correct an outdated agent-authored fact, pass its ID and updated_at from memory_recall so the correction replaces it.",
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
            "description": "Configure executor model/reasoning effort and dispatch one or more tasks into executor worktrees.",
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
    ]
}

pub async fn execute_mcp_tool(
    engine: &Arc<SwitchEngine>,
    session_id: &str,
    caller: &str,
    tool_name: &str,
    args: Value,
) -> Result<Value, SwitchError> {
    let session = engine.store.get_session(session_id)?;
    if let Some(reason) = engine.tool_scope(&session, caller).await.denial(tool_name) {
        return Err(SwitchError::Validation(reason.into()));
    }
    let active_turn = if matches!(
        tool_name,
        "chat_send_message"
            | "peer_consult"
            | "user_ask_question"
            | "memory_record_fact"
            | "orchestrator_dispatch"
            | "memory_curate_job"
    ) {
        Some(
            engine
                .require_active_mcp_turn(session_id, caller, None)
                .await?,
        )
    } else if matches!(tool_name, "trajectory_read" | "skill_list" | "skill_read") {
        engine
            .require_active_mcp_turn(session_id, caller, None)
            .await
            .ok()
    } else {
        None
    };
    let _paused = active_turn
        .as_ref()
        .filter(|_| matches!(tool_name, "peer_consult" | "user_ask_question"))
        .map(|turn| turn.activity.pause());

    match tool_name {
        "chat_list_peers" => {
            let members = engine.store.list_members(session_id)?;
            let available = engine.available_members(&members).await;
            let statuses = engine.get_member_statuses(session_id).await;
            let list: Vec<Value> = members
                .into_iter()
                .filter(|m| available.contains(&m.handle))
                .map(|m| {
                    let (st, turn_id) = statuses
                        .get(&m.handle)
                        .cloned()
                        .unwrap_or((mh_core::MemberStatus::Hibernated, None));
                    json!({
                        "handle": m.handle,
                        "adapter_id": m.adapter_id,
                        "display_name": m.display_name,
                        "role": m.role,
                        "available": true,
                        "status": st,
                        "current_turn_id": turn_id,
                        "active_model": m.active_model,
                        "active_effort": m.active_effort,
                        "worktree_branch": m.worktree_branch,
                    })
                })
                .collect();
            Ok(json!({ "peers": list }))
        }
        "chat_read_messages" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(40) as u32;
            let before_seq = args.get("before_seq").and_then(|v| v.as_i64());
            let msgs = engine.store.list_messages(session_id, before_seq, limit)?;
            Ok(json!({ "messages": msgs }))
        }
        "user_ask_question" => {
            let mut field = json!({"type":"string", "title":"Your answer", "minLength":1});
            if let Some(options) = args.get("options") {
                let options = options
                    .as_array()
                    .filter(|options| options.len() <= 8)
                    .ok_or_else(|| {
                        SwitchError::Validation("Provide up to eight text choices.".into())
                    })?;
                if !options.is_empty() {
                    field["enum"] = json!(options);
                }
            }
            let question = mh_core::Question::from_form(
                args["question"].as_str().unwrap_or_default(),
                &json!({"type":"object", "properties":{"answer":field}, "required":["answer"]}),
            )
            .map_err(SwitchError::Validation)?;
            Ok(json!(engine.ask_user(session_id, caller, question).await?))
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

            let msg = engine
                .send_peer_message(
                    session_id,
                    caller,
                    to,
                    content,
                    active_turn.as_ref().ok_or(SwitchError::Cancelled)?,
                )
                .await?;
            Ok(json!({ "message_id": msg.id, "seq": msg.seq }))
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
            let list = engine.store.list_trajectories(session_id, member, limit)?;
            Ok(json!({ "trajectories": list }))
        }
        "trajectory_read" => {
            let turn_id = args
                .get("turn_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| SwitchError::Validation("missing `turn_id`".into()))?;
            if engine.store.get_trajectory(turn_id)?.session_id != session_id {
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

            // Emit subtle inline activity pill when reading a peer's trajectory
            if res.trajectory.member_handle != caller
                && let Some(turn) = &active_turn
            {
                engine
                    .with_active_mcp_turn(session_id, caller, turn, || {
                        let pill = engine.store.append_message(NewMessageParams {
                            id: None,
                            session_id: session_id.to_string(),
                            chain_id: turn.chain_id.clone(),
                            parent_msg_id: None,
                            sender_kind: SenderKind::System,
                            sender_id: caller.to_string(),
                            recipients: vec![res.trajectory.member_handle.clone()],
                            kind: MessageKind::ActivityPill,
                            content: format!(
                                "@{} read @{}'s trajectory ({})",
                                caller, res.trajectory.member_handle, detail_str
                            ),
                            turn_id: Some(turn_id.to_string()),
                            metadata: json!({
                                "reader": caller,
                                "owner": res.trajectory.member_handle,
                                "detail": detail_str,
                                "page": page,
                            }),
                        })?;
                        let _ = engine.events_tx.send(WsEvent::SwitchActivityPill {
                            session_id: session_id.to_string(),
                            message: pill,
                        });
                        Ok(())
                    })
                    .await?;
            }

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
                engine.store.record_fact(
                    project_id,
                    category.unwrap_or("architecture"),
                    summary,
                    caller,
                )?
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

            let job = engine.store.record_curated_job(RecordEpisodicJobParams {
                project_id: project_id.to_owned(),
                session_id: Some(session_id.to_string()),
                turn_id,
                member_handle: member_handle.clone(),
                adapter_id: member
                    .as_ref()
                    .map(|m| m.adapter_id.clone())
                    .unwrap_or_else(|| member_handle.clone()),
                model: traj
                    .as_ref()
                    .and_then(|t| t.model.clone())
                    .or_else(|| member.as_ref().and_then(|m| m.active_model.clone())),
                effort: traj
                    .as_ref()
                    .and_then(|t| t.effort.clone())
                    .or_else(|| member.as_ref().and_then(|m| m.active_effort.clone())),
                task_brief: truncate_str(&task_brief, 240),
                curated_summary: truncate_str(&curated_summary, 400),
                touched_modules,
                outcome,
                curated_by: caller.to_string(),
                pinned: false,
            })?;

            if let Some(fact_text) = args.get("project_fact").and_then(|v| v.as_str())
                && !fact_text.trim().is_empty()
                && let Ok(fact) =
                    engine
                        .store
                        .record_fact(project_id, "ownership", fact_text, caller)
            {
                let _ = engine.events_tx.send(WsEvent::MemoryFactUpdated { fact });
            }

            let _ = engine
                .events_tx
                .send(WsEvent::MemoryJobCurated { job: job.clone() });
            Ok(json!({ "job": job }))
        }
        other => Err(SwitchError::Validation(format!(
            "unknown switch MCP tool: {other}"
        ))),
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
        assert_eq!(catalog_names.len(), SWITCH_TOOL_NAMES.len());
        for name in &catalog_names {
            assert!(is_registered_switch_tool(name), "missing {name}");
        }
        assert!(!is_registered_switch_tool("not_a_switch_tool"));
    }
}
