use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use mh_core::ProjectFact;
use mh_store::StoreError;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppState,
    routes::{ApiResult, err_resp},
};

pub async fn list(
    State(state): State<AppState>,
    Path(project): Path<String>,
) -> ApiResult<Vec<ProjectFact>> {
    state.switch.store.get_project(&project).map_err(error)?;
    state
        .switch
        .store
        .suggested_project_facts(&project)
        .map(Json)
        .map_err(error)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    accept: bool,
    summary: Option<String>,
}

pub async fn decide(
    State(state): State<AppState>,
    Path((project, suggestion)): Path<(String, String)>,
    Json(body): Json<Decision>,
) -> ApiResult<Value> {
    state
        .switch
        .store
        .decide_project_fact(&project, &suggestion, body.accept, body.summary.as_deref())
        .map_err(error)?;
    Ok(Json(
        json!({"status": if body.accept { "accepted" } else { "dismissed" }}),
    ))
}

fn error(error: StoreError) -> (StatusCode, Json<Value>) {
    match error {
        StoreError::NotFound(message) => err_resp(StatusCode::NOT_FOUND, message),
        StoreError::Validation(message) => err_resp(StatusCode::BAD_REQUEST, message),
        error => err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}
