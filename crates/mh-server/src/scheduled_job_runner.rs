use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use mh_core::job_schedule::{JobRunStatus, ScheduledJob, ScheduledJobTarget};
use mh_core::{IsolationMode, PermissionPolicy, Session, TurnStatus};
use tokio::task::{JoinHandle, JoinSet};

use crate::job_push::{self, JobNotification};
use mh_core::job_schedule::JobEventKind;

use crate::{
    AppState,
    routes::{CreateMemberInput, CreateSessionRequest, create_session_workspace},
};

pub fn start_scheduler(state: AppState) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut workers = JoinSet::new();
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    if let Err(error) = tick(&state, &mut workers).await {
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
    })
}

async fn tick(state: &AppState, workers: &mut JoinSet<()>) -> Result<(), mh_store::StoreError> {
    let now = chrono::Utc::now();
    for (project, job) in state.switch.store.enqueue_due_jobs(now)? {
        notify(state, JobEventKind::Skipped, project, job, None, None);
    }
    let state_for_reminders = state.clone();
    tokio::spawn(async move { job_push::send_snoozed(&state_for_reminders).await });
    for (job, id) in state.switch.store.runnable_jobs()? {
        if workers.len() >= 4 {
            break;
        }
        if !quota_available(state, &job).await {
            state.switch.store.update_scheduled_run(
                &id,
                JobRunStatus::WaitingForQuota,
                None,
                None,
            )?;
        } else if state.switch.store.claim_scheduled_run(&id, now)? {
            let state = state.clone();
            workers.spawn(async move {
                if let Err(message) = run_job(&state, &job, &id).await
                    && let Err(error) = state.switch.store.update_scheduled_run(
                        &id,
                        JobRunStatus::Failed,
                        None,
                        Some(&message),
                    )
                {
                    tracing::warn!(%error, "Could not record scheduled job failure");
                }
            });
        }
    }
    Ok(())
}

async fn quota_available(state: &AppState, job: &ScheduledJob) -> bool {
    let adapters = state.switch.config.read().await.adapters.clone();
    for (id, &reserve) in &job.settings.quota_reserve_percent {
        if reserve == 0 {
            continue;
        }
        let Some(adapter) = adapters.get(id) else {
            return false;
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
            .chain(quota.weekly_remaining_pct)
            .peekable();
        if windows.peek().is_none() || windows.any(|remaining| remaining <= f32::from(reserve)) {
            return false;
        }
    }
    true
}

fn roster(state: &AppState, job: &ScheduledJob) -> Result<Option<CreateMemberInput>, String> {
    let member = match &job.settings.target {
        ScheduledJobTarget::Orchestrator => return Ok(None),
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

async fn run_job(state: &AppState, job: &ScheduledJob, id: &str) -> Result<(), String> {
    let project = state
        .switch
        .store
        .get_project(&job.project_id)
        .map_err(display)?;
    if !project.is_git_repo {
        return Err("Scheduled work requires a Git project.".into());
    }
    let warning = if job.settings.fetch_and_fast_forward {
        let root = state
            .switch
            .project_workspace_root(&project)
            .map_err(display)?;
        mh_acp::worktree::pull_project_checkout(&root, state.auth.workspace_root.is_some())
            .await
            .err()
            .map(|_| "The upstream could not be fast-forwarded. Used the local base.")
    } else {
        None
    };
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
    state
        .switch
        .store
        .update_scheduled_run(id, JobRunStatus::Running, Some(&session.id), None)
        .map_err(display)?;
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
    let result = wait_for_turns(state, job, &session, job.settings.approval_timeout_minutes).await;
    let event = if matches!(result, Ok(JobRunStatus::NeedsReview)) {
        JobEventKind::NeedsReview
    } else {
        JobEventKind::Failed
    };
    notify(
        state,
        event,
        job.project_id.clone(),
        job.id.clone(),
        Some(session.id.clone()),
        None,
    );
    let status = result?;
    if status == JobRunStatus::NeedsReview && job.settings.draft_pull_request {
        let root = state
            .switch
            .project_workspace_root(&project)
            .map_err(display)?;
        let draft = crate::github::open_scheduled_draft(state, &root, &session, id).await;
        let note = match draft {
            Ok(url) => format!("Draft PR: {url}"),
            Err(error) => error,
        };
        let existing = warning.map_or(String::new(), |warning| format!("{warning} "));
        return state
            .switch
            .store
            .update_scheduled_run(id, status, None, Some(&(existing + &note)))
            .map_err(display);
    }

    state
        .switch
        .store
        .update_scheduled_run(id, status, None, warning)
        .map_err(display)
}

async fn wait_for_turns(
    state: &AppState,
    job: &ScheduledJob,
    session: &Session,
    approval_minutes: u32,
) -> Result<JobRunStatus, String> {
    let mut deadlines = HashMap::new();
    let timeout = Duration::from_secs(u64::from(approval_minutes) * 60);
    let started = Instant::now();
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    loop {
        interval.tick().await;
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
                    .entry(permission.request_id)
                    .or_insert_with(|| Instant::now() + timeout)
            {
                state.switch.cancel_all_in_session(&session.id).await;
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
