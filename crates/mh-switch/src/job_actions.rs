use chrono::{DateTime, TimeDelta, Utc};
use mh_core::{
    ChatMessage, MessageKind, SenderKind, Session, WsEvent,
    job_schedule::{
        JobScheduleError, ScheduleDescriptor, ScheduledJob, ScheduledJobSettings,
        ScheduledJobTarget,
    },
};
use mh_store::NewMessageParams;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{SwitchEngine, SwitchError, router::ActiveMemberTurn};

pub(crate) const TOOLS: &[&str] = &[
    "job_list",
    "job_get",
    "job_create",
    "job_update",
    "job_delete",
    "job_run_now",
    "job_cancel_run",
];

pub(crate) fn tools() -> Vec<Value> {
    [
        ("job_list", "List this project's jobs and upcoming run times.", &[][..]),
        ("job_get", "Read a job and its recent runs.", &["job_id"][..]),
        ("job_create", "Schedule persistent work. Use a one-off job for delayed follow-ups because harness timers and background sleeps can stop when ACP hibernates. Only a one-off follow-up for yourself in this chat within 24 hours can skip owner approval.", &["settings"][..]),
        ("job_update", "Update a job with its observed updated_at. Settings changes require owner approval.", &["job_id", "expected_updated_at", "patch"][..]),
        ("job_delete", "Delete a job in the current project when it has no active or unreviewed run.", &["job_id"][..]),
        ("job_run_now", "Ask the owner to approve an immediate unattended run.", &["job_id"][..]),
        ("job_cancel_run", "Cancel a queued or active run in the current project.", &["job_id", "run_id"][..]),
    ]
    .into_iter()
    .map(|(name, description, required)| {
        let mut props = serde_json::Map::new();
        for key in required {
            let schema = match *key {
                "settings" => json!({"type":"object","description":"Supply title, instruction, and schedule. For a follow-up in this chat use target: {kind: self} and schedule: \"in 20 minutes\" or {frequency: once, run_at: <RFC3339 timestamp>, time_zone: <IANA zone>}. For a recurring job use frequency, time, time_zone, and optional days and day_of_month. The default target is the orchestrator in a separate job chat."}),
                "patch" => json!({"type":"object","description":"Only the scheduled-job settings to change."}),
                "expected_updated_at" => json!({"type":"integer"}),
                _ => json!({"type":"string"}),
            };
            props.insert(key.to_string(), schema);
        }
        json!({"name": name, "description": description, "inputSchema": {
            "type":"object", "properties": props, "required": required, "additionalProperties": false,
        }})
    }).collect()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum JobAction {
    Create {
        settings: Box<ScheduledJobSettings>,
    },
    Update {
        id: String,
        updated_at: i64,
        settings: Box<ScheduledJobSettings>,
    },
    Run {
        id: String,
        updated_at: i64,
    },
    UpdateFromBase {
        expected_base_head: String,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct Proposal {
    id: String,
    session_id: String,
    project_id: String,
    actor: String,
    action: String,
    summary: Vec<Value>,
    approve_label: String,
    decision: String,
    decision_label: Option<String>,
    decided_at: Option<i64>,
    work: JobAction,
}

fn invalid(error: impl std::fmt::Display) -> SwitchError {
    SwitchError::Validation(error.to_string())
}

fn field<'a>(args: &'a Value, key: &str) -> Result<&'a str, SwitchError> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid(format!("Supply {key}.")))
}

fn schedule_view(settings: &ScheduledJobSettings) -> Value {
    match settings.schedule.preview(chrono::Utc::now()) {
        Ok(preview) => json!({"description": preview.description, "next_runs": preview.next_runs}),
        Err(_) => json!({"description": "Custom schedule", "next_runs": []}),
    }
}

fn job_view(job: &ScheduledJob) -> Value {
    json!({"job": job, "schedule": schedule_view(&job.settings)})
}

fn settings_from_value(
    mut value: Value,
    now: DateTime<Utc>,
    relative_time_zone: impl FnOnce() -> Result<Option<String>, mh_store::StoreError>,
) -> Result<ScheduledJobSettings, SwitchError> {
    if let Some(schedule) = value.get_mut("schedule") {
        if let Some(delay) = schedule.as_str() {
            let run_at = delay
                .trim()
                .strip_prefix("in ")
                .and_then(|text| {
                    text.strip_suffix(" minutes")
                        .or_else(|| text.strip_suffix(" minute"))
                })
                .and_then(|text| text.parse::<i64>().ok())
                .filter(|&minutes| minutes > 0)
                .and_then(TimeDelta::try_minutes)
                .and_then(|delay| {
                    DateTime::from_timestamp(now.timestamp(), 0)?.checked_add_signed(delay)
                })
                .ok_or_else(|| invalid("Use a positive delay such as 'in 20 minutes'."))?;
            let zone = relative_time_zone()?
                .filter(|zone| zone.parse::<chrono_tz::Tz>().is_ok())
                .unwrap_or_else(|| "UTC".into());
            *schedule = json!({"frequency":"once", "run_at": run_at, "time_zone": zone});
        }
        if schedule.get("frequency").is_some() {
            let descriptor: ScheduleDescriptor =
                serde_json::from_value(schedule.clone()).map_err(invalid)?;
            *schedule = json!({"time_zone": descriptor.time_zone, "descriptor": descriptor});
        }
    }
    if let Some(settings) = value.as_object_mut() {
        settings.entry("enabled").or_insert(json!(false));
        settings
            .entry("target")
            .or_insert(json!({"kind": "orchestrator"}));
    }
    serde_json::from_value(value).map_err(invalid)
}

impl SwitchEngine {
    pub(crate) async fn propose_base_update(
        &self,
        session: &Session,
        caller: &str,
        turn: &ActiveMemberTurn,
    ) -> Result<Value, SwitchError> {
        let status = self.session_base_status(&session.id).await?;
        if status.behind == 0 {
            return Ok(json!({"status":"up_to_date"}));
        }
        let project_id = session
            .project_id
            .clone()
            .ok_or_else(|| invalid("Choose a project chat."))?;
        let id = format!("action_{}", uuid::Uuid::new_v4().simple());
        let action = "update this session from its base";
        let proposal = Proposal {
            id: id.clone(),
            session_id: session.id.clone(),
            project_id,
            actor: caller.into(),
            action: action.into(),
            summary: vec![
                json!({"label":"Base branch","value":status.base_branch}),
                json!({"label":"New commits","value":status.behind.to_string()}),
                json!({"label":"Update","value":if status.can_fast_forward { "Fast-forward the integration worktree" } else { "Merge into integration and keep session commits" }}),
            ],
            approve_label: "Update session".into(),
            decision: "pending".into(),
            decision_label: None,
            decided_at: None,
            work: JobAction::UpdateFromBase {
                expected_base_head: status.base_head_sha,
            },
        };
        self.with_active_mcp_turn(&session.id, caller, turn, || {
            self.save_proposal(session, caller, turn, &proposal)
        })
        .await?;
        Ok(json!({"proposal":id,"status":"pending_approval"}))
    }

    fn save_proposal(
        &self,
        session: &Session,
        caller: &str,
        turn: &ActiveMemberTurn,
        proposal: &Proposal,
    ) -> Result<(), SwitchError> {
        let message = self.store.append_message(NewMessageParams {
            id: Some(proposal.id.clone()),
            session_id: session.id.clone(),
            chain_id: turn.chain_id.clone(),
            parent_msg_id: None,
            sender_kind: SenderKind::Member,
            sender_id: caller.into(),
            recipients: Vec::new(),
            kind: MessageKind::AgentAction,
            content: format!("@{caller} wants to {}", proposal.action),
            turn_id: Some(turn.turn_id.clone()),
            metadata: json!({"proposal": proposal}),
        })?;
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated { message });
        Ok(())
    }

    pub async fn validate_scheduled_job(
        &self,
        project_id: &str,
        settings: &mut ScheduledJobSettings,
    ) -> Result<(), SwitchError> {
        if !self.store.get_project(project_id)?.is_git_repo {
            return Err(invalid("Scheduled jobs need a Git-backed project."));
        }
        settings.title = settings.title.trim().to_owned();
        settings.instruction = settings.instruction.trim().to_owned();
        if settings.title.is_empty()
            || settings.title.chars().count() > 120
            || settings.instruction.is_empty()
            || settings.instruction.len() > 32_768
            || !(1..=1440).contains(&settings.approval_timeout_minutes)
            || !(1..=1440).contains(&settings.max_run_minutes)
            || settings
                .quota_reserve_percent
                .values()
                .any(|&value| value > 100)
        {
            return Err(invalid(
                "Enter a title and instruction, and choose a supported approval timeout and quota reserve.",
            ));
        }
        settings.schedule.normalize().map_err(invalid)?;
        if settings.schedule.run_at().is_none() {
            settings.schedule.next_after(Utc::now()).map_err(invalid)?;
        }
        let adapter = match &settings.target {
            ScheduledJobTarget::Orchestrator => None,
            ScheduledJobTarget::MemoryTidy => None,
            ScheduledJobTarget::Adapter { adapter_id } => Some(adapter_id.clone()),
            ScheduledJobTarget::Persona { handle } => Some(
                self.store
                    .list_global_personas()?
                    .into_iter()
                    .find(|persona| persona.handle == *handle)
                    .ok_or_else(|| invalid("Select an existing global persona."))?
                    .adapter_id,
            ),
            ScheduledJobTarget::FollowUp {
                session_id,
                handle,
                adapter_id,
                access,
                ..
            } => {
                let chat = self.store.get_session(session_id)?;
                if chat.project_id.as_deref() != Some(project_id)
                    || chat.archived_at.is_some()
                    || chat.side_chat_parent_id.is_some()
                    || settings.schedule.run_at().is_none()
                    || settings.fetch_and_fast_forward
                    || settings.draft_pull_request
                    || self.store.get_member(session_id, handle)?.adapter_id != *adapter_id
                {
                    return Err(invalid(
                        "A chat follow-up needs one run time and an active member of that chat.",
                    ));
                }
                for scope in access {
                    scope.clone().validate().map_err(invalid)?;
                }
                Some(adapter_id.clone())
            }
        };
        if let Some(adapter) = adapter
            && self
                .config
                .read()
                .await
                .adapters
                .get(&adapter)
                .is_none_or(|entry| !entry.enabled)
        {
            return Err(invalid("Select an enabled harness."));
        }
        Ok(())
    }

    pub(crate) async fn execute_job_tool(
        &self,
        session: &Session,
        caller: &str,
        turn: Option<&ActiveMemberTurn>,
        name: &str,
        args: Value,
    ) -> Result<Value, SwitchError> {
        if session.side_chat_parent_id.is_some() || session.archived_at.is_some() {
            return Err(invalid("Scheduled jobs require an active project chat."));
        }
        let project = session
            .project_id
            .as_deref()
            .ok_or_else(|| invalid("Scheduled jobs require a project chat."))?;
        if name == "job_list" {
            let jobs = self
                .store
                .scheduled_jobs(project)?
                .iter()
                .map(|job| {
                    let last_run = self
                        .store
                        .scheduled_job_runs(project, &job.id)?
                        .into_iter()
                        .next();
                    let mut view = job_view(job);
                    view["last_run"] = json!(last_run);
                    Ok(view)
                })
                .collect::<Result<Vec<_>, mh_store::StoreError>>()?;
            return Ok(json!({ "jobs": jobs }));
        }
        if name == "job_get" {
            let job = self
                .store
                .get_scheduled_job(project, field(&args, "job_id")?)?;
            return Ok(
                json!({ "job": job_view(&job), "runs": self.store.scheduled_job_runs(project, &job.id)? }),
            );
        }
        let turn = turn.ok_or(SwitchError::Cancelled)?;
        if name == "job_cancel_run" {
            let _gate = self.scheduled_run_gate.lock().await;
            let job = self
                .store
                .get_scheduled_job(project, field(&args, "job_id")?)?;
            let run_id = field(&args, "run_id")?;
            let mut cancelled = None;
            self.with_active_mcp_turn(&session.id, caller, turn, || {
                cancelled = Some(self.store.cancel_scheduled_run(project, &job.id, run_id)?);
                Ok(())
            })
            .await?;
            let (run, follow_up) = cancelled.ok_or(SwitchError::Cancelled)?;
            if !follow_up && let Some(session) = &run.session_id {
                self.cancel_all_in_session(session).await;
            }
            return Ok(json!({"run": run, "schedule": schedule_view(&job.settings)}));
        }
        if name == "job_delete" {
            let job = self
                .store
                .get_scheduled_job(project, field(&args, "job_id")?)?;
            self.with_active_mcp_turn(&session.id, caller, turn, || {
                self.store.delete_scheduled_job(project, &job.id)?;
                Ok(())
            })
            .await?;
            return Ok(json!({"deleted": job.id, "schedule": schedule_view(&job.settings)}));
        }
        let now = Utc::now();
        let parse_settings = |value| {
            settings_from_value(value, now, || {
                self.store
                    .chain_client_time_zone(&session.id, &turn.chain_id)
            })
        };
        let (work, settings, action, approve_label) = match name {
            "job_create" => {
                let mut value = args
                    .get("settings")
                    .cloned()
                    .ok_or_else(|| invalid("Supply settings."))?;
                match value["target"]["kind"].as_str() {
                    Some("self") => {
                        let member = self.store.get_member(&session.id, caller)?;
                        value["target"] = serde_json::to_value(ScheduledJobTarget::FollowUp {
                            session_id: session.id.clone(),
                            handle: caller.into(),
                            adapter_id: member.adapter_id,
                            access: turn.follow_up_access.clone(),
                            remaining_hops: None,
                        })
                        .map_err(invalid)?;
                    }
                    Some("follow_up") => {
                        return Err(invalid(
                            "Use target kind 'self' to schedule a follow-up in this chat.",
                        ));
                    }
                    _ => {}
                }
                let mut settings = parse_settings(value)?;
                self.validate_scheduled_job(project, &mut settings).await?;
                if let Some(run_at) = settings.schedule.run_at() {
                    if run_at <= now {
                        return Err(invalid(JobScheduleError::FutureRun));
                    }
                    if matches!(settings.target, ScheduledJobTarget::FollowUp { .. })
                        && run_at - now <= TimeDelta::hours(24)
                        && let Some(job) = self
                            .save_automatic_follow_up(
                                &session.id,
                                caller,
                                turn,
                                project,
                                settings.clone(),
                            )
                            .await?
                    {
                        self.scheduled_run_wake.notify_one();
                        return Ok(json!({"status":"scheduled", "job":job_view(&job)}));
                    }
                }
                settings.enabled = false;
                (
                    JobAction::Create {
                        settings: Box::new(settings.clone()),
                    },
                    settings,
                    "create a scheduled job",
                    "Enable job",
                )
            }
            "job_update" => {
                let job = self
                    .store
                    .get_scheduled_job(project, field(&args, "job_id")?)?;
                let observed = args
                    .get("expected_updated_at")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| invalid("Supply expected_updated_at from job_get."))?;
                if job.updated_at != observed {
                    return Err(invalid("The job changed. Read it again before editing."));
                }
                let patch = args
                    .get("patch")
                    .and_then(Value::as_object)
                    .ok_or_else(|| invalid("Supply the settings patch."))?;
                let mut combined = serde_json::to_value(&job.settings).map_err(invalid)?;
                for (name, value) in patch {
                    combined[name] = value.clone();
                }
                let mut settings = parse_settings(combined)?;
                if matches!(settings.target, ScheduledJobTarget::FollowUp { .. })
                    && settings.target != job.settings.target
                {
                    return Err(invalid(
                        "Create a follow-up with target kind 'self' to bind it to this chat.",
                    ));
                }
                self.validate_scheduled_job(project, &mut settings).await?;
                if patch.keys().all(|key| key == "title") {
                    let mut saved = None;
                    self.with_active_mcp_turn(&session.id, caller, turn, || {
                        saved = Some(self.store.save_scheduled_job_if_current(
                            project,
                            Some(&job.id),
                            settings,
                            chrono::Utc::now(),
                            Some(observed),
                        )?);
                        Ok(())
                    })
                    .await?;
                    return Ok(job_view(&saved.ok_or(SwitchError::Cancelled)?));
                }
                if settings
                    .schedule
                    .run_at()
                    .is_some_and(|run_at| run_at <= now)
                {
                    return Err(invalid(JobScheduleError::FutureRun));
                }
                settings.enabled = false;
                (
                    JobAction::Update {
                        id: job.id,
                        updated_at: observed,
                        settings: Box::new(settings.clone()),
                    },
                    settings,
                    "change a scheduled job",
                    "Enable changes",
                )
            }
            "job_run_now" => {
                let job = self
                    .store
                    .get_scheduled_job(project, field(&args, "job_id")?)?;
                let mut settings = job.settings;
                self.validate_scheduled_job(project, &mut settings).await?;
                if settings.schedule.run_at().is_some() {
                    return Err(invalid(
                        "Edit the date and time to reschedule a one-off job.",
                    ));
                }
                (
                    JobAction::Run {
                        id: job.id,
                        updated_at: job.updated_at,
                    },
                    settings,
                    "run a scheduled job now",
                    "Run now",
                )
            }
            _ => return Err(invalid("Unknown scheduled job tool.")),
        };
        let preview = settings
            .schedule
            .preview(chrono::Utc::now())
            .map_err(invalid)?;
        let target = match &settings.target {
            ScheduledJobTarget::Orchestrator => "Orchestrator decides".into(),
            ScheduledJobTarget::MemoryTidy => "Project Memory".into(),
            ScheduledJobTarget::Adapter { adapter_id } => adapter_id.clone(),
            ScheduledJobTarget::Persona { handle } => format!("@{handle}"),
            ScheduledJobTarget::FollowUp { handle, .. } => {
                format!("@{handle} in the originating chat")
            }
        };
        let next_runs = preview
            .next_runs
            .iter()
            .map(|&value| settings.schedule.format_occurrence(value))
            .collect::<Result<Vec<_>, _>>()
            .map_err(invalid)?
            .join(" · ");
        let mut permissions = if matches!(settings.target, ScheduledJobTarget::FollowUp { .. }) {
            "Uses the chat’s current approval mode.".to_owned()
        } else {
            "Unattended. Approval requests pause the run.".to_owned()
        };
        if settings.fetch_and_fast_forward {
            permissions.push_str(" Fetch and fast-forward the base before running.");
        }
        if settings.draft_pull_request {
            permissions.push_str(" Open a draft GitHub pull request if the run succeeds.");
        }
        let id = format!("action_{}", uuid::Uuid::new_v4().simple());
        let proposal = Proposal {
            id: id.clone(),
            session_id: session.id.clone(),
            project_id: project.into(),
            actor: caller.into(),
            action: action.into(),
            approve_label: approve_label.into(),
            work,
            summary: vec![
                json!({"label":"What", "value":settings.instruction}),
                json!({"label":"Schedule", "value":format!("{} · {}", preview.description, settings.schedule.time_zone)}),
                json!({"label":if settings.schedule.run_at().is_some() { "Next run" } else { "Next runs" }, "value":next_runs}),
                json!({"label":"Runs as", "value":target}),
                json!({"label":"Permissions", "value":permissions}),
            ],
            decision: "pending".into(),
            decision_label: None,
            decided_at: None,
        };
        self.with_active_mcp_turn(&session.id, caller, turn, || {
            self.save_proposal(session, caller, turn, &proposal)
        })
        .await?;
        Ok(json!({ "proposal": id, "status": "pending_approval", "schedule": preview }))
    }

    pub async fn decide_job_action(
        self: &std::sync::Arc<Self>,
        session_id: &str,
        id: &str,
        approved: bool,
    ) -> Result<ChatMessage, SwitchError> {
        let session = self.store.get_session(session_id)?;
        let source = self.store.get_message(id)?;
        if source.session_id != session_id
            || source.kind != MessageKind::AgentAction
            || session.archived_at.is_some()
            || session.side_chat_parent_id.is_some()
        {
            return Err(SwitchError::NotFound("Job proposal".into()));
        }
        let mut proposal: Proposal =
            serde_json::from_value(source.metadata["proposal"].clone()).map_err(invalid)?;
        if proposal.id != id
            || proposal.session_id != session_id
            || session.project_id.as_deref() != Some(&proposal.project_id)
        {
            return Err(SwitchError::NotFound("Job proposal".into()));
        }
        if !approved && proposal.decision == "waiting" {
            return self.finish_job_action(proposal, "waiting", false, Ok(()));
        }
        proposal.decision = "applying".into();
        proposal.decision_label = None;
        self.store
            .update_agent_action(session_id, id, "pending", json!({"proposal": proposal}))?
            .ok_or_else(|| {
                mh_store::StoreError::Conflict("This request has already been decided.".into())
            })?;
        let result = if approved {
            self.apply_job_action(&proposal).await
        } else {
            Ok(())
        };
        if let Err(SwitchError::BaseCheckoutBusy(blocker)) = &result {
            let base = session.base_branch.as_deref().unwrap_or("base");
            let waiting_for = match blocker.strip_suffix("'s checkout") {
                Some(member) => format!("{member} to finish"),
                None => format!("the {blocker}"),
            };
            proposal.decision = "waiting".into();
            proposal.decision_label = Some(format!(
                "Update from {base} approved. Waiting for {waiting_for}…"
            ));
            let waiting = self
                .store
                .update_agent_action(session_id, id, "applying", json!({"proposal": proposal}))?
                .ok_or_else(|| invalid("Could not queue the base update."))?;
            let _ = self.events_tx.send(WsEvent::ChatMessageCompleted {
                message: waiting.clone(),
            });
            let engine = self.clone();
            tokio::spawn(async move {
                if let Err(error) = engine.apply_base_proposal(proposal).await {
                    tracing::warn!(%error, "Could not record approved base update");
                }
            });
            return Ok(waiting);
        }
        self.finish_job_action(proposal, "applying", approved, result)
    }

    async fn apply_base_proposal(
        self: &std::sync::Arc<Self>,
        mut proposal: Proposal,
    ) -> Result<(), SwitchError> {
        let JobAction::UpdateFromBase { expected_base_head } = &proposal.work else {
            return Err(invalid("Expected a base update proposal."));
        };
        let expected_base_head = expected_base_head.clone();
        let session = proposal.session_id.clone();
        loop {
            match self.store.get_message(&proposal.id) {
                Ok(message) if message.metadata["proposal"]["decision"] == "waiting" => {}
                Ok(_) | Err(mh_store::StoreError::NotFound(_)) => return Ok(()),
                Err(error) => return Err(error.into()),
            }
            let mut claimed = false;
            let result = self
                .update_session_base(&session, Some(&expected_base_head), || {
                    // Claim only after reserving the idle checkouts and reviewing the base.
                    // A Cancel that wins this transition prevents any Git update.
                    proposal.decision = "applying".into();
                    proposal.decision_label = None;
                    let applying = self
                        .store
                        .update_agent_action(
                            &session,
                            &proposal.id,
                            "waiting",
                            json!({"proposal": proposal}),
                        )?
                        .ok_or(SwitchError::Cancelled)?;
                    claimed = true;
                    let _ = self
                        .events_tx
                        .send(WsEvent::ChatMessageCompleted { message: applying });
                    Ok(())
                })
                .await;
            match result {
                Err(SwitchError::BaseCheckoutBusy(_)) => {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                Err(SwitchError::Cancelled) if !claimed => return Ok(()),
                result => {
                    self.finish_job_action(
                        proposal,
                        if claimed { "applying" } else { "waiting" },
                        true,
                        result.map(|_| ()),
                    )?;
                    return Ok(());
                }
            }
        }
    }

    fn finish_job_action(
        &self,
        mut proposal: Proposal,
        expected: &str,
        approved: bool,
        result: Result<(), SwitchError>,
    ) -> Result<ChatMessage, SwitchError> {
        if let Err(error) = result {
            proposal.decision = "failed".into();
            proposal.decision_label = Some(format!("Could not apply the request. {error}"));
        } else {
            proposal.decision = if approved { "approved" } else { "discarded" }.into();
            proposal.decision_label = Some(
                if !approved {
                    if expected == "waiting" {
                        "Update cancelled by you"
                    } else {
                        "Discarded by you"
                    }
                } else {
                    match &proposal.work {
                        JobAction::Run { .. } => "Run queued by you",
                        JobAction::UpdateFromBase { .. } => "Updated by you",
                        JobAction::Create { .. } | JobAction::Update { .. } => "Enabled by you",
                    }
                }
                .into(),
            );
        }
        proposal.decided_at = Some(chrono::Utc::now().timestamp_millis());
        let message = self
            .store
            .update_agent_action(
                &proposal.session_id,
                &proposal.id,
                expected,
                json!({"proposal": proposal}),
            )?
            .ok_or_else(|| invalid("Could not record the decision."))?;
        let _ = self.events_tx.send(WsEvent::ChatMessageCompleted {
            message: message.clone(),
        });
        Ok(message)
    }

    async fn apply_job_action(
        self: &std::sync::Arc<Self>,
        proposal: &Proposal,
    ) -> Result<(), SwitchError> {
        let project = proposal.project_id.as_str();
        let now = chrono::Utc::now();
        match &proposal.work {
            JobAction::Create { settings } | JobAction::Update { settings, .. } => {
                let mut settings = *settings.clone();
                settings.enabled = true;
                self.validate_scheduled_job(project, &mut settings).await?;
                let (id, version) = match &proposal.work {
                    JobAction::Update { id, updated_at, .. } => {
                        (Some(id.as_str()), Some(*updated_at))
                    }
                    _ => (None, None),
                };
                self.store
                    .save_scheduled_job_if_current(project, id, settings, now, version)?;
                self.scheduled_run_wake.notify_one();
            }
            JobAction::Run { id, updated_at } => {
                let _gate = self.scheduled_run_gate.lock().await;
                self.store.enqueue_manual_job_run_if_current(
                    project,
                    id,
                    now,
                    Some(*updated_at),
                )?;
                self.scheduled_run_wake.notify_one();
            }
            JobAction::UpdateFromBase { expected_base_head } => {
                self.update_session_from_base(&proposal.session_id, expected_base_head)
                    .await?;
            }
        }
        Ok(())
    }
}
