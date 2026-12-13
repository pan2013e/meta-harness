use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use mh_store::StoreError;
use mh_switch::{SessionBaseStatus, SwitchError};

use super::{ApiResult, err_resp, map_switch_err};
use crate::AppState;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateFromBase {
    expected_base_head: String,
}

pub async fn status(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<SessionBaseStatus> {
    state
        .switch
        .session_base_status(&id)
        .await
        .map(Json)
        .map_err(base_error)
}

pub async fn update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<UpdateFromBase>,
) -> ApiResult<SessionBaseStatus> {
    tokio::spawn(async move {
        state
            .switch
            .update_session_from_base(&id, &body.expected_base_head)
            .await
            .map(Json)
            .map_err(base_error)
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

fn base_error(error: SwitchError) -> (StatusCode, Json<serde_json::Value>) {
    match error {
        SwitchError::Store(StoreError::NotFound(message)) => {
            err_resp(StatusCode::NOT_FOUND, message)
        }
        SwitchError::Store(StoreError::Conflict(message)) => {
            err_resp(StatusCode::CONFLICT, message)
        }
        error @ SwitchError::BaseCheckoutBusy(_) => {
            err_resp(StatusCode::CONFLICT, error.to_string())
        }
        error => map_switch_err(error),
    }
}
