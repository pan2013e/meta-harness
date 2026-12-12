use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use mh_core::job_schedule::{JobRunStatus, ScheduledJob, ScheduledJobTarget};
use mh_core::{IsolationMode, PermissionPolicy, Session, TurnStatus};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use crate::job_push::{self, JobNotification};
use mh_core::job_schedule::JobEventKind;

use crate::{
    AppState,
    routes::{CreateMemberInput, CreateSessionRequest, create_session_workspace},
};

pub fn start_scheduler(state: AppState, shutdown: CancellationToken) -> JoinHandle<()> {
    tokio::spawn(async move {
        let chat_push = state.auth.workspace_root.is_some().then(|| {
            let app = state.clone();
            let cancel = shutdown.clone();
            let events = state.switch.events_tx.subscribe();
            tokio::spawn(async move {
                tokio::select! {
                    () = cancel.cancelled() => {},
                    () = crate::chat_push::run(app, events) => {},
                }
            })
        });
        let recovery = {
            let engine = state.switch.clone();
            let cancel = shutdown.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = cancel.cancelled() => {},
                    () = async {
                        let mut interval = tokio::time::interval(Duration::from_secs(15));
                        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        loop {
                            interval.tick().await;
                            if let Err(error) = engine.tick_turn_recovery().await {
                                tracing::warn!(%error, "Could not process paused turns");
                            }
                        }
                    } => {},
                }
            })
        };
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut workers = JoinSet::new();
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = async {
                    tokio::select! {
                        _ = interval.tick() => {},
                        _ = state.switch.scheduled_run_wake.notified() => {},
                    }
                } => {
                    if let Err(error) = tick(&state, &shutdown, &mut workers).await {
                        tracing::warn!(%error, "Could not schedule due jobs");
                    }
                }
                Some(result) = workers.join_next(), if !workers.is_empty() => {
                    if let Err(error) = result {
                        tracing::warn!(%error, "Scheduled job worker stopped");
                    }
                }
            }
        }
        while workers.join_next().await.is_some() {}
        let _ = recovery.await;
        if let Some(worker) = chat_push {
            let _ = worker.await;
        }
    })
}

async fn tick(
    state: &AppState,
    shutdown: &CancellationToken,
    workers: &mut JoinSet<()>,
) -> Result<(), mh_store::StoreError> {
    let now = chrono::Utc::now();
    for (project, job) in state.switch.store.enqueue_due_jobs(now)? {
        notify(state, JobEventKind::Skipped, project, job, None, None);
    }
    let state_for_reminders = state.clone();
    tokio::spawn(async move { job_push::send_snoozed(&state_for_reminders).await });
    for (job, id) in state.switch.store.runnable_jobs()? {
        if shutdown.is_cancelled() || workers.len() >= 4 {
            break;
        }
        if !quota_available(state, &job).await {
            state.switch.store.update_scheduled_run(
                &id,
                JobRunStatus::WaitingForQuota,
                None,
                None,
            )?;
        } else if state
            .switch
            .store
            .claim_scheduled_run(&id, &job.settings, now)?
        {
            let state = state.clone();
            let shutdown = shutdown.clone();
            workers.spawn(async move {
                if let Err(message) = run_job(&state, &job, &id, &shutdown).await {
                    let session = state
                        .switch
                        .store
                        .scheduled_job_runs(&job.project_id, &job.id)
                        .ok()
                        .and_then(|runs| runs.into_iter().find(|run| run.id == id))
                        .and_then(|run| run.session_id);
                    match state.switch.store.update_scheduled_run(
                        &id,
                        JobRunStatus::Failed,
                        None,
                        Some(&message),
                    ) {
                        Ok(true) => notify(
                            &state,
                            JobEventKind::Failed,
                            job.project_id,
                            job.id,
                            session,
                            None,
                        ),
                        Ok(false) => {}
                        Err(error) => {
                            tracing::warn!(%error, "Could not record scheduled job failure")
                        }
                    }
                }
            });
        }
    }
    Ok(())
}

async fn quota_available(state: &AppState, job: &ScheduledJob) -> bool {
    if matches!(job.settings.target, ScheduledJobTarget::MemoryTidy) {
        return true;
    }
    let adapters = state.switch.config.read().await.adapters.clone();
    for (id, &reserve) in &job.settings.quota_reserve_percent {
        if reserve == 0 {
            continue;
        }
        let Some(adapter) = adapters.get(id) else {
            continue;
        };
        let quota = state
            .switch
            .quota
            .snapshot(id, &adapter.quota_provider)
            .await;
        let mut windows = quota
            .windows
            .iter()
            .map(|window| window.remaining_pct)
            .chain(quota.window_5h_remaining_pct)
            .chain(quota.weekly_remaining_pct);
        if windows.any(|remaining| remaining <= f32::from(reserve)) {
            return false;
        }
    }
    true
}

fn roster(state: &AppState, job: &ScheduledJob) -> Result<Option<CreateMemberInput>, String> {
    let member = match &job.settings.target {
        ScheduledJobTarget::Orchestrator
        | ScheduledJobTarget::MemoryTidy
        | ScheduledJobTarget::FollowUp { .. } => return Ok(None),
        ScheduledJobTarget::Adapter { adapter_id } => CreateMemberInput {
            handle: adapter_id.clone(),
            adapter_id: adapter_id.clone(),
            display_name: None,
            role: None,
            persona_prompt: None,
            active_model: None,
            active_effort: None,
            access: Default::default(),
        },
        ScheduledJobTarget::Persona { handle } => {
            let persona = state
                .switch
                .store
                .list_global_personas()
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|persona| &persona.handle == handle)
                .ok_or("The scheduled persona no longer exists.")?;
            CreateMemberInput {
                handle: persona.handle,
                adapter_id: persona.adapter_id,
                display_name: Some(persona.display_name),
                role: None,
                persona_prompt: Some(persona.persona_prompt),
                active_model: persona.active_model,
                active_effort: persona.active_effort,
                access: persona.access,
            }
        }
    };
    Ok(Some(member))
}

async fn run_job(
    state: &AppState,
    job: &ScheduledJob,
    id: &str,
    shutdown: &CancellationToken,
) -> Result<(), String> {
    let deadline = tokio::time::Instant::now()
        + Duration::from_secs(u64::from(job.settings.max_run_minutes) * 60);
    let project = state
        .switch
        .store
        .get_project(&job.project_id)
        .map_err(display)?;
    if !project.is_git_repo {
        return Err("Scheduled work requires a Git project.".into());
    }
    if !state
        .switch
        .store
        .scheduled_run_is_running(id)
        .map_err(display)?
    {
        return Ok(());
    }
    if let ScheduledJobTarget::FollowUp { session_id, .. } = &job.settings.target {
        return run_follow_up(state, job, id, session_id, shutdown, deadline).await;
    }
    if matches!(job.settings.target, ScheduledJobTarget::MemoryTidy) {
        let _gate = state.switch.scheduled_run_gate.lock().await;
        if shutdown.is_cancelled() {
            state
                .switch
                .store
                .update_scheduled_run(
                    id,
                    JobRunStatus::Cancelled,
                    None,
                    Some("The app is shutting down."),
                )
                .map_err(display)?;
        } else if state
            .switch
            .store
            .scheduled_run_is_running(id)
            .map_err(display)?
        {
            let (removed, duplicates) = state
                .switch
                .store
                .consolidate_project_memory(&job.project_id, chrono::Utc::now().timestamp_millis())
                .map_err(display)?;
            let detail = format!(
                "Removed {removed} old or duplicate entries, including {duplicates} duplicates."
            );
            state
                .switch
                .store
                .update_scheduled_run(id, JobRunStatus::Completed, None, Some(&detail))
                .map_err(display)?;
        }
        return Ok(());
    }
    let mut warning = if job.settings.fetch_and_fast_forward {
        let root = state
            .switch
            .project_workspace_root(&project)
            .map_err(display)?;
        match tokio::time::timeout(
            Duration::from_secs(45),
            mh_acp::worktree::pull_project_checkout(&root, state.auth.workspace_root.is_some()),
        )
        .await
        {
            Ok(Ok(_)) => None,
            _ => Some("The upstream could not be fast-forwarded. Used the local base.".to_owned()),
        }
    } else {
        None
    };
    if shutdown.is_cancelled() {
        return Err("The scheduler stopped before creating the session.".into());
    }
    if !state
        .switch
        .store
        .scheduled_run_is_running(id)
        .map_err(display)?
    {
        return Ok(());
    }
    let member = roster(state, job)?;
    let recipient = member.as_ref().map(|member| member.handle.clone());
    let created = create_session_workspace(
        state.clone(),
        Some(project.id.clone()),
        CreateSessionRequest {
            title: Some(job.settings.title.clone()),
            orchestrator_member: None,
            confirm_before_dispatch: None,
            isolation_mode: Some(IsolationMode::WorktreePerMember),
            permission_policy: Some(PermissionPolicy::Unattended),
            members: member.map(|member| vec![member]),
        },
        None,
    )
    .await
    .map_err(|(_, error)| {
        error.0["error"]
            .as_str()
            .unwrap_or("Could not create the job's worktree.")
            .to_owned()
    })?;
    let session: Session = serde_json::from_value(created.0["session"].clone()).map_err(display)?;
    let gate = state.switch.scheduled_run_gate.lock().await;
    state
        .switch
        .store
        .link_scheduled_run_session(id, &session.id)
        .map_err(display)?;
    if !state
        .switch
        .store
        .scheduled_run_is_running(id)
        .map_err(display)?
    {
        return Ok(());
    }
    if shutdown.is_cancelled() {
        return Err("The scheduler stopped after creating the review session.".into());
    }
    let instruction = if let Some(recipient) = recipient {
        format!("@{recipient} {}", job.settings.instruction)
    } else {
        job.settings.instruction.clone()
    };
    state
        .switch
        .handle_user_message(&session.id, instruction)
        .await
        .map_err(display)?;
    drop(gate);
    let status = wait_for_turns(
        state,
        job,
        &session,
        job.settings.approval_timeout_minutes,
        id,
        shutdown,
        deadline,
    )
    .await?;
    if status == JobRunStatus::Cancelled {
        return Ok(());
    }
    if status == JobRunStatus::TimedOut {
        state.switch.cancel_all_in_session(&session.id).await;
        warning = Some(
            if tokio::time::Instant::now() >= deadline {
                "The run exceeded its maximum duration."
            } else {
                "The run timed out waiting for approval."
            }
            .into(),
        );
    } else if status == JobRunStatus::NeedsReview {
        verify_integration(state, &session).await?;
    }
    {
        let _gate = state.switch.scheduled_run_gate.lock().await;
        if !state
            .switch
            .store
            .update_scheduled_run(id, status, None, warning.as_deref())
            .map_err(display)?
        {
            return Ok(());
        }
    }
    if status == JobRunStatus::NeedsReview && job.settings.draft_pull_request {
        let root = state
            .switch
            .project_workspace_root(&project)
            .map_err(display)?;
        let draft = tokio::select! {
            _ = shutdown.cancelled() => Err("The scheduler stopped before creating the draft.".into()),
            draft = crate::github::open_scheduled_draft(state, &root, &session, id) => draft,
        };
        let note = match draft {
            Ok(url) => format!("Draft PR: {url}"),
            Err(error) => error,
        };
        let detail = warning
            .take()
            .map_or(note.clone(), |existing| format!("{existing} {note}"));
        state
            .switch
            .store
            .record_scheduled_review_detail(id, &detail)
            .map_err(display)?;
    }
    let event = if status == JobRunStatus::NeedsReview {
        JobEventKind::NeedsReview
    } else {
        JobEventKind::Failed
    };
    notify(
        state,
        event,
        job.project_id.clone(),
        job.id.clone(),
        Some(session.id),
        None,
    );
    Ok(())
}

async fn run_follow_up(
    state: &AppState,
    job: &ScheduledJob,
    id: &str,
    session_id: &str,
    shutdown: &CancellationToken,
    deadline: tokio::time::Instant,
) -> Result<(), String> {
    let engine = &state.switch;
    let session = engine.store.get_session(session_id).map_err(display)?;
    if session.project_id.as_deref() != Some(job.project_id.as_str()) {
        return Err("The original chat is no longer available.".into());
    }
    let stop = async {
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep_until(deadline) => break,
                _ = interval.tick() => {
                    if !engine.store.scheduled_run_is_running(id).unwrap_or(false) {
                        break;
                    }
                }
            }
        }
    };
    let (status, detail) = match engine
        .execute_scheduled_follow_up(&session, id, &job.settings, stop)
        .await
    {
        Ok(()) => (JobRunStatus::Completed, None),
        Err(mh_switch::SwitchError::Cancelled) if tokio::time::Instant::now() >= deadline => (
            JobRunStatus::TimedOut,
            Some("The follow-up exceeded its maximum duration."),
        ),
        Err(mh_switch::SwitchError::Cancelled) => {
            (JobRunStatus::Cancelled, Some("The follow-up was stopped."))
        }
        Err(error) => return Err(display(error)),
    };
    if engine
        .store
        .update_scheduled_run(id, status, None, detail)
        .map_err(display)?
        && status == JobRunStatus::TimedOut
    {
        notify(
            state,
            JobEventKind::Failed,
            job.project_id.clone(),
            job.id.clone(),
            Some(session.id),
            None,
        );
    }
    Ok(())
}

async fn verify_integration(state: &AppState, session: &Session) -> Result<(), String> {
    let Some(integration) = session.integration_branch.as_deref() else {
        return Err("The scheduled session has no verified integration branch.".into());
    };
    let root = state
        .switch
        .resolve_session_repo_root(session)
        .map_err(display)?;
    let members = state
        .switch
        .store
        .list_members(&session.id)
        .map_err(display)?;
    for member in members {
        if let Some(branch) = member.worktree_branch.as_deref() {
            let merged = mh_acp::worktree::integration_contains_member(&root, integration, branch)
                .await
                .map_err(display)?;
            let dirty = if let Some(path) = member.worktree_path.as_deref() {
                mh_acp::worktree::inspect_repo(std::path::Path::new(path))
                    .await
                    .is_dirty
            } else {
                false
            };
            if !merged || dirty {
                return Err(format!(
                    "@{} has changes outside integration. Review its worktree before promoting.",
                    member.handle
                ));
            }
        }
    }
    Ok(())
}

async fn wait_for_turns(
    state: &AppState,
    job: &ScheduledJob,
    session: &Session,
    approval_minutes: u32,
    run_id: &str,
    shutdown: &CancellationToken,
    deadline: tokio::time::Instant,
) -> Result<JobRunStatus, String> {
    let mut deadlines = HashMap::new();
    let timeout = Duration::from_secs(u64::from(approval_minutes) * 60);
    let started = Instant::now();
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    loop {
        if !state
            .switch
            .store
            .scheduled_run_is_running(run_id)
            .map_err(display)?
        {
            return Ok(JobRunStatus::Cancelled);
        }
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => return Ok(JobRunStatus::TimedOut),
            _ = shutdown.cancelled() => {
                state.switch.cancel_all_in_session(&session.id).await;
                return Err("The scheduler stopped this run.".into());
            }
            _ = interval.tick() => {}
        }
        let pending = state.switch.list_pending_permissions(&session.id).await;
        deadlines.retain(|id, _| {
            pending
                .iter()
                .any(|permission| &permission.request_id == id)
        });
        for permission in pending {
            if !deadlines.contains_key(&permission.request_id) {
                notify(
                    state,
                    JobEventKind::NeedsApproval,
                    job.project_id.clone(),
                    job.id.clone(),
                    Some(session.id.clone()),
                    Some(permission.request_id.clone()),
                );
            }
            if Instant::now()
                >= *deadlines
                    .entry(permission.request_id.clone())
                    .or_insert_with(|| Instant::now() + timeout)
                && state
                    .switch
                    .expire_scheduled_permission(&session.id, &permission.request_id)
                    .await
            {
                return Ok(JobRunStatus::TimedOut);
            }
        }
        let activity = state
            .switch
            .session_activity(session)
            .await
            .map_err(display)?;
        if activity.active_turn_count > 0
            || activity.pending_permission_count > 0
            || activity.hop_paused
            || state.switch.session_has_pending_work(&session.id).await
        {
            continue;
        }
        let turns = state
            .switch
            .store
            .list_trajectories(&session.id, None, 200)
            .map_err(display)?;
        let mut seen = std::collections::HashSet::new();
        let turns: Vec<_> = turns
            .iter()
            .filter(|turn| seen.insert(&turn.member_handle))
            .collect();
        if turns
            .iter()
            .any(|turn| matches!(turn.status, TurnStatus::Failed | TurnStatus::Cancelled))
        {
            return Err(
                "A scheduled turn failed or was stopped. The worktree is available for inspection."
                    .into(),
            );
        }
        if !turns.is_empty()
            && turns
                .iter()
                .all(|turn| turn.status == TurnStatus::Completed)
        {
            let current = state
                .switch
                .store
                .get_session(&session.id)
                .map_err(display)?;
            match current.last_check_status.as_ref().map(|check| check.status) {
                Some(mh_core::GitCheckOutcome::Running) => continue,
                Some(mh_core::GitCheckOutcome::Failed) => {
                    return Err(
                        "The scheduled job’s post-merge check failed. Review the worktree.".into(),
                    );
                }
                _ => return Ok(JobRunStatus::NeedsReview),
            }
        }
        if started.elapsed() >= Duration::from_secs(120) && turns.is_empty() {
            return Err("The scheduled job did not start a turn.".into());
        }
    }
}

fn notify(
    state: &AppState,
    kind: JobEventKind,
    project: String,
    job: String,
    session: Option<String>,
    request: Option<String>,
) {
    let _ = state
        .switch
        .events_tx
        .send(mh_core::WsEvent::ScheduledJobNotification {
            id: uuid::Uuid::new_v4().to_string(),
            kind,
            project_id: project.clone(),
            job_id: job.clone(),
            session_id: session.clone(),
        });
    let state = state.clone();
    tokio::spawn(async move {
        job_push::send(
            &state,
            &JobNotification {
                kind,
                project_id: &project,
                job_id: &job,
                session_id: session.as_deref(),
                permission_request_id: request.as_deref(),
            },
        )
        .await;
    });
}

fn display(error: impl std::fmt::Display) -> String {
    error.to_string()
}
