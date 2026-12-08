use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use mh_core::{
    IsolationMode, Session, WhiteboardDetail,
    sketchboard_plan::{PlanPreview, PlanRun, PlanSelection, preview as build_preview},
};
use mh_switch::router::PlanControl;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    AppState,
    routes::{ApiResult, err_resp, map_switch_err},
};

#[derive(Deserialize)]
pub struct PreviewRequest {
    board_id: String,
    selection: PlanSelection,
}

fn plan_board(
    state: &AppState,
    session_id: &str,
    board_id: &str,
) -> Result<(Session, WhiteboardDetail), (StatusCode, Json<Value>)> {
    let store = &state.switch.store;
    let session = store
        .get_session(session_id)
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    if session.side_chat_parent_id.is_some()
        || session.archived_at.is_some()
        || session.isolation_mode == IsolationMode::SharedCwd
    {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "Choose an open, isolated group chat for this plan.",
        ));
    }
    let board = store
        .get_whiteboard(board_id)
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    let in_scope = match &session.project_id {
        Some(project_id) => board.summary.project_id.as_ref() == Some(project_id),
        None => board.summary.session_id.as_deref() == Some(session_id),
    };
    if board.summary.archived_at.is_some() || !in_scope {
        return Err(err_resp(
            StatusCode::NOT_FOUND,
            "Sketchboard not available in this chat.",
        ));
    }
    Ok((session, board))
}

pub async fn preview(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(request): Json<PreviewRequest>,
) -> ApiResult<PlanPreview> {
    let (_, board) = plan_board(&state, &session_id, &request.board_id)?;
    build_preview(&board, request.selection)
        .map(Json)
        .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))
}

#[derive(Deserialize)]
pub struct StartRequest {
    #[serde(flatten)]
    request: PreviewRequest,
    expected_revision: i64,
    #[serde(default)]
    assignments: BTreeMap<String, String>,
}

pub async fn start(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<StartRequest>,
) -> ApiResult<PlanRun> {
    let (_, board) = plan_board(&state, &session_id, &body.request.board_id)?;
    if board.summary.revision != body.expected_revision {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "The Sketchboard changed. Preview the plan again.",
        ));
    }
    let preview = build_preview(&board, body.request.selection)
        .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    state
        .switch
        .start_sketchboard_plan(session_id, preview, body.assignments)
        .await
        .map(Json)
        .map_err(map_switch_err)
}

pub async fn latest(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> ApiResult<Option<PlanRun>> {
    state
        .switch
        .store
        .get_session(&session_id)
        .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
    state
        .switch
        .store
        .latest_plan(&session_id)
        .map(Json)
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

pub async fn control(
    State(state): State<AppState>,
    Path((session_id, id)): Path<(String, String)>,
    Json(action): Json<PlanControl>,
) -> ApiResult<PlanRun> {
    state
        .switch
        .control_sketchboard_plan(&session_id, &id, action)
        .await
        .map(Json)
        .map_err(map_switch_err)
}
