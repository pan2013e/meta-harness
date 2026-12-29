use std::collections::{HashMap, HashSet};

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use futures_util::{StreamExt, stream};
use mh_core::{MessageKind, Project, ProjectKind, Session};
use serde::{Deserialize, Serialize};

use crate::{
    AppState,
    routes::{ApiResult, err_resp, visible_projects},
};

mod recap;
pub(crate) mod review;
pub(crate) mod review_cache;
pub(crate) use recap::{dismiss, recap, seen, summarize};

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
    format!("{}:{}", chain.request.id, chain.request.budget.hops_used)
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
    /// The key `POST /api/inbox/{session}/dismiss` accepts for this follow-up.
    #[serde(skip_serializing_if = "Option::is_none")]
    follow_up: Option<String>,
    recovery: Option<MessageTarget>,
    turn_recovery: Option<MessageTarget>,
    result_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<review::Review>,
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

const RECENT_RESULTS_LIMIT: usize = 10;
const RECENT_RESULTS_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

type RouteError = (StatusCode, Json<serde_json::Value>);

fn blocking_error(error: tokio::task::JoinError) -> RouteError {
    err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

#[derive(Default)]
struct LiveRequests {
    permission_ids: Vec<String>,
    question_ids: HashSet<String>,
    handoffs: Vec<Request>,
    active: bool,
}

async fn live_requests(state: &AppState, session_id: &str) -> LiveRequests {
    let Some(runtime) = state.switch.get_runtime(session_id).await else {
        return LiveRequests::default();
    };
    let active = runtime.active_turn_count().await > 0;
    let permission_ids = runtime
        .pending_permissions
        .lock()
        .await
        .keys()
        .cloned()
        .collect();
    let question_ids = runtime.pending_question_ids().await;
    let handoffs = runtime
        .chains
        .lock()
        .await
        .values()
        .filter(|chain| chain.has_paused_work())
        .map(|chain| Request {
            id: handoff_id(chain),
            kind: RequestKind::Handoff,
            title: "Continue paused agent work".into(),
            actor: None,
            created_at: chain.paused_handoff_created_at().unwrap_or_default(),
            message: chain
                .paused_handoff()
                .map(|(id, seq)| MessageTarget { id, seq }),
            read: false,
            snoozed_until: None,
        })
        .collect();
    LiveRequests {
        permission_ids,
        question_ids,
        handoffs,
        active,
    }
}

fn load_requests(
    store: &mh_store::Store,
    session_id: &str,
    live: LiveRequests,
    has_dispatch: bool,
) -> Result<Vec<Request>, mh_store::StoreError> {
    let should_load_cards =
        has_dispatch || !live.permission_ids.is_empty() || !live.question_ids.is_empty();
    let mut requests = live.handoffs;
    if should_load_cards {
        let permission_ids: Vec<_> = live.permission_ids.iter().map(String::as_str).collect();
        let rows = store.inbox_cards(session_id, &permission_ids)?;
        let cards = rows
            .into_iter()
            .filter_map(|row| {
                let (kind, id) = match row.kind {
                    MessageKind::PermissionCard => {
                        let id = row.metadata["request_id"].as_str()?;
                        (RequestKind::Permission, id)
                    }
                    MessageKind::UserQuestion if live.question_ids.contains(&row.id) => {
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
        requests.extend(cards);
    }
    if !requests.is_empty() {
        let marks = store.inbox_marks(session_id)?;
        let now = chrono::Utc::now().timestamp_millis();
        for request in &mut requests {
            if let Some((read, snoozed_until)) = marks.get(&request.id) {
                request.read = *read;
                request.snoozed_until = snoozed_until.filter(|until| *until > now);
            }
        }
        requests.sort_unstable_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    }
    Ok(requests)
}

struct InboxCatalog {
    projects: HashMap<String, Project>,
    unavailable_projects: Vec<ProjectName>,
    sessions: Vec<Session>,
    recoveries: HashMap<String, (String, i64)>,
    turn_recoveries: HashMap<String, (String, i64)>,
    result_times: HashMap<String, i64>,
    dispatch_sessions: HashSet<String>,
    recent_reviews: HashSet<String>,
}

impl InboxCatalog {
    fn load(state: &AppState) -> Result<Self, RouteError> {
        let mut projects = HashMap::new();
        let mut unavailable_projects = Vec::new();
        for project in visible_projects(state, true)? {
            if project.kind == ProjectKind::Local
                && !std::path::Path::new(&project.root_path).is_dir()
            {
                unavailable_projects.push(ProjectName {
                    id: project.id,
                    name: project.name,
                });
            } else {
                projects.insert(project.id.clone(), project);
            }
        }
        unavailable_projects.sort_unstable_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        let store = &state.switch.store;
        Ok(Self {
            projects,
            unavailable_projects,
            sessions: store.list_all_sessions(false).map_err(storage_error)?,
            recoveries: store.inbox_recoveries().map_err(storage_error)?,
            turn_recoveries: store.pending_turn_recovery().map_err(storage_error)?,
            result_times: store
                .inbox_recent_results(
                    chrono::Utc::now().timestamp_millis() - RECENT_RESULTS_WINDOW_MS,
                )
                .map_err(storage_error)?,
            dispatch_sessions: store.inbox_dispatch_sessions().map_err(storage_error)?,
            recent_reviews: store
                .inbox_recent_review_sessions(
                    chrono::Utc::now().timestamp_millis() - RECENT_RESULTS_WINDOW_MS,
                )
                .map_err(storage_error)?,
        })
    }

    fn finish(
        mut self,
        store: &mh_store::Store,
        mut live: HashMap<String, LiveRequests>,
    ) -> Result<Inbox, mh_store::StoreError> {
        let parents: HashMap<_, _> = self
            .sessions
            .iter()
            .map(|session| (&session.id, &session.title))
            .collect();
        let mut chats = Vec::new();
        let mut results = Vec::new();
        for session in &self.sessions {
            let Some(runtime) = live.remove(&session.id) else {
                continue;
            };
            let project = session
                .project_id
                .as_ref()
                .and_then(|id| self.projects.get(id));
            let parent = session
                .side_chat_parent_id
                .as_ref()
                .and_then(|id| parents.get(id).map(|title| (id.clone(), (*title).clone())));
            if session.side_chat_parent_id.is_some() && parent.is_none() {
                continue;
            }
            let active = runtime.active;
            let requests = load_requests(
                store,
                &session.id,
                runtime,
                self.dispatch_sessions.contains(&session.id),
            )?;
            let recovery = self
                .recoveries
                .remove(&session.id)
                .map(|(id, seq)| MessageTarget { id, seq });
            let turn_recovery = self
                .turn_recoveries
                .remove(&session.id)
                .map(|(id, seq)| MessageTarget { id, seq });
            let mut check_key = session
                .last_check_status
                .as_ref()
                .filter(|check| check.status == mh_core::GitCheckOutcome::Failed)
                .map(|check| format!("check:{}", check.commit_sha));
            if let Some(key) = &check_key
                && store.inbox_follow_up_dismissed(&session.id, key)?
            {
                check_key = None;
            }
            let failed_check = check_key.is_some();
            let follow_up = recovery
                .as_ref()
                .map(|target| target.id.clone())
                .or(check_key);
            if project.is_some_and(|project| !project.in_recents)
                && requests.is_empty()
                && recovery.is_none()
                && turn_recovery.is_none()
            {
                continue;
            }
            let needs_attention = !requests.is_empty()
                || recovery.is_some()
                || turn_recovery.is_some()
                || failed_check
                || active;
            let result_at = self.result_times.remove(&session.id);
            if !needs_attention && result_at.is_none() {
                continue;
            }
            let chat = Chat {
                session_id: session.id.clone(),
                title: session.title.clone(),
                project_id: session.project_id.clone(),
                project_name: project
                    .map_or("Quick Sessions", |project| project.name.as_str())
                    .to_owned(),
                parent,
                requests,
                active,
                failed_check,
                follow_up,
                recovery,
                turn_recovery,
                result_at,
                review: None,
            };
            if needs_attention {
                chats.push(chat);
            } else {
                results.push(chat);
            }
        }
        results.sort_unstable_by(|a, b| {
            b.result_at
                .cmp(&a.result_at)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        chats.extend(results.into_iter().take(RECENT_RESULTS_LIMIT));
        Ok(Inbox {
            chats,
            unavailable_projects: self.unavailable_projects,
        })
    }
}

#[derive(Default, Deserialize)]
pub(crate) struct InboxQuery {
    #[serde(default)]
    details: bool,
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(cache): Extension<review_cache::ReviewCache>,
    Query(query): Query<InboxQuery>,
) -> ApiResult<Inbox> {
    let catalog_state = state.clone();
    let catalog = tokio::task::spawn_blocking(move || InboxCatalog::load(&catalog_state))
        .await
        .map_err(blocking_error)??;
    let mut live = HashMap::new();
    for session in &catalog.sessions {
        if session
            .project_id
            .as_ref()
            .is_none_or(|id| catalog.projects.contains_key(id))
        {
            live.insert(session.id.clone(), live_requests(&state, &session.id).await);
        }
    }
    // The closed Inbox only needs request counts. Inspect Git worktrees on demand.
    let candidates = if query.details {
        catalog
            .sessions
            .iter()
            .filter_map(|session| {
                let project = match &session.project_id {
                    Some(id) => Some(catalog.projects.get(id)?.clone()),
                    None => None,
                };
                if project.as_ref().is_some_and(|project| !project.in_recents)
                    || session.integration_wt_path.is_none()
                    || session.side_chat_parent_id.is_some()
                    || (!catalog.recent_reviews.contains(&session.id)
                        && !catalog.recoveries.contains_key(&session.id))
                {
                    return None;
                }
                Some((
                    session.clone(),
                    project,
                    catalog.recent_reviews.contains(&session.id),
                ))
            })
            .collect()
    } else {
        Vec::new()
    };
    let store = state.switch.store.clone();
    let mut inbox = tokio::task::spawn_blocking(move || catalog.finish(&store, live))
        .await
        .map_err(blocking_error)?
        .map_err(storage_error)?;
    if query.details {
        let mut existing: HashMap<_, _> = inbox
            .chats
            .drain(..)
            .map(|chat| (chat.session_id.clone(), chat))
            .collect();
        let inspect = candidates
            .into_iter()
            .filter_map(|(session, project, recent)| {
                if existing.get(&session.id).is_some_and(|chat| chat.active) {
                    return None;
                }
                let chat = existing.remove(&session.id);
                let state = &state;
                let cache = &cache;
                Some(async move { review_chat(state, cache, session, project, recent, chat).await })
            })
            .collect::<Vec<_>>();
        let mut inspected = stream::iter(inspect).buffered(4);
        while let Some(chat) = inspected.next().await.flatten() {
            inbox.chats.push(chat);
        }
        inbox.chats.extend(existing.into_values());
    }
    Ok(Json(inbox))
}

pub(crate) async fn open_push_requests(
    state: &AppState,
) -> Result<Vec<(String, String)>, RouteError> {
    let Json(inbox) = list(
        State(state.clone()),
        Extension(review_cache::ReviewCache::default()),
        Query(InboxQuery::default()),
    )
    .await?;
    Ok(inbox
        .chats
        .into_iter()
        .flat_map(|chat| {
            chat.requests
                .into_iter()
                .map(move |request| (chat.session_id.clone(), request.id))
        })
        .collect())
}

pub(crate) async fn load_session(state: &AppState, id: &str) -> Result<Session, RouteError> {
    let state = state.clone();
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || {
        let session = state
            .switch
            .store
            .get_session(&id)
            .map_err(|error| err_resp(StatusCode::NOT_FOUND, error.to_string()))?;
        if session.project_id.as_ref().is_some_and(|id| {
            !visible_projects(&state, true)
                .is_ok_and(|projects| projects.iter().any(|project| &project.id == id))
        }) {
            return Err(err_resp(StatusCode::NOT_FOUND, "Chat unavailable."));
        }
        Ok(session)
    })
    .await
    .map_err(blocking_error)?
}

pub(crate) async fn push_request_target(
    state: &AppState,
    session: &str,
    request: &str,
) -> Option<Option<(String, i64)>> {
    let live = live_requests(state, session).await;
    let store = state.switch.store.clone();
    let (session, request) = (session.to_owned(), request.to_owned());
    tokio::task::spawn_blocking(move || {
        let row = load_requests(&store, &session, live, true)
            .ok()?
            .into_iter()
            .find(|row| row.id == request)?;
        Some(row.message.map(|pointer| (pointer.id, pointer.seq)))
    })
    .await
    .ok()
    .flatten()
}

async fn review_chat(
    state: &AppState,
    cache: &review_cache::ReviewCache,
    session: Session,
    project: Option<Project>,
    recent: bool,
    existing: Option<Chat>,
) -> Option<Chat> {
    use review::ReviewState;
    let mut review = if recent {
        cache.get(state, &session).await
    } else {
        None
    };
    if let Some(revision) = review
        .as_ref()
        .filter(|report| matches!(report.state, ReviewState::Failed | ReviewState::Ready))
        .and_then(|report| report.revision.as_ref())
    {
        let prefix = if review
            .as_ref()
            .is_some_and(|report| report.state == ReviewState::Ready)
        {
            "review"
        } else {
            "check"
        };
        let key = format!("{prefix}:{}", revision.head);
        let store = state.switch.store.clone();
        let id = session.id.clone();
        if tokio::task::spawn_blocking(move || store.inbox_follow_up_dismissed(&id, &key))
            .await
            .is_ok_and(|dismissed| dismissed.unwrap_or(false))
        {
            review = None;
        }
    }
    let mut chat = if let Some(chat) = existing {
        chat
    } else {
        if !review.as_ref().is_some_and(|report| {
            matches!(
                report.state,
                ReviewState::Ready
                    | ReviewState::Failed
                    | ReviewState::Unverified
                    | ReviewState::Checking
            )
        }) {
            return None;
        }
        Chat {
            session_id: session.id.clone(),
            title: session.title.clone(),
            project_id: session.project_id.clone(),
            project_name: project
                .map_or_else(|| "Quick Sessions".to_owned(), |project| project.name),
            parent: None,
            requests: Vec::new(),
            active: false,
            failed_check: false,
            follow_up: None,
            recovery: None,
            turn_recovery: None,
            result_at: None,
            review: None,
        }
    };
    if let Some(pointer) = &chat.recovery {
        let store = state.switch.store.clone();
        let id = pointer.id.clone();
        if let Ok(Ok(message)) = tokio::task::spawn_blocking(move || store.get_message(&id)).await
            && review::recovery_is_resolved(state, &session, &message).await
        {
            chat.recovery = None;
        }
    }
    chat.review = review;
    Some(chat)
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
    let live = live_requests(&state, &session_id).await;
    let write_state = state.clone();
    let session = session_id.clone();
    let request = request_id.clone();
    tokio::task::spawn_blocking(move || {
        let store = &write_state.switch.store;
        let session = store.get_session(&session).map_err(storage_error)?;
        let projects = visible_projects(&write_state, true)?;
        if session.archived_at.is_some()
            || session
                .project_id
                .as_ref()
                .is_some_and(|id| !projects.iter().any(|project| &project.id == id))
            || !load_requests(store, &session.id, live, true)
                .map_err(storage_error)?
                .iter()
                .any(|item| item.id == request)
        {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "This request is no longer open.",
            ));
        }
        store
            .mark_inbox_request(&session.id, &request, update)
            .map_err(storage_error)
    })
    .await
    .map_err(blocking_error)??;
    state.switch.publish_session_activity(&session_id).await;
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
            "chain_id": chain.request.id, "hops_used": chain.request.budget.hops_used, "max_hops": chain.request.budget.max_hops,
            "handoff": chain.paused_handoff(), "pending_targets": chain.paused_request_targets(),
        }));
    }
    Ok(Json(serde_json::json!({ "updated": true, "hop": hop })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_caps_completed_chats_without_hiding_active_chats() {
        let store = mh_store::Store::open_in_memory().unwrap();
        let mut sessions = Vec::new();
        let mut live = HashMap::new();
        let mut result_times = HashMap::new();
        for index in 0..13 {
            let session = store
                .create_session(mh_store::CreateSessionParams {
                    id: None,
                    project_id: None,
                    title: format!("Chat {index}"),
                    base_branch: None,
                    base_commit_sha: None,
                    integration_branch: None,
                    integration_wt_path: None,
                    isolation_mode: mh_core::IsolationMode::SharedCwd,
                    orchestrator_member: None,
                    confirm_before_dispatch: false,
                    max_hops: 6,
                    permission_policy: mh_core::PermissionPolicy::RequireApproval,
                })
                .unwrap();
            live.insert(
                session.id.clone(),
                LiveRequests {
                    active: index == 0,
                    ..Default::default()
                },
            );
            if index < 12 {
                result_times.insert(session.id.clone(), index);
            }
            sessions.push(session);
        }
        let inbox = InboxCatalog {
            projects: HashMap::new(),
            unavailable_projects: Vec::new(),
            sessions,
            recoveries: HashMap::new(),
            turn_recoveries: HashMap::new(),
            result_times,
            dispatch_sessions: HashSet::new(),
            recent_reviews: HashSet::new(),
        }
        .finish(&store, live)
        .unwrap();
        assert_eq!(inbox.chats.len(), 11);
        assert!(inbox.chats[0].active);
        assert_eq!(inbox.chats[1].title, "Chat 11");
        assert_eq!(inbox.chats[10].title, "Chat 2");
    }
}
