use axum::{
    Json,
    extract::{Path, State},
};
use mh_core::task::{GuidanceInput, effective_guidance};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppState, inbox,
    routes::{ApiResult, map_switch_err},
};

pub(crate) async fn list(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> ApiResult<Value> {
    inbox::load_session(&state, &session_id).await?;
    let rows = state
        .switch
        .store
        .list_task_guidance(&session_id)
        .map_err(|error| map_switch_err(error.into()))?;
    let effective = effective_guidance(&rows)
        .into_iter()
        .map(|row| row.id)
        .collect::<Vec<_>>();
    Ok(Json(json!({ "guidance": rows, "effective": effective })))
}

#[derive(Deserialize)]
pub(crate) struct SaveGuidance {
    input: GuidanceInput,
    id: Option<String>,
    revision: Option<i64>,
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<SaveGuidance>,
) -> ApiResult<Value> {
    let session = inbox::load_session(&state, &session_id).await?;
    let expected = body.id.as_deref().zip(body.revision);
    if body.id.is_some() != body.revision.is_some() {
        return Err(crate::routes::err_resp(
            axum::http::StatusCode::BAD_REQUEST,
            "Send both the guidance ID and its revision.",
        ));
    }
    let row = state
        .switch
        .store
        .save_task_guidance(&session, body.input, expected)
        .map_err(|error| map_switch_err(error.into()))?;
    Ok(Json(json!({ "guidance": row })))
}

pub(crate) async fn remove(
    State(state): State<AppState>,
    Path((session_id, id, revision)): Path<(String, String, i64)>,
) -> ApiResult<Value> {
    inbox::load_session(&state, &session_id).await?;
    state
        .switch
        .store
        .delete_task_guidance(&session_id, &id, revision)
        .map_err(|error| map_switch_err(error.into()))?;
    Ok(Json(json!({ "removed": true })))
}
