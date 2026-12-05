use axum::{
    Json,
    extract::{Path as AxumPath, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

use mh_core::{
    WhiteboardAuthorKind, WhiteboardDetail, WhiteboardMutationOp, WhiteboardNodeKind, WsEvent,
};
use mh_store::{
    CreateWhiteboardParams, PatchSessionParams, StoreError, UpdateWhiteboardMetaParams,
    export_whiteboard_markdown,
};

use crate::AppState;
use crate::routes::{ApiResult, err_resp};

#[derive(Debug, Default, Deserialize)]
pub struct ListWhiteboardsQuery {
    #[serde(default)]
    pub include_archived: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateWhiteboardRequest {
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub set_active: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct PatchWhiteboardRequest {
    pub title: Option<String>,
    pub description: Option<String>,
    pub archived: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct MutateWhiteboardRequest {
    pub expected_revision: Option<i64>,
    pub ops: Vec<WhiteboardMutationOp>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RevisionsQuery {
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct RestoreWhiteboardRequest {
    pub revision: i64,
}

#[derive(Debug, Default, Deserialize)]
pub struct ExportWhiteboardQuery {
    pub format: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PromoteFactRequest {
    pub category: Option<String>,
    pub summary: Option<String>,
}

fn map_store_err(error: StoreError) -> (StatusCode, Json<Value>) {
    match error {
        StoreError::NotFound(msg) => err_resp(StatusCode::NOT_FOUND, msg),
        StoreError::Conflict(msg) => err_resp(StatusCode::CONFLICT, msg),
        StoreError::Validation(msg) => err_resp(StatusCode::BAD_REQUEST, msg),
        other => err_resp(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub async fn list_project_whiteboards(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Query(q): Query<ListWhiteboardsQuery>,
) -> ApiResult<Value> {
    let store = &state.switch.store;
    store.get_project(&project_id).map_err(map_store_err)?;
    let _ = store
        .ensure_default_whiteboard(Some(&project_id), None, WhiteboardAuthorKind::User, "user")
        .map_err(map_store_err)?;
    let whiteboards = store
        .list_whiteboards(Some(&project_id), None, q.include_archived)
        .map_err(map_store_err)?;
    Ok(Json(json!({ "whiteboards": whiteboards })))
}

pub async fn create_project_whiteboard(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Json(body): Json<CreateWhiteboardRequest>,
) -> ApiResult<Value> {
    let store = &state.switch.store;
    store.get_project(&project_id).map_err(map_store_err)?;
    let board = store
        .create_whiteboard(CreateWhiteboardParams {
            project_id: Some(project_id.clone()),
            session_id: None,
            title: body.title,
            description: body.description,
            is_default: false,
            actor_kind: WhiteboardAuthorKind::User,
            actor_id: "user".into(),
        })
        .map_err(map_store_err)?;
    let _ = state.switch.events_tx.send(WsEvent::WhiteboardListChanged {
        project_id: Some(project_id),
        session_id: None,
    });
    Ok(Json(json!({ "whiteboard": board })))
}

pub async fn list_session_whiteboards(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Query(q): Query<ListWhiteboardsQuery>,
) -> ApiResult<Value> {
    let store = &state.switch.store;
    let session = store.get_session(&session_id).map_err(map_store_err)?;
    let owner_proj = session.project_id.as_deref();
    let owner_sess = session.project_id.is_none().then_some(session.id.as_str());
    let _ = store
        .ensure_default_whiteboard(owner_proj, owner_sess, WhiteboardAuthorKind::User, "user")
        .map_err(map_store_err)?;
    let whiteboards = store
        .list_whiteboards(owner_proj, owner_sess, q.include_archived)
        .map_err(map_store_err)?;
    Ok(Json(json!({
        "whiteboards": whiteboards,
        "active_whiteboard_id": session.active_whiteboard_id,
    })))
}

pub async fn create_session_whiteboard(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<CreateWhiteboardRequest>,
) -> ApiResult<Value> {
    let store = &state.switch.store;
    let session = store.get_session(&session_id).map_err(map_store_err)?;
    let board = store
        .create_whiteboard(CreateWhiteboardParams {
            project_id: session.project_id.clone(),
            session_id: session.project_id.is_none().then(|| session.id.clone()),
            title: body.title,
            description: body.description,
            is_default: false,
            actor_kind: WhiteboardAuthorKind::User,
            actor_id: "user".into(),
        })
        .map_err(map_store_err)?;
    if body.set_active.unwrap_or(true) {
        let updated = store
            .patch_session(
                &session_id,
                PatchSessionParams {
                    active_whiteboard_id: Some(Some(board.summary.id.clone())),
                    ..Default::default()
                },
            )
            .map_err(map_store_err)?;
        let _ = state
            .switch
            .events_tx
            .send(WsEvent::SessionUpdated { session: updated });
    }
    let _ = state.switch.events_tx.send(WsEvent::WhiteboardListChanged {
        project_id: board.summary.project_id.clone(),
        session_id: board.summary.session_id.clone(),
    });
    Ok(Json(json!({ "whiteboard": board })))
}

pub async fn get_whiteboard(
    State(state): State<AppState>,
    AxumPath(board_id): AxumPath<String>,
) -> ApiResult<Value> {
    let board = state
        .switch
        .store
        .get_whiteboard(&board_id)
        .map_err(map_store_err)?;
    Ok(Json(json!({ "whiteboard": board })))
}

pub async fn patch_whiteboard(
    State(state): State<AppState>,
    AxumPath(board_id): AxumPath<String>,
    Json(body): Json<PatchWhiteboardRequest>,
) -> ApiResult<Value> {
    let existing = state
        .switch
        .store
        .get_whiteboard(&board_id)
        .map_err(map_store_err)?;
    let archived_at = body.archived.map(|arch| {
        if arch {
            Some(existing.summary.archived_at.unwrap_or_else(now_millis))
        } else {
            None
        }
    });
    let updated = state
        .switch
        .store
        .update_whiteboard_meta(
            &board_id,
            UpdateWhiteboardMetaParams {
                title: body.title,
                description: body.description,
                archived_at,
                actor_id: "user".into(),
            },
        )
        .map_err(map_store_err)?;
    let _ = state.switch.events_tx.send(WsEvent::WhiteboardListChanged {
        project_id: updated.summary.project_id.clone(),
        session_id: updated.summary.session_id.clone(),
    });
    let _ = state.switch.events_tx.send(WsEvent::WhiteboardUpdated {
        project_id: updated.summary.project_id.clone(),
        session_id: updated.summary.session_id.clone(),
        board: updated.clone(),
        actor_kind: WhiteboardAuthorKind::User,
        actor_id: "user".into(),
        changed_node_ids: Vec::new(),
        summary: "updated board details".into(),
    });
    Ok(Json(json!({ "whiteboard": updated })))
}

pub async fn delete_whiteboard(
    State(state): State<AppState>,
    AxumPath(board_id): AxumPath<String>,
) -> ApiResult<Value> {
    let summary = state
        .switch
        .store
        .delete_whiteboard(&board_id)
        .map_err(map_store_err)?;
    let _ = state.switch.events_tx.send(WsEvent::WhiteboardListChanged {
        project_id: summary.project_id.clone(),
        session_id: summary.session_id.clone(),
    });
    Ok(Json(json!({ "deleted": true, "board": summary })))
}

pub async fn mutate_whiteboard(
    State(state): State<AppState>,
    AxumPath(board_id): AxumPath<String>,
    Json(body): Json<MutateWhiteboardRequest>,
) -> ApiResult<Value> {
    let outcome = state
        .switch
        .store
        .mutate_whiteboard(
            &board_id,
            body.expected_revision,
            WhiteboardAuthorKind::User,
            "user",
            body.ops,
        )
        .map_err(map_store_err)?;
    if outcome.revision_entry.id != 0 {
        broadcast_whiteboard_update(
            &state,
            &outcome.board,
            WhiteboardAuthorKind::User,
            "user",
            &outcome.revision_entry.changed_node_ids,
            &outcome.revision_entry.summary,
        );
    }
    Ok(Json(json!({
        "whiteboard": outcome.board,
        "revision_entry": outcome.revision_entry,
        "added_node_ids": outcome.added_node_ids,
        "added_edge_ids": outcome.added_edge_ids,
    })))
}

pub async fn list_whiteboard_revisions(
    State(state): State<AppState>,
    AxumPath(board_id): AxumPath<String>,
    Query(q): Query<RevisionsQuery>,
) -> ApiResult<Value> {
    let revisions = state
        .switch
        .store
        .list_whiteboard_revisions(&board_id, q.limit.unwrap_or(50))
        .map_err(map_store_err)?;
    Ok(Json(json!({ "revisions": revisions })))
}

pub async fn restore_whiteboard(
    State(state): State<AppState>,
    AxumPath(board_id): AxumPath<String>,
    Json(body): Json<RestoreWhiteboardRequest>,
) -> ApiResult<Value> {
    let outcome = state
        .switch
        .store
        .restore_whiteboard_revision(&board_id, body.revision, WhiteboardAuthorKind::User, "user")
        .map_err(map_store_err)?;
    broadcast_whiteboard_update(
        &state,
        &outcome.board,
        WhiteboardAuthorKind::User,
        "user",
        &outcome.revision_entry.changed_node_ids,
        &outcome.revision_entry.summary,
    );
    Ok(Json(json!({
        "whiteboard": outcome.board,
        "revision_entry": outcome.revision_entry,
    })))
}

pub async fn export_whiteboard(
    State(state): State<AppState>,
    AxumPath(board_id): AxumPath<String>,
    Query(q): Query<ExportWhiteboardQuery>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let board = state
        .switch
        .store
        .get_whiteboard(&board_id)
        .map_err(map_store_err)?;
    let slug = sanitize_filename(&board.summary.title);
    let format = q.format.as_deref().unwrap_or("markdown");
    if format.eq_ignore_ascii_case("json") {
        let body = serde_json::to_string_pretty(&board)
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        return Ok((
            [
                (
                    header::CONTENT_TYPE,
                    "application/json; charset=utf-8".to_string(),
                ),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{slug}.json\""),
                ),
                (header::CACHE_CONTROL, "no-store".to_string()),
            ],
            body,
        )
            .into_response());
    }
    let markdown = export_whiteboard_markdown(&board);
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "text/markdown; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{slug}.md\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        markdown,
    )
        .into_response())
}

pub async fn promote_node_to_fact(
    State(state): State<AppState>,
    AxumPath((board_id, node_id)): AxumPath<(String, String)>,
    Json(body): Json<PromoteFactRequest>,
) -> ApiResult<Value> {
    let board = state
        .switch
        .store
        .get_whiteboard(&board_id)
        .map_err(map_store_err)?;
    let project_id = board.summary.project_id.as_deref().ok_or_else(|| {
        err_resp(
            StatusCode::BAD_REQUEST,
            "Only project whiteboards can promote cards to Project Memory.",
        )
    })?;
    let node = board
        .document
        .nodes
        .iter()
        .find(|n| n.id == node_id)
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, format!("whiteboard node {node_id}")))?;
    let summary = body
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| derive_fact_from_node(node));
    let category = body
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("architecture");
    let fact = state
        .switch
        .store
        .record_fact(project_id, category, &summary, "user")
        .map_err(map_store_err)?;
    let _ = state
        .switch
        .events_tx
        .send(WsEvent::MemoryFactUpdated { fact: fact.clone() });
    Ok(Json(json!({ "fact": fact })))
}

fn broadcast_whiteboard_update(
    state: &AppState,
    board: &WhiteboardDetail,
    actor_kind: WhiteboardAuthorKind,
    actor_id: &str,
    changed_node_ids: &[String],
    summary: &str,
) {
    let _ = state.switch.events_tx.send(WsEvent::WhiteboardUpdated {
        project_id: board.summary.project_id.clone(),
        session_id: board.summary.session_id.clone(),
        board: board.clone(),
        actor_kind,
        actor_id: actor_id.to_owned(),
        changed_node_ids: changed_node_ids.to_vec(),
        summary: summary.to_owned(),
    });
}

fn derive_fact_from_node(node: &mh_core::WhiteboardNode) -> String {
    let mut parts = vec![node.title.trim().to_string()];
    if !node.body.trim().is_empty() && node.kind != WhiteboardNodeKind::Mermaid {
        parts.push(node.body.trim().chars().take(240).collect());
    } else if !node.checklist.is_empty() {
        let items: Vec<String> = node
            .checklist
            .iter()
            .take(5)
            .map(|i| i.text.clone())
            .collect();
        parts.push(items.join("; "));
    } else if let Some(cref) = &node.code_ref {
        parts.push(format!("See {}", cref.path));
    }
    parts.join(": ").chars().take(320).collect()
}

fn sanitize_filename(title: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "whiteboard".into()
    } else {
        trimmed.to_owned()
    }
}
