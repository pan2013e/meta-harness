use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use mh_core::{MessageKind, ProjectKind, Session};
use serde::{Deserialize, Serialize};

use crate::{
    AppState,
    routes::{ApiResult, err_resp, visible_projects},
};

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum RequestKind {
    Question,
    Permission,
    Dispatch,
    Handoff,
}

#[derive(Serialize)]
struct MessageTarget {
    id: String,
    seq: i64,
}

fn handoff_id(chain: &mh_switch::router::ChainState) -> String {
    format!("{}:{}", chain.chain_id, chain.hops_used)
}

#[derive(Serialize)]
struct Request {
    id: String,
    kind: RequestKind,
    title: String,
    actor: Option<String>,
    created_at: i64,
    message: Option<MessageTarget>,
    read: bool,
    snoozed_until: Option<i64>,
}

#[derive(Serialize)]
struct Chat {
    session_id: String,
    title: String,
    project_id: Option<String>,
    project_name: String,
    parent: Option<(String, String)>,
    requests: Vec<Request>,
    active: bool,
    failed_check: bool,
    recovery: Option<MessageTarget>,
    latest_message_seq: i64,
    updated_at: i64,
}

#[derive(Serialize)]
pub(crate) struct Inbox {
    chats: Vec<Chat>,
    unavailable_projects: Vec<ProjectName>,
}

#[derive(Serialize)]
struct ProjectName {
    id: String,
    name: String,
}

fn storage_error(error: mh_store::StoreError) -> (StatusCode, Json<serde_json::Value>) {
    err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

async fn requests(
    state: &AppState,
    session: &Session,
) -> Result<Vec<Request>, mh_store::StoreError> {
    let store = &state.switch.store;
    let live = state.switch.list_pending_permissions(&session.id).await;
    let permission_ids: Vec<_> = live.iter().map(|entry| entry.request_id.as_str()).collect();
    let mut rows = store.inbox_cards(&session.id, &permission_ids)?;
    state
        .switch
        .mark_inactive_questions(&session.id, &mut rows)
        .await;
    let mut cards = rows
        .into_iter()
        .filter_map(|row| {
            let (kind, id) = match row.kind {
                MessageKind::PermissionCard => {
                    let id = row.metadata["request_id"].as_str()?;
                    (RequestKind::Permission, id)
                }
                MessageKind::UserQuestion if row.metadata["question_state"] == "pending" => {
                    (RequestKind::Question, row.id.as_str())
                }
                MessageKind::DispatchCard => {
                    (RequestKind::Dispatch, row.metadata["dispatch_id"].as_str()?)
                }
                _ => return None,
            };
            Some(Request {
                id: id.to_owned(),
                kind,
                title: row.content.chars().take(240).collect(),
                actor: Some(row.sender_id),
                created_at: row.created_at,
                message: Some(MessageTarget {
                    id: row.id,
                    seq: row.seq,
                }),
                read: false,
                snoozed_until: None,
            })
        })
        .collect::<Vec<_>>();

    if let Some(runtime) = state.switch.get_runtime(&session.id).await {
        for chain in runtime
            .chains
            .lock()
            .await
            .values()
            .filter(|chain| chain.has_paused_work())
        {
            cards.push(Request {
                id: handoff_id(chain),
                kind: RequestKind::Handoff,
                title: "Continue paused agent work".into(),
                actor: None,
                created_at: session.updated_at,
                message: chain
                    .paused_handoff()
                    .map(|(id, seq)| MessageTarget { id, seq }),
                read: false,
                snoozed_until: None,
            });
        }
    }
    let marks = store.inbox_marks(&session.id)?;
    let now = chrono::Utc::now().timestamp_millis();
    for card in &mut cards {
        if let Some((read, snoozed_until)) = marks.get(&card.id) {
            card.read = *read;
            card.snoozed_until = snoozed_until.filter(|until| *until > now);
        }
    }
    cards.sort_unstable_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    Ok(cards)
}

pub(crate) async fn list(State(state): State<AppState>) -> ApiResult<Inbox> {
    let projects = visible_projects(&state, true)?;
    let projects: HashMap<_, _> = projects
        .iter()
        .map(|project| (&project.id, project))
        .collect();
    let store = &state.switch.store;
    let sessions = store.list_all_sessions(false).map_err(storage_error)?;
    let sessions_by_id: HashMap<_, _> = sessions
        .iter()
        .map(|session| (&session.id, session))
        .collect();
    let mut unavailable_projects = HashMap::new();
    let mut chats = Vec::new();
    for session in &sessions {
        let project = match session.project_id.as_ref() {
            Some(id) => match projects.get(id) {
                Some(project)
                    if project.kind == ProjectKind::Local
                        && !std::path::Path::new(&project.root_path).is_dir() =>
                {
                    unavailable_projects
                        .entry(id.clone())
                        .or_insert_with(|| ProjectName {
                            id: id.clone(),
                            name: project.name.clone(),
                        });
                    continue;
                }
                Some(project) => Some(*project),
                None => continue,
            },
            None => None,
        };
        let parent = session
            .side_chat_parent_id
            .as_ref()
            .and_then(|id| sessions_by_id.get(id))
            .map(|parent| (parent.id.clone(), parent.title.clone()));
        if session.side_chat_parent_id.is_some() && parent.is_none() {
            continue;
        }
        let requests = requests(&state, session).await.map_err(storage_error)?;
        let recovery = store
            .inbox_recovery(&session.id)
            .map_err(storage_error)?
            .map(|(id, seq)| MessageTarget { id, seq });
        if project.is_some_and(|project| !project.in_recents)
            && requests.is_empty()
            && recovery.is_none()
        {
            continue;
        }
        let activity = state
            .switch
            .session_activity(session)
            .await
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        chats.push(Chat {
            session_id: session.id.clone(),
            title: session.title.clone(),
            project_id: session.project_id.clone(),
            project_name: project
                .map_or("Quick Sessions", |project| project.name.as_str())
                .into(),
            parent,
            requests,
            active: activity.active_turn_count != 0,
            failed_check: session
                .last_check_status
                .as_ref()
                .is_some_and(|check| check.status == mh_core::GitCheckOutcome::Failed),
            recovery,
            latest_message_seq: activity.latest_msg_seq,
            updated_at: session.updated_at,
        });
    }
    Ok(Json(Inbox {
        chats,
        unavailable_projects: unavailable_projects.into_values().collect(),
    }))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Mark {
    Read,
    Snooze { minutes: u32 },
    ClearSnooze,
}

pub(crate) async fn mark(
    State(state): State<AppState>,
    Path((session_id, request_id)): Path<(String, String)>,
    Json(mark): Json<Mark>,
) -> ApiResult<serde_json::Value> {
    let store = &state.switch.store;
    let session = store.get_session(&session_id).map_err(storage_error)?;
    let projects = visible_projects(&state, true)?;
    if session.archived_at.is_some()
        || session
            .project_id
            .as_ref()
            .is_some_and(|id| !projects.iter().any(|project| &project.id == id))
        || !requests(&state, &session)
            .await
            .map_err(storage_error)?
            .iter()
            .any(|item| item.id == request_id)
    {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "This request is no longer open.",
        ));
    }
    let update = match mark {
        Mark::Read => mh_store::InboxMark::Read,
        Mark::Snooze { minutes } if matches!(minutes, 60 | 240 | 1440) => {
            mh_store::InboxMark::Snooze(Some(
                chrono::Utc::now().timestamp_millis() + i64::from(minutes) * 60_000,
            ))
        }
        Mark::Snooze { .. } => {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Choose a supported snooze duration.",
            ));
        }
        Mark::ClearSnooze => mh_store::InboxMark::Snooze(None),
    };
    store
        .mark_inbox_request(&session_id, &request_id, update)
        .map_err(storage_error)?;
    let mut hop = None;
    if let Some(runtime) = state.switch.get_runtime(&session_id).await
        && let Some(chain) = runtime
            .chains
            .lock()
            .await
            .values()
            .find(|chain| chain.has_paused_work() && handoff_id(chain) == request_id)
    {
        hop = Some(serde_json::json!({
            "chain_id": chain.chain_id, "hops_used": chain.hops_used, "max_hops": chain.max_hops,
            "handoff": chain.paused_handoff(), "pending_targets": chain.paused_request_targets(),
        }));
    }
    Ok(Json(serde_json::json!({ "updated": true, "hop": hop })))
}
