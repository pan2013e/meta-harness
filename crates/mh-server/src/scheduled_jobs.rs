use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use mh_core::job_schedule::{
    ScheduledJob, ScheduledJobRun, ScheduledJobSettings, ScheduledJobTarget,
};
use mh_store::StoreError;
use serde_json::Value;

use crate::{
    AppState,
    routes::{ApiResult, err_resp},
};

pub async fn list(
    State(state): State<AppState>,
    Path(project): Path<String>,
) -> ApiResult<Vec<ScheduledJob>> {
    state
        .switch
        .store
        .get_project(&project)
        .map_err(store_error)?;
    state
        .switch
        .store
        .scheduled_jobs(&project)
        .map(Json)
        .map_err(store_error)
}

pub async fn create(
    State(state): State<AppState>,
    Path(project): Path<String>,
    Json(settings): Json<ScheduledJobSettings>,
) -> ApiResult<ScheduledJob> {
    save(&state, &project, None, settings).await
}

pub async fn update(
    State(state): State<AppState>,
    Path((project, id)): Path<(String, String)>,
    Json(settings): Json<ScheduledJobSettings>,
) -> ApiResult<ScheduledJob> {
    save(&state, &project, Some(&id), settings).await
}

pub async fn delete(
    State(state): State<AppState>,
    Path((project, id)): Path<(String, String)>,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    state
        .switch
        .store
        .delete_scheduled_job(&project, &id)
        .map_err(store_error)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn history(
    State(state): State<AppState>,
    Path((project, id)): Path<(String, String)>,
) -> ApiResult<Vec<ScheduledJobRun>> {
    state
        .switch
        .store
        .scheduled_job_runs(&project, &id)
        .map(Json)
        .map_err(store_error)
}

async fn save(
    state: &AppState,
    project: &str,
    id: Option<&str>,
    mut settings: ScheduledJobSettings,
) -> ApiResult<ScheduledJob> {
    let project = state
        .switch
        .store
        .get_project(project)
        .map_err(store_error)?;
    if !project.is_git_repo {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Scheduled jobs need a Git-backed project.",
        ));
    }
    settings.title = settings.title.trim().to_owned();
    settings.instruction = settings.instruction.trim().to_owned();
    if settings.title.is_empty()
        || settings.title.chars().count() > 120
        || settings.instruction.is_empty()
        || settings.instruction.len() > 32_768
        || !(1..=1440).contains(&settings.approval_timeout_minutes)
        || settings
            .quota_reserve_percent
            .values()
            .any(|&value| value > 100)
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Enter a title and instruction, and choose an approval timeout between 1 and 1440 minutes.",
        ));
    }
    let cfg = state.switch.config.read().await;
    let adapter = match &settings.target {
        ScheduledJobTarget::Orchestrator => None,
        ScheduledJobTarget::Adapter { adapter_id } => Some(adapter_id.clone()),
        ScheduledJobTarget::Persona { handle } => {
            let persona = state
                .switch
                .store
                .list_global_personas()
                .map_err(store_error)?
                .into_iter()
                .find(|persona| &persona.handle == handle)
                .ok_or_else(|| {
                    err_resp(
                        StatusCode::BAD_REQUEST,
                        "Select an existing global persona.",
                    )
                })?;
            Some(persona.adapter_id)
        }
    };
    if adapter
        .as_ref()
        .is_some_and(|id| cfg.adapters.get(id).is_none_or(|adapter| !adapter.enabled))
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Select an enabled harness.",
        ));
    }
    state
        .switch
        .store
        .save_scheduled_job(&project.id, id, settings, chrono::Utc::now())
        .map(Json)
        .map_err(store_error)
}

pub async fn run_now(
    State(state): State<AppState>,
    Path((project, job)): Path<(String, String)>,
) -> ApiResult<ScheduledJobRun> {
    let run = state
        .switch
        .store
        .enqueue_manual_job_run(&project, &job, chrono::Utc::now())
        .map_err(store_error)?;
    state.switch.scheduled_run_wake.notify_one();
    Ok(Json(run))
}

pub async fn cancel_run(
    State(state): State<AppState>,
    Path((project, job, run)): Path<(String, String, String)>,
) -> ApiResult<ScheduledJobRun> {
    let _gate = state.switch.scheduled_run_gate.lock().await;
    let cancelled = state
        .switch
        .store
        .cancel_scheduled_run(&project, &job, &run)
        .map_err(store_error)?;
    if let Some(session) = &cancelled.session_id {
        state.switch.cancel_all_in_session(session).await;
    }
    state.switch.scheduled_run_wake.notify_one();
    Ok(Json(cancelled))
}

pub async fn reviewed(
    State(state): State<AppState>,
    Path((project, job, run)): Path<(String, String, String)>,
) -> Result<StatusCode, (StatusCode, Json<Value>)> {
    state
        .switch
        .store
        .review_scheduled_run(&project, &job, &run)
        .map_err(store_error)?;
    Ok(StatusCode::NO_CONTENT)
}

fn store_error(error: StoreError) -> (StatusCode, Json<Value>) {
    let status = match error {
        StoreError::NotFound(_) => StatusCode::NOT_FOUND,
        StoreError::Conflict(_) => StatusCode::CONFLICT,
        StoreError::Validation(_) => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    err_resp(status, error.to_string())
}
