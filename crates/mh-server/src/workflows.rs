use axum::{
    Json,
    extract::{Path, State},
};
use mh_core::task::StartWorkflow;
use serde_json::{Value, json};

use crate::{
    AppState, inbox,
    routes::{ApiResult, map_switch_err},
};

pub(crate) async fn options(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> ApiResult<Value> {
    let session = inbox::load_session(&state, &session_id).await?;
    let check = state
        .switch
        .workflow_default_check(&session.id)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({ "check_command": check })))
}

pub(crate) async fn start(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(input): Json<StartWorkflow>,
) -> ApiResult<Value> {
    inbox::load_session(&state, &session_id).await?;
    let plan = state
        .switch
        .start_workflow(&session_id, input)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!(plan)))
}

pub(crate) async fn promotion_status(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> ApiResult<Value> {
    let session = inbox::load_session(&state, &session_id).await?;
    let review = state
        .switch
        .workflow_promotion_state(&session)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!(review)))
}
