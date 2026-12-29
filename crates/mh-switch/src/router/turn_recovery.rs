use mh_core::{AccessScopeSpec, EffectiveAccessScope, QuotaSnapshot, QuotaSource, TrajectoryEvent};
use serde::{Deserialize, Serialize};

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RecoveryState {
    Paused,
    Waiting,
    Confirm,
    Expired,
    HandingOff,
    HandedOff,
    Resumed,
    Stopped,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Pause {
    state: RecoveryState,
    adapter: String,
    sign_in: bool,
    reset_at: Option<i64>,
    expires_at: Option<i64>,
    remaining_steps: Vec<String>,
    evidence: Vec<String>,
    read_only: bool,
    revision: Option<String>,
    permission_stamp: String,
    boot: String,
    created_at: i64,
    hops_used: u32,
    auto_handoff: bool,
    #[serde(default)]
    automatic_transfer: bool,
    already_handed_off: bool,
    recipient: Option<String>,
    outcome: Option<String>,
}

pub(super) struct PauseInput<'a> {
    pub session: &'a Session,
    pub member: &'a SessionMember,
    pub runtime: &'a SessionRuntime,
    pub turn: &'a ActiveMemberTurn,
    pub workspace: &'a Path,
    pub before: Option<&'a str>,
    pub verified: bool,
    pub read_only: bool,
    pub handoff: bool,
    pub snapshot: Option<&'a QuotaSnapshot>,
    pub is_rate: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RecoveryAction {
    Wait {
        resume_when_available: bool,
        hours: Option<u32>,
    },
    Resume,
    HandOff {
        target: String,
        preview: String,
    },
    Stop,
}

pub(super) struct RestartGuard {
    revision: String,
    permission_stamp: String,
    source_seq: i64,
}

struct Candidate {
    member: SessionMember,
    guard: RestartGuard,
    preview: String,
    quota: f32,
    access: AccessScopeSpec,
    inherited: Vec<AccessScopeSpec>,
    read_only: bool,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn invalid(message: impl Into<String>) -> SwitchError {
    SwitchError::Validation(message.into())
}

fn read_pause(message: &ChatMessage) -> Result<Pause, SwitchError> {
    serde_json::from_value(message.metadata["turn_recovery"].clone())
        .map_err(|_| invalid("This message has no paused task."))
}

fn decode_scope<T: serde::de::DeserializeOwned + Default>(
    source: &ChatMessage,
    name: &str,
) -> Result<T, SwitchError> {
    source.metadata.get(name).map_or(Ok(T::default()), |value| {
        serde_json::from_value(value.clone())
            .map_err(|_| invalid("The original task scope could not be verified."))
    })
}

fn digest(data: &Value) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, data.to_string().as_bytes()).as_ref())
}

pub(super) fn quota_headroom(quota: &QuotaSnapshot) -> Option<f32> {
    if matches!(
        quota.source,
        QuotaSource::Cooldown429 | QuotaSource::Unavailable
    ) || quota.rate_limited_until.is_some_and(|until| until > now())
    {
        return None;
    }
    quota
        .windows
        .iter()
        .map(|window| window.remaining_pct)
        .chain(quota.window_5h_remaining_pct)
        .chain(quota.weekly_remaining_pct)
        .reduce(f32::min)
        .filter(|percent| percent.is_finite() && *percent > 0.0)
}

fn evidence(events: &[TrajectoryEvent]) -> (Vec<String>, Vec<String>) {
    let mut reasons = Vec::new();
    // Thinking is inert. Read and search calls still need a terminal status.
    let mut safe_calls = HashMap::<&str, Option<bool>>::new();
    let mut steps = Vec::new();
    for event in events {
        let payload = &event.payload;
        let reason = match event.event_kind {
            TrajectoryEventKind::Terminal => {
                Some("A terminal command ran or its execution could not be verified.")
            }
            TrajectoryEventKind::Diff => Some("The agent edited files."),
            TrajectoryEventKind::ToolCall => {
                let Some(id) = payload["toolCallId"].as_str() else {
                    if !reasons.contains(&"An unclassified tool ran.".into()) {
                        reasons.push("An unclassified tool ran.".into());
                    }
                    continue;
                };
                let kind = payload["kind"].as_str();
                let safe = match kind {
                    Some("read" | "search") => {
                        safe_calls.entry(id).or_default().get_or_insert(false);
                        true
                    }
                    Some("think") => {
                        safe_calls.entry(id).or_insert(None);
                        true
                    }
                    None => safe_calls.contains_key(id),
                    _ => false,
                };
                if !safe {
                    Some("A tool could have changed files or external state.")
                } else {
                    if matches!(payload["status"].as_str(), Some("completed" | "failed"))
                        && let Some(Some(completed)) = safe_calls.get_mut(id)
                    {
                        *completed = true;
                    }
                    None
                }
            }
            TrajectoryEventKind::Plan => {
                if let Some(entries) = payload["entries"].as_array() {
                    steps = entries
                        .iter()
                        .filter(|entry| entry["status"] != "completed")
                        .filter_map(|entry| entry["content"].as_str())
                        .take(12)
                        .map(|step| step.chars().take(240).collect())
                        .collect();
                }
                None
            }
            _ => None,
        };
        if let Some(reason) = reason
            && !reasons.iter().any(|current| current == reason)
        {
            reasons.push(reason.to_owned());
        }
    }
    if safe_calls
        .values()
        .any(|completed| *completed == Some(false))
    {
        reasons.push("A read tool did not report a final result.".into());
    }
    (reasons, steps)
}

impl SwitchEngine {
    pub async fn recovery_profile_changed(&self, adapter: &str) {
        *self
            .recovery_profile_generations
            .lock()
            .await
            .entry(adapter.to_owned())
            .or_default() += 1;
    }

    async fn recovery_stamp(
        &self,
        session: &Session,
        member: &SessionMember,
    ) -> Result<String, SwitchError> {
        let profiles = self.recovery_profile_generations.lock().await;
        let generation = profiles
            .get(&member.adapter_id)
            .copied()
            .unwrap_or_default();
        drop(profiles);
        let config = self.config.read().await;
        let adapter = config.adapters.get(&member.adapter_id);
        let permissions = self.store.list_permission_rules(&session.id)?;
        Ok(digest(&json!({
            "session_policy": session.permission_policy,
            "permission_rules": permissions,
            "member_access": member.access,
            "member_persona": member.persona_prompt,
            "member_role": member.role,
            "selected_orchestrator": session.orchestrator_member,
            "profile_generation": generation,
            "adapter": adapter,
        })))
    }

    pub(super) async fn quota_after_rate_limit(
        &self,
        config: &AppConfig,
        adapter: &str,
    ) -> Option<QuotaSnapshot> {
        let snapshots = self.quota.cached_snapshots(config).await;
        let quota = snapshots
            .into_iter()
            .find(|quota| quota.adapter_id == adapter);
        self.quota.mark_rate_limited(adapter, 300).await;
        self.quota.invalidate(adapter).await;
        if let Some(adapter_config) = config.adapters.get(adapter) {
            let snapshot = self
                .quota
                .snapshot(adapter, &adapter_config.quota_provider)
                .await;
            let _ = self.events_tx.send(WsEvent::QuotaUpdated { snapshot });
        }
        quota
    }

    pub(super) async fn unverified_turn_recovery(
        &self,
        session: &Session,
        member: &SessionMember,
        chat: &NewMessageParams,
        error: &AcpError,
    ) -> Pause {
        Pause {
            state: RecoveryState::Paused,
            adapter: member.adapter_id.clone(),
            sign_in: matches!(error, AcpError::AuthenticationRequired),
            reset_at: None,
            expires_at: None,
            remaining_steps: Vec::new(),
            evidence: vec!["The turn stopped before its execution state could be verified.".into()],
            read_only: member.access.read_only
                || chat.metadata["resume_access"]["read_only"] == true,
            revision: None,
            permission_stamp: self
                .recovery_stamp(session, member)
                .await
                .unwrap_or_default(),
            boot: self.recovery_boot.clone(),
            created_at: now(),
            hops_used: 0,
            auto_handoff: false,
            automatic_transfer: false,
            already_handed_off: chat.metadata["recovery_handoff"].is_string(),
            recipient: None,
            outcome: None,
        }
    }

    pub(super) async fn capture_turn_recovery(&self, input: PauseInput<'_>) -> Pause {
        let PauseInput {
            session,
            member,
            runtime,
            turn,
            workspace,
            before,
            verified,
            read_only,
            handoff,
            snapshot,
            is_rate,
        } = input;
        let (store, turn_id) = (self.store.clone(), turn.turn_id.clone());
        let (mut reasons, remaining_steps) = match tokio::task::spawn_blocking(move || {
            store.list_trajectory_events_bounded(&turn_id, Some(501))
        })
        .await
        {
            Ok(Ok(events)) if events.len() <= 500 => evidence(&events),
            _ => (
                vec!["The complete record of tool execution could not be verified.".into()],
                Vec::new(),
            ),
        };
        if turn.activity.uncertain_effects() {
            reasons.push(
                "A tool may have changed external state or its activity could not be recorded."
                    .into(),
            );
        }
        let revision = if verified {
            mh_acp::worktree::clean_worktree_head(workspace).await.ok()
        } else {
            None
        };
        if revision.is_none() || revision.as_deref() != before {
            reasons.push("The original clean checkout could not be verified. Inspect the saved Git work before continuing.".into());
        }
        let permission_stamp = self
            .recovery_stamp(session, member)
            .await
            .unwrap_or_default();
        let reset_at = snapshot
            .filter(|quota| matches!(quota.source, QuotaSource::LiveProbe))
            .and_then(|quota| {
                quota
                    .windows
                    .iter()
                    .filter(|window| window.remaining_pct <= 0.0)
                    .filter_map(|window| window.resets_at)
                    .filter(|reset| *reset > now())
                    .max()
            });
        let (hops_used, chain_handed_off) =
            runtime
                .chains
                .lock()
                .await
                .get(&turn.chain_id)
                .map_or((0, false), |chain| {
                    (
                        chain.request.budget.hops_used,
                        chain.request.budget.recovery_handoff_used,
                    )
                });
        let already_handed_off = handoff || chain_handed_off;
        let auto_handoff = session.auto_handoff_on_rate_limit
            && !already_handed_off
            && is_rate
            && reasons.is_empty();
        Pause {
            state: RecoveryState::Paused,
            adapter: member.adapter_id.clone(),
            sign_in: !is_rate,
            reset_at,
            expires_at: None,
            remaining_steps,
            evidence: reasons,
            read_only,
            revision,
            permission_stamp,
            boot: self.recovery_boot.clone(),
            created_at: now(),
            hops_used,
            auto_handoff,
            automatic_transfer: false,
            already_handed_off,
            recipient: None,
            outcome: None,
        }
    }

    fn recovery_source(
        &self,
        session: &str,
        id: &str,
    ) -> Result<(ChatMessage, Pause), SwitchError> {
        let message = self.store.get_message(id)?;
        if message.session_id != session || message.metadata["forked_history"] == true {
            return Err(invalid(
                "This recovery is available only in its original chat.",
            ));
        }
        let pause = read_pause(&message)?;
        Ok((message, pause))
    }

    fn save_recovery(
        &self,
        mut source: ChatMessage,
        pause: &Pause,
    ) -> Result<ChatMessage, SwitchError> {
        source.metadata["turn_recovery"] = json!(pause);
        let message =
            self.store
                .update_message(&source.id, &source.content, Some(source.metadata))?;
        let _ = self.events_tx.send(WsEvent::ChatMessageCompleted {
            message: message.clone(),
        });
        Ok(message)
    }

    async fn recovery_revision(&self, session: &Session) -> Option<String> {
        let path = Path::new(session.integration_wt_path.as_deref()?);
        let repo = self.resolve_session_repo_root(session).ok()?;
        verify_turn_checkout(&repo, path).await.ok()?;
        mh_acp::worktree::clean_worktree_head(path).await.ok()
    }

    async fn candidates(
        &self,
        session: &Session,
        source: &ChatMessage,
        pause: &Pause,
    ) -> Result<Vec<Candidate>, SwitchError> {
        if pause.already_handed_off || pause.hops_used >= session.max_hops {
            return Ok(Vec::new());
        }
        let Some(revision) = self.recovery_revision(session).await else {
            return Ok(Vec::new());
        };
        if Some(&revision) != pause.revision.as_ref() {
            return Ok(Vec::new());
        }
        let access: AccessScopeSpec = decode_scope(source, "resume_access")?;
        let inherited: Vec<AccessScopeSpec> = decode_scope(source, "resume_inherited_access")?;
        let config = self.config.read().await.clone();
        let quotas = self.quota.cached_snapshots(&config).await;
        let ready = self.chat_adapter_ids(&config).await;
        let source_adapter = config.adapters.get(&pause.adapter);
        let members = self.store.list_members(&session.id)?;
        let statuses = self.get_member_statuses(&session.id).await;
        let mut candidates = Vec::new();
        for member in members {
            let shared_quota = source_adapter
                .zip(config.adapters.get(&member.adapter_id))
                .is_some_and(|(source, candidate)| {
                    source.quota_provider != "manual"
                        && source.quota_provider == candidate.quota_provider
                        && source.profile_dir == candidate.profile_dir
                });
            if member.handle == source.sender_id
                || member.adapter_id == pause.adapter
                || shared_quota
                || !ready.contains(&member.adapter_id)
                || statuses.get(&member.handle).is_some_and(|(status, _)| {
                    !matches!(
                        status,
                        MemberStatus::Idle | MemberStatus::Hibernated | MemberStatus::Error
                    )
                })
            {
                continue;
            }
            let Some(quota) = quotas
                .iter()
                .find(|quota| quota.adapter_id == member.adapter_id)
                .and_then(quota_headroom)
            else {
                continue;
            };
            let effective =
                EffectiveAccessScope::resolve_with_inherited(&member.access, &access, &inherited)
                    .map_err(|error| invalid(error.to_string()))?;
            if effective.read_only != pause.read_only {
                continue;
            }
            if !effective.read_only
                && let Some(path) = &member.worktree_path
                && mh_acp::worktree::clean_worktree_head(Path::new(path))
                    .await
                    .ok()
                    .as_ref()
                    != Some(&revision)
            {
                continue;
            }
            let stamp = self.recovery_stamp(session, &member).await?;
            let preview = digest(&json!([
                source.id,
                member.handle,
                revision,
                stamp,
                access,
                inherited,
                pause.evidence
            ]));
            candidates.push(Candidate {
                guard: RestartGuard {
                    revision: revision.clone(),
                    permission_stamp: stamp,
                    source_seq: source.metadata["resume_anchor_seq"]
                        .as_i64()
                        .unwrap_or(source.seq),
                },
                member,
                preview,
                quota,
                access: access.clone(),
                inherited: inherited.clone(),
                read_only: effective.read_only,
            });
        }
        candidates.sort_by(|left, right| {
            right
                .quota
                .total_cmp(&left.quota)
                .then(left.member.handle.cmp(&right.member.handle))
        });
        Ok(candidates)
    }

    pub(super) async fn verify_recovery_restart(
        &self,
        guard: &RestartGuard,
        session: &Session,
        member: &SessionMember,
        workspace: &Path,
    ) -> Result<(), SwitchError> {
        if self
            .store
            .has_newer_user_message(&session.id, guard.source_seq)?
            || self.recovery_stamp(session, member).await? != guard.permission_stamp
            || mh_acp::worktree::clean_worktree_head(workspace)
                .await
                .ok()
                .as_deref()
                != Some(&guard.revision)
            || self.recovery_revision(session).await.as_ref() != Some(&guard.revision)
        {
            return Err(invalid(
                "The instructions, permissions, sign-in, or checkout changed. Review the task before continuing.",
            ));
        }
        Ok(())
    }

    pub async fn recovery_preview(
        &self,
        session: &Session,
        message_id: &str,
    ) -> Result<Value, SwitchError> {
        let (source, pause) = self.recovery_source(&session.id, message_id)?;
        let candidates = self.candidates(session, &source, &pause).await?;
        Ok(
            json!({"candidates": candidates.into_iter().map(|candidate| json!({
            "target": candidate.member.handle, "adapter": candidate.member.adapter_id,
            "quota": candidate.quota, "preview": candidate.preview, "revision": candidate.guard.revision,
            "read_only": candidate.read_only, "task_scope": candidate.access, "inherited_scope": candidate.inherited,
            "member_scope": candidate.member.access, "remaining_steps": pause.remaining_steps,
            "evidence": pause.evidence, "context": "Original instructions and visible progress from this chat",
        })).collect::<Vec<_>>() }),
        )
    }

    fn check_source_current(&self, source: &ChatMessage) -> Result<(), SwitchError> {
        let seq = source.metadata["resume_anchor_seq"]
            .as_i64()
            .unwrap_or(source.seq);
        if self.store.has_newer_user_message(&source.session_id, seq)? {
            return Err(invalid(
                "Newer instructions superseded this task. Continue from the latest message.",
            ));
        }
        Ok(())
    }

    pub async fn decide_recovery(
        self: &Arc<Self>,
        session: &Session,
        id: &str,
        action: RecoveryAction,
    ) -> Result<ChatMessage, SwitchError> {
        let runtime = self.runtime(&session.id).await?;
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        let session = self.store.get_session(&session.id)?;
        if session.archived_at.is_some() {
            return Err(invalid("Restore this chat before continuing."));
        }
        let (source, mut pause) = self.recovery_source(&session.id, id)?;
        if matches!(
            pause.state,
            RecoveryState::Stopped | RecoveryState::Resumed | RecoveryState::HandedOff
        ) || (pause.state == RecoveryState::HandingOff
            && !matches!(action, RecoveryAction::Stop))
        {
            return Err(invalid("This recovery has already been decided."));
        }
        if !matches!(action, RecoveryAction::Stop) {
            self.check_source_current(&source)?;
        }
        pause.auto_handoff = false;
        match action {
            RecoveryAction::Stop => {
                if let Some(signal) = self.recovery_handoffs.lock().await.remove(id) {
                    signal.send_modify(|epoch| *epoch = epoch.wrapping_add(1));
                }
                pause.state = RecoveryState::Stopped;
            }
            RecoveryAction::Wait {
                resume_when_available,
                hours,
            } => {
                let hours = hours.unwrap_or(24);
                if !(1..=168).contains(&hours) {
                    return Err(invalid("Choose a wait of 1 to 168 hours."));
                }
                pause.expires_at =
                    resume_when_available.then(|| now() + i64::from(hours) * 3_600_000);
                pause.state = if resume_when_available {
                    RecoveryState::Waiting
                } else {
                    RecoveryState::Paused
                };
                pause.outcome = None;
            }
            RecoveryAction::Resume => {
                if let Some(turn_id) = &source.turn_id
                    && self.store.resume_notice(&session.id, turn_id)?.is_some()
                {
                    return Err(invalid(
                        "This attempt already resumed. Open its latest turn to continue.",
                    ));
                }
                let config = self.config.read().await.clone();
                let cooldown =
                    self.quota
                        .cached_snapshots(&config)
                        .await
                        .into_iter()
                        .any(|quota| {
                            quota.adapter_id == pause.adapter
                                && quota.rate_limited_until.is_some_and(|until| until > now())
                        });
                if cooldown {
                    return Err(invalid(
                        "This quota pool is still cooling down. Wait or choose another agent.",
                    ));
                }
                self.resume_turn_locked(&runtime, &session.id, id, true, None)
                    .await?;
                pause.state = RecoveryState::Resumed;
            }
            RecoveryAction::HandOff { target, preview } => {
                let candidate = self
                    .candidates(&session, &source, &pause)
                    .await?
                    .into_iter()
                    .find(|candidate| {
                        candidate.member.handle == target && candidate.preview == preview
                    })
                    .ok_or_else(|| {
                        invalid("The handoff changed. Open a fresh preview before confirming.")
                    })?;
                return self
                    .launch_recovery_handoff(&session, &runtime, source, pause, candidate)
                    .await;
            }
        }
        self.save_recovery(source, &pause)
    }

    async fn launch_recovery_handoff(
        self: &Arc<Self>,
        session: &Session,
        runtime: &SessionRuntime,
        source: ChatMessage,
        mut pause: Pause,
        candidate: Candidate,
    ) -> Result<ChatMessage, SwitchError> {
        self.check_source_current(&source)?;
        if self.chain_settled(&session.id, &source.chain_id).await != Some(true) {
            return Err(invalid(
                "Wait for the current request and its pending decisions before handing it off.",
            ));
        }
        let brief = source.metadata["resume_brief"]
            .as_str()
            .filter(|brief| !brief.trim().is_empty())
            .ok_or_else(|| invalid("The original task instructions are unavailable."))?;
        let task = DispatchTaskSpec {
            access: candidate.access,
            target: candidate.member.handle.clone(),
            model: None,
            effort: None,
            task_brief: format!(
                "Continue the interrupted request from its current state. Inspect the visible progress first and complete only the remaining steps.\n\n{brief}"
            ),
            mode: "parallel".into(),
        };
        let queued = {
            let mut chains = runtime.chains.lock().await;
            let chain = self.request_queue(
                &mut chains,
                &session.id,
                &source.chain_id,
                RequestBudget::new(session.max_hops),
            )?;
            let budget = chain.request.budget;
            if chain.has_pending_turns()
                || chain.paused()
                || budget.recovery_handoff_used
                || budget.hops_used.max(pause.hops_used) >= budget.max_hops.min(session.max_hops)
            {
                return Err(invalid(
                    "This chain is busy or has reached its handoff limit.",
                ));
            }
            chain.request =
                self.store
                    .spend_recovery_hop(&chain.request, pause.hops_used, session.max_hops)?;
            chain.reserve()
        };
        let epoch = *runtime.cancel_signal.borrow();
        let (cancellation, _) = watch::channel(epoch);
        pause.state = RecoveryState::HandingOff;
        pause.automatic_transfer = pause.auto_handoff;
        pause.auto_handoff = false;
        pause.already_handed_off = true;
        pause.recipient = Some(task.target.clone());
        let updated = self.save_recovery(source, &pause)?;
        self.recovery_handoffs
            .lock()
            .await
            .insert(updated.id.clone(), cancellation.clone());
        let engine = Arc::clone(self);
        let session = session.id.clone();
        let chain = updated.chain_id.clone();
        let id = updated.id.clone();
        tokio::spawn(async move {
            let _queued = queued;
            let result = engine
                .execute_member_turn_with_context(
                    &session,
                    &chain,
                    task,
                    TurnPurpose::Normal,
                    TurnContext::Handoff {
                        inherited_access: candidate.inherited,
                        guard: candidate.guard,
                        cancellation,
                        source: id.clone(),
                    },
                )
                .await;
            let Ok(runtime) = engine.runtime(&session).await else {
                return;
            };
            let _lifecycle = runtime.lifecycle_lock.lock().await;
            engine.recovery_handoffs.lock().await.remove(&id);
            if let Ok((source, mut pause)) = engine.recovery_source(&session, &id)
                && pause.state == RecoveryState::HandingOff
            {
                pause.state = match result {
                    Ok(_) => RecoveryState::HandedOff,
                    Err(SwitchError::Cancelled) => RecoveryState::Stopped,
                    Err(SwitchError::Acp(
                        AcpError::RateLimited(_) | AcpError::AuthenticationRequired,
                    )) => RecoveryState::HandedOff,
                    Err(_) => {
                        pause.outcome = Some(
                            "The handoff did not finish. Review the latest turn before continuing."
                                .into(),
                        );
                        pause
                            .evidence
                            .push("The recipient may have changed files or external state.".into());
                        RecoveryState::Confirm
                    }
                };
                let _ = engine.save_recovery(source, &pause);
            }
        });
        Ok(updated)
    }

    pub(super) async fn note_recovery_resume_failure(
        &self,
        session: &str,
        id: &str,
        error: &SwitchError,
    ) {
        let Ok(runtime) = self.runtime(session).await else {
            return;
        };
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        if let Ok((source, mut pause)) = self.recovery_source(session, id)
            && pause.state == RecoveryState::Resumed
        {
            pause.state = if matches!(error, SwitchError::Cancelled) {
                RecoveryState::Stopped
            } else {
                RecoveryState::Confirm
            };
            pause.evidence.push(
                "The resume attempt did not finish. Review the latest turn and saved progress."
                    .into(),
            );
            let _ = self.save_recovery(source, &pause);
        }
    }

    pub async fn tick_turn_recovery(self: &Arc<Self>) -> Result<(), SwitchError> {
        let store = self.store.clone();
        let due = tokio::task::spawn_blocking(move || store.due_turn_recovery())
            .await
            .map_err(std::io::Error::other)??;
        for (session, id) in due {
            if let Err(error) = self.poll_recovery(&session, &id).await {
                warn!(%error, %session, "Could not check turn recovery");
            }
        }
        Ok(())
    }

    async fn poll_recovery(
        self: &Arc<Self>,
        session_id: &str,
        id: &str,
    ) -> Result<(), SwitchError> {
        let runtime = self.runtime(session_id).await?;
        let Ok(_lifecycle) = runtime.lifecycle_lock.try_lock() else {
            return Ok(());
        };
        let session = self.store.get_session(session_id)?;
        if session.archived_at.is_some() {
            return Ok(());
        }
        let (source, mut pause) = self.recovery_source(session_id, id)?;
        if pause.state == RecoveryState::HandingOff {
            if !self.recovery_handoffs.lock().await.contains_key(id) {
                pause.state = RecoveryState::Confirm;
                pause.outcome = Some("The server restarted during the handoff. Check the saved progress before continuing.".into());
                self.save_recovery(source, &pause)?;
            }
            return Ok(());
        }
        if pause.state != RecoveryState::Waiting && !pause.auto_handoff {
            return Ok(());
        }
        let current = now();
        let settled = self.chain_settled(session_id, &source.chain_id).await;
        let member = self.store.get_member(session_id, &source.sender_id)?;
        if pause.expires_at.is_some_and(|expires| expires <= current) {
            pause.state = RecoveryState::Expired;
            pause.outcome = Some("The wait expired. Choose how to continue.".into());
        } else if pause.boot != self.recovery_boot
            || self.check_source_current(&source).is_err()
            || pause.permission_stamp != self.recovery_stamp(&session, &member).await?
            || pause.sign_in
            // An explicit wait authorizes a single retry after reviewing the recorded evidence.
            || (pause.auto_handoff && !pause.evidence.is_empty())
        {
            pause.state = RecoveryState::Confirm;
            pause.outcome = Some(
                "Review the current instructions, access, and recorded work before continuing."
                    .into(),
            );
        } else if settled.is_none() {
            pause.state = RecoveryState::Stopped;
        } else if settled == Some(false) {
            return Ok(());
        } else if self.recovery_revision(&session).await != pause.revision
            || pause.revision.is_none()
        {
            pause.state = RecoveryState::Confirm;
            pause.outcome = Some(
                "The integration checkout changed. Review the saved work before continuing.".into(),
            );
        } else if pause.auto_handoff {
            if session.auto_handoff_on_rate_limit
                && let Some(candidate) = self
                    .candidates(&session, &source, &pause)
                    .await?
                    .into_iter()
                    .next()
            {
                self.launch_recovery_handoff(&session, &runtime, source, pause, candidate)
                    .await?;
                return Ok(());
            }
        } else {
            let config = self.config.read().await.clone();
            let Some(adapter) = config.adapters.get(&pause.adapter) else {
                return Ok(());
            };
            if !adapter.enabled || pause.reset_at.is_some_and(|reset| reset > current) {
                return Ok(());
            }
            let quota = if matches!(
                adapter.quota_provider.as_str(),
                "codex_local" | "claude_local"
            ) {
                // These providers expose subscription status without prompting a model.
                self.quota
                    .snapshot(&pause.adapter, &adapter.quota_provider)
                    .await
            } else {
                let Some(quota) = self
                    .quota
                    .cached_snapshots(&config)
                    .await
                    .into_iter()
                    .find(|quota| quota.adapter_id == pause.adapter)
                else {
                    return Ok(());
                };
                quota
            };
            if quota_headroom(&quota).is_none()
                || !self
                    .quota
                    .observed_live_quota_since(&pause.adapter, pause.created_at)
                    .await
            {
                return Ok(());
            }
            let guard = RestartGuard {
                revision: pause.revision.clone().expect("verified above"),
                permission_stamp: pause.permission_stamp.clone(),
                source_seq: source.metadata["resume_anchor_seq"]
                    .as_i64()
                    .unwrap_or(source.seq),
            };
            match self
                .resume_turn_locked(&runtime, session_id, id, true, Some(guard))
                .await
            {
                Ok(_) => pause.state = RecoveryState::Resumed,
                Err(_) => {
                    pause.state = RecoveryState::Confirm;
                    pause.outcome = Some(
                        "The automatic attempt could not start. Review the task before continuing."
                            .into(),
                    );
                }
            }
        }
        pause.auto_handoff = false;
        self.save_recovery(source, &pause)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: TrajectoryEventKind, payload: Value) -> TrajectoryEvent {
        TrajectoryEvent {
            id: 1,
            turn_id: "turn".into(),
            event_kind: kind,
            payload,
            created_at: 1,
        }
    }

    #[test]
    fn reconfirm_everything_except_completed_read_only_evidence() {
        let read = event(
            TrajectoryEventKind::ToolCall,
            json!({"toolCallId":"read","kind":"read","status":"pending"}),
        );
        let complete = event(
            TrajectoryEventKind::ToolCall,
            json!({"toolCallId":"read","status":"completed"}),
        );
        assert!(!evidence(std::slice::from_ref(&read)).0.is_empty());
        let think = event(
            TrajectoryEventKind::ToolCall,
            json!({"toolCallId":"think","kind":"think","status":"in_progress"}),
        );
        assert!(evidence(&[read, complete, think]).0.is_empty());
        for event in [
            event(
                TrajectoryEventKind::ToolCall,
                json!({"toolCallId":"write","kind":"edit","status":"completed"}),
            ),
            event(
                TrajectoryEventKind::ToolCall,
                json!({"toolCallId":"unknown","status":"completed"}),
            ),
            event(
                TrajectoryEventKind::ToolCall,
                json!({"toolCallId":"fetch","kind":"fetch","status":"completed"}),
            ),
            event(TrajectoryEventKind::Terminal, json!({"status":"exited"})),
            event(TrajectoryEventKind::Diff, json!({})),
        ] {
            assert!(!evidence(&[event]).0.is_empty());
        }
    }
}
