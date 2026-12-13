use axum::{
    Json,
    extract::{Path, State},
};
use mh_switch::router::RecoveryAction;
use serde_json::{Value, json};

use crate::{
    AppState, inbox,
    routes::{ApiResult, map_switch_err},
};

pub(crate) async fn preview(
    State(state): State<AppState>,
    Path((session_id, message_id)): Path<(String, String)>,
) -> ApiResult<Value> {
    let session = inbox::load_session(&state, &session_id).await?;
    let preview = state
        .switch
        .recovery_preview(&session, &message_id)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(preview))
}

pub(crate) async fn decide(
    State(state): State<AppState>,
    Path((session_id, message_id)): Path<(String, String)>,
    Json(action): Json<RecoveryAction>,
) -> ApiResult<Value> {
    let session = inbox::load_session(&state, &session_id).await?;
    let message = state
        .switch
        .decide_recovery(&session, &message_id, action)
        .await
        .map_err(map_switch_err)?;
    Ok(Json(json!({ "message": message })))
}
