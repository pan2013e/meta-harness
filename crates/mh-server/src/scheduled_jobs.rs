use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use mh_core::job_schedule::{
    JobSchedule, SchedulePreview, ScheduledJob, ScheduledJobRun, ScheduledJobSettings,
};
use mh_store::StoreError;
use serde_json::Value;

use crate::{
    AppState,
    routes::{ApiResult, err_resp},
};

pub async fn preview_schedule(Json(mut schedule): Json<JobSchedule>) -> ApiResult<SchedulePreview> {
    schedule
        .normalize()
        .and_then(|()| schedule.preview(chrono::Utc::now()))
        .map(Json)
        .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))
}

#[derive(serde::Serialize)]
pub struct ScheduledJobView {
    #[serde(flatten)]
    job: ScheduledJob,
    preview: Option<SchedulePreview>,
    last_run: Option<ScheduledJobRun>,
}

pub async fn list(
    State(state): State<AppState>,
    Path(project): Path<String>,
) -> ApiResult<Vec<ScheduledJobView>> {
    let store = &state.switch.store;
    store.get_project(&project).map_err(store_error)?;
    let now = chrono::Utc::now();
    let jobs = store.scheduled_jobs(&project).map_err(store_error)?;
    let result = jobs
        .into_iter()
        .map(|mut job| {
            let last_run = store
                .scheduled_job_runs(&project, &job.id)?
                .into_iter()
                .next();
            let preview = job.settings.schedule.preview(now).ok();
            if preview.is_none() && job.problem.is_none() {
                job.problem =
                    Some("The saved schedule is invalid. Edit or delete this job.".into());
            }
            Ok(ScheduledJobView {
                job,
                last_run,
                preview,
            })
        })
        .collect::<Result<Vec<_>, StoreError>>();
    result.map(Json).map_err(store_error)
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
    state
        .switch
        .validate_scheduled_job(project, &mut settings)
        .await
        .map_err(action_error)?;
    let job = state
        .switch
        .store
        .save_scheduled_job(project, id, settings, chrono::Utc::now())
        .map_err(store_error)?;
    state.switch.scheduled_run_wake.notify_one();
    Ok(Json(job))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobDecision {
    approve: bool,
}

pub async fn decide_job_action(
    State(state): State<AppState>,
    Path((session, action)): Path<(String, String)>,
    Json(decision): Json<JobDecision>,
) -> ApiResult<mh_core::ChatMessage> {
    // A browser disconnect after confirmation does not interrupt the recorded decision.
    tokio::spawn(async move {
        state
            .switch
            .decide_job_action(&session, &action, decision.approve)
            .await
            .map(Json)
            .map_err(action_error)
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

fn action_error(error: mh_switch::SwitchError) -> (StatusCode, Json<Value>) {
    match error {
        mh_switch::SwitchError::Store(error) => store_error(error),
        other => crate::routes::map_switch_err(other),
    }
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
    let (cancelled, follow_up) = state
        .switch
        .store
        .cancel_scheduled_run(&project, &job, &run)
        .map_err(store_error)?;
    if !follow_up && let Some(session) = &cancelled.session_id {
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
