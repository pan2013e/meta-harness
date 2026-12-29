use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};

pub(super) fn skill_catalog_fingerprint(skills: &[SkillSummary]) -> u64 {
    let mut hash = DefaultHasher::new();
    let enabled: Vec<_> = skills.iter().filter(|skill| skill.enabled).collect();
    crate::skills::format_available_skills_xml(&enabled).hash(&mut hash);
    hash.finish()
}

pub(super) fn reaches_compaction_threshold(used: u64, window: u64, percent: u8) -> bool {
    if !(1..=100).contains(&percent) {
        return false;
    }
    if window == 0 {
        return used >= 300_000;
    }
    u128::from(used) * 100 >= u128::from(window) * u128::from(percent)
}

#[test]
fn compaction_threshold_uses_the_reported_window_or_the_token_fallback() {
    assert!(!reaches_compaction_threshold(199_999, 400_000, 50));
    assert!(reaches_compaction_threshold(200_000, 400_000, 50));
    assert!(!reaches_compaction_threshold(299_999, 0, 50));
    assert!(reaches_compaction_threshold(300_000, 0, 50));
    assert!(!reaches_compaction_threshold(300_000, 0, 0));
    assert!(reaches_compaction_threshold(500, 2_000, 25));
}

pub(super) fn prompt_cache_ttl(config: &AppConfig, adapter_id: &str) -> u64 {
    let custom = config.adapters.get(adapter_id).and_then(|adapter| {
        adapter
            .profile_dir
            .as_ref()
            .and(adapter.profile_prompt_cache_ttl_secs)
            .or(adapter.prompt_cache_ttl_secs)
    });
    custom.unwrap_or(match adapter_id {
        "claude" => 3_600,
        "codex" | "antigravity" => 1_800,
        _ => 0,
    })
}

/// Output an agent produces after its prompt returns has no turn to attach to.
pub(super) const TURN_COMPLETION: &str = "Finish background commands and subagents before your final reply. Once the turn closes, later output is not recorded and chat tools are unavailable.\n";
pub(super) const INTERACTIVE_QUESTIONS: &str = "<interactive_questions>When you need a task decision from the user, use your interactive question tool or the Meta-Harness user_ask_question tool and wait for their response. For multiple-choice questions, always provide an optional custom text alternative so the user can enter their own answer (enabled by default via allow_other in user_ask_question).</interactive_questions>\n";
const META_HARNESS_INTRODUCTION: &str = " Use the role and caller given with each turn as the current session context. Use chat_send_message to hand off work to a peer.";

pub(super) struct PromptScope<'a> {
    pub(super) audience: &'a mh_store::TurnAudience,
    pub(super) skills: &'a [SkillSummary],
    pub(super) include_skill_catalog: bool,
    pub(super) managed_executor: bool,
    pub(super) time_zone: Option<&'a str>,
    pub(super) first_message: bool,
    pub(super) access: &'a mh_core::EffectiveAccessScope,
}

#[derive(Default)]
pub(super) struct PromptOverhead {
    pub(super) mechanisms: String,
    pub(super) telemetry: String,
}

pub(super) type ComposedPrompt = (
    String,
    Vec<SkillSummary>,
    PromptOverhead,
    Vec<(String, i64)>,
);

fn reporting_instruction(audience: &mh_store::TurnAudience) -> String {
    match audience {
        mh_store::TurnAudience::User => String::new(),
        mh_store::TurnAudience::Plan => {
            "Return a short task result for the Sketchboard plan summary.\n".into()
        }
        mh_store::TurnAudience::Agents(callers) => {
            let names = callers
                .iter()
                .map(|name| format!("@{name}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "Return a short result for {names}. Describe what you did, what changed and what is still open. Do not write a separate summary for the user.\n"
            )
        }
    }
}

fn turn_instructions(
    handle: &str,
    is_orchestrator: bool,
    purpose: &TurnPurpose,
    first_message: bool,
) -> String {
    let role = if is_orchestrator {
        "the session orchestrator"
    } else {
        "a session member (executor)"
    };
    let source = match purpose {
        TurnPurpose::Normal | TurnPurpose::OrchestratorTriage => "the user".to_owned(),
        TurnPurpose::AgentDispatch => "another agent in this session".to_owned(),
        TurnPurpose::ScheduledFollowUp => "a scheduled follow-up in this chat".to_owned(),
        TurnPurpose::SketchboardPlan => "an owner-confirmed Sketchboard plan".to_owned(),
        TurnPurpose::PeerConsult { caller, .. } => format!("another agent (@{caller})"),
        TurnPurpose::ConflictResolution(_)
        | TurnPurpose::ExecutorConflictResolution(_)
        | TurnPurpose::MemoryCuration => "Meta-Harness".to_owned(),
    };
    let introduction = if first_message {
        META_HARNESS_INTRODUCTION
    } else {
        ""
    };
    format!(
        "<meta_harness_context>You are @{handle}, {role} in the Meta-Harness app. This turn was invoked by {source}.{introduction}</meta_harness_context>\n",
    )
}

#[cfg(test)]
#[test]
fn helpers_get_a_brief_for_the_callers_only() {
    use mh_store::TurnAudience;
    let instruction =
        reporting_instruction(&TurnAudience::Agents(vec!["lead".into(), "peer".into()]));
    assert!(instruction.contains("@lead, @peer"));
    assert!(instruction.contains("what changed"));
    assert!(instruction.contains("still open"));
    assert!(instruction.contains("Do not write a separate summary for the user"));
    assert!(reporting_instruction(&TurnAudience::User).is_empty());
    assert!(reporting_instruction(&TurnAudience::Plan).contains("plan"));
}

#[cfg(test)]
#[test]
fn turn_context_introduces_the_app_once_and_tracks_the_current_invocation() {
    let initial = turn_instructions("codex", true, &TurnPurpose::OrchestratorTriage, true);
    assert!(initial.contains("@codex, the session orchestrator"));
    assert!(initial.contains("invoked by the user"));
    assert!(initial.contains(META_HARNESS_INTRODUCTION));

    let later = turn_instructions("codex", false, &TurnPurpose::AgentDispatch, false);
    assert!(later.contains("@codex, a session member (executor)"));
    assert!(later.contains("invoked by another agent"));
    assert!(!later.contains(META_HARNESS_INTRODUCTION));
}

impl SwitchEngine {
    pub(super) async fn compose_prompt(
        &self,
        session: &Session,
        member: &SessionMember,
        unseen: &[ChatMessage],
        task_brief: &str,
        purpose: &TurnPurpose,
        scope: PromptScope<'_>,
    ) -> Result<ComposedPrompt, mh_store::StoreError> {
        let mut buf = turn_instructions(
            &member.handle,
            purpose.is_orchestrator_turn(),
            purpose,
            scope.first_message,
        );
        buf.push_str(&scope.access.prompt_instructions());
        buf.push_str(&reporting_instruction(scope.audience));
        if scope.managed_executor {
            buf.push_str("Stay on the current checkout branch. To publish work for a PR without switching branches, push the intended commit with git push origin <commit>:refs/heads/<name>. Meta-Harness integrates managed work when the turn finishes.\n");
        }
        if matches!(purpose, TurnPurpose::SketchboardPlan) {
            buf.push_str(&member.persona_prompt);
            buf.push('\n');
            buf.push_str(task_brief);
            return Ok((
                buf,
                Vec::new(),
                PromptOverhead {
                    mechanisms: String::new(),
                    telemetry: String::new(),
                },
                Vec::new(),
            ));
        }
        if matches!(purpose, TurnPurpose::PeerConsult { .. })
            || (session.side_chat_parent_id.is_some() && session.side_chat_anchor_seq.is_some())
        {
            buf.push_str("Use workspace_read_text for a relative text file in this checkout. Continue with next_line if present. Do not request a sandbox exception.\n");
        }
        if session.side_chat_parent_id.is_some() && session.side_chat_anchor_seq.is_none() {
            buf.push_str("This read-only side chat summarizes the supplied excerpts. Use only the evidence in the request. Do not inspect files, run commands or ask other agents.\n");
        } else if let Some(parent) = &session.side_chat_parent_id {
            buf.push_str("This is a read-only side chat. Inspect the parent integration workspace and answer in this side chat. Do not modify files, start services, dispatch other agents, or change the parent chat. Use chat_read_messages, trajectory_list, and trajectory_read to inspect the latest parent activity.\n");
            buf.push_str(&mh_acp::read_only_command_hint());
            buf.push('\n');
            if scope.first_message
                && let Some(anchor) = session.side_chat_anchor_seq
                && let Ok(messages) =
                    self.store
                        .list_messages(parent, Some(anchor.saturating_add(1)), 18)
            {
                let (history, _) = format_group_chat_updates(
                    "Parent chat at side-chat creation",
                    &member.handle,
                    &messages,
                );
                buf.push_str(&history);
            }
        } else if !matches!(
            purpose,
            TurnPurpose::MemoryCuration | TurnPurpose::PeerConsult { .. }
        ) {
            buf.push_str("Proactively use the shared Sketchboard for diagrams, checklists, and decisions that would help collaborators. Read existing cards before editing. Keep simple replies in chat.\n");
        }
        if session.side_chat_parent_id.is_none()
            && session.project_id.as_ref().is_some_and(|id| {
                self.store
                    .get_project(id)
                    .is_ok_and(|project| project.kind == mh_core::ProjectKind::Ssh)
            })
        {
            buf.push_str("This is an SSH project. Read and edit the local mounted files. Use the ACP terminal for Git, build, and test commands on the SSH host. Meta-Harness syncs the workspace edits before running an ACP terminal command.\n");
        }
        if member.adapter_id == "antigravity"
            && session.side_chat_parent_id.is_none()
            && !matches!(purpose, TurnPurpose::MemoryCuration)
        {
            buf.push_str("Use chat_send_message to wake a peer for a handoff, or peer_consult when you need a synchronous answer; @handles in final replies are displayed only. Use call_mcp_tool with ServerName meta-harness-switch and ToolName chat_send_message if needed. Recheck after a prior tool error and report a failed delivery explicitly.\n");
        }
        if member.adapter_id == "antigravity" && matches!(purpose, TurnPurpose::MemoryCuration) {
            buf.push_str("<meta_harness_context>For memory tools use call_mcp_tool with ServerName meta-harness-switch and ToolName memory_curate_job to save the supplied source turn. Pass the exact turn_id and member_handle from the request in Arguments. Verify the tool result before reporting success. If there is no durable information, reply only SKIP.</meta_harness_context>\n");
        }
        let mut activated_summaries = Vec::new();

        if let Some(time_zone) = scope.time_zone {
            buf.push_str(&format!(
                "<client_time_zone>{time_zone}</client_time_zone>\n"
            ));
        }

        if !matches!(
            purpose,
            TurnPurpose::MemoryCuration | TurnPurpose::PeerConsult { .. }
        ) {
            buf.push_str(INTERACTIVE_QUESTIONS);
            buf.push_str(TURN_COMPLETION);
            if session.side_chat_parent_id.is_none() && session.project_id.is_some() {
                buf.push_str("Use job_create for delayed follow-ups in a Git project. Harness timers, background sleeps, and harness cron tasks can stop when an idle ACP process hibernates. A one-off job with target kind 'self' and a schedule such as 'in 20 minutes' wakes you in this chat.\n");
            }
        }
        let mut accounting = PromptOverhead {
            mechanisms: buf.clone(),
            ..Default::default()
        };

        if !member.persona_prompt.trim().is_empty() {
            buf.push_str(&format!(
                "<persona_instructions handle=\"@{}\">{}</persona_instructions>\n",
                member.handle, member.persona_prompt
            ));
        }

        if !session.working_summary.trim().is_empty() {
            buf.push_str(&format!(
                "<session_compacted_summary>\n{}\n</session_compacted_summary>\n",
                session.working_summary.trim()
            ));
        }

        if !matches!(purpose, TurnPurpose::MemoryCuration) {
            let enabled_skills: Vec<&SkillSummary> =
                scope.skills.iter().filter(|s| s.enabled).collect();
            let available_xml = crate::skills::format_available_skills_xml(&enabled_skills);
            if scope.include_skill_catalog {
                let catalog = if available_xml.is_empty() && !scope.first_message {
                    "<available_skills>No skills are currently enabled.</available_skills>\n"
                } else {
                    &available_xml
                };
                accounting.mechanisms.push_str(catalog);
                buf.push_str(catalog);
            }

            let slash_tokens = parse_slash_tokens(task_brief);
            let mut preloaded = Vec::new();
            for token in &slash_tokens {
                if let Some(skill) = enabled_skills.iter().copied().find(|s| s.id == *token)
                    && let Ok(detail) = crate::skills::read_skill_file_from_summary(skill, None)
                {
                    activated_summaries.push(skill.clone());
                    preloaded.push((detail.skill, detail.content));
                }
            }
            let activated_xml = crate::skills::format_activated_skills_xml(&preloaded);
            if !activated_xml.is_empty() {
                accounting.mechanisms.push_str(&activated_xml);
                buf.push_str(&activated_xml);
            }
        }

        let (updates, update_overhead) =
            format_group_chat_updates(&session.title, &member.handle, unseen);
        buf.push_str(&updates);
        accounting.mechanisms.push_str(&update_overhead);

        let whiteboard_cursors = if !matches!(purpose, TurnPurpose::MemoryCuration) {
            let (wb_block, cursors) = build_whiteboard_context_block(
                &self.store,
                session,
                &member.handle,
                scope.first_message,
            );
            if !wb_block.is_empty() {
                accounting.mechanisms.push_str(&wb_block);
                buf.push_str(&wb_block);
            }
            cursors
        } else {
            Vec::new()
        };

        match purpose {
            TurnPurpose::OrchestratorTriage => {
                let cfg = self.config.read().await.clone();
                let mut members = self.store.list_members(&session.id)?;
                let available = self.available_members(&members).await;
                members.retain(|member| available.contains(&member.handle));
                let mut opts = Vec::new();
                for m in &members {
                    let discovered = self
                        .supervisor
                        .get_discovered_options(&session.id, &m.handle)
                        .await;
                    opts.push((m.adapter_id.clone(), discovered));
                }
                let telemetry = build_orchestrator_telemetry_block(
                    &self.store,
                    &cfg,
                    &self.quota,
                    session.project_id.as_deref(),
                    &members,
                    &opts,
                    task_brief,
                )
                .await?;
                buf.push_str(&telemetry);
                accounting.telemetry = telemetry;
                buf.push_str(task_brief);
            }
            TurnPurpose::ConflictResolution(conflict) => {
                buf.push_str(&conflict.prompt());
            }
            TurnPurpose::ExecutorConflictResolution(conflict) => {
                buf.push_str(&crate::orchestrator::build_executor_conflict_prompt(
                    session
                        .integration_branch
                        .as_deref()
                        .unwrap_or("the integration branch"),
                    &conflict.conflicting_files,
                ));
            }
            _ => {
                buf.push_str(task_brief);
            }
        }

        Ok((buf, activated_summaries, accounting, whiteboard_cursors))
    }
}
