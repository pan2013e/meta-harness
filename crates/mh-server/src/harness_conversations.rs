use std::collections::{BTreeMap, HashMap, HashSet};

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use mh_acp::{
    resume_profile_session, store_profile_session,
    supervisor::{
        HarnessConversationAction, list_profile_conversations, update_harness_conversations,
    },
};
use mh_core::AdapterConfig;
use mh_store::conversation_cleanup::ConversationRetention;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AppState,
    routes::{ApiResult, err_resp},
};

#[derive(Default, Deserialize)]
pub struct ListQuery {
    cursor: Option<String>,
    filter: Option<String>,
    #[serde(default)]
    show_external: bool,
}

#[derive(Clone, Serialize)]
struct Conversation {
    id: String,
    title: String,
    kind: String,
    session_id: Option<String>,
    chat_title: Option<String>,
    updated_at: Option<i64>,
    size: Option<u64>,
    error: Option<String>,
}

fn stored_error(error: mh_store::StoreError) -> (StatusCode, Json<Value>) {
    err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

async fn adapter(state: &AppState, id: &str) -> Result<AdapterConfig, (StatusCode, Json<Value>)> {
    state
        .switch
        .config
        .read()
        .await
        .adapters
        .get(id)
        .cloned()
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "Unknown harness."))
}

fn known(
    state: &AppState,
    id: &str,
    adapter: &AdapterConfig,
) -> Result<HashMap<String, Conversation>, mh_store::StoreError> {
    let profile = adapter.profile_dir.as_deref();
    let mut rows = HashMap::new();
    for link in state.switch.store.conversation_links(id)? {
        if let Some(id) = resume_profile_session(profile, &link.reference) {
            rows.entry(id.clone()).or_insert(Conversation {
                id,
                title: link.title.clone(),
                kind: if link.archived { "archived" } else { "active" }.into(),
                session_id: Some(link.session_id),
                chat_title: Some(link.title),
                updated_at: Some(link.updated_at),
                size: None,
                error: None,
            });
        }
    }
    for item in state.switch.store.conversation_cleanup_for_adapter(id)? {
        if let Some(id) = resume_profile_session(profile, &item.reference) {
            let kind = item.kind;
            let error = item.last_error;
            rows.entry(id.clone())
                .and_modify(|row| row.error.clone_from(&error))
                .or_insert(Conversation {
                    id,
                    title: if kind == "ephemeral" {
                        "One-off harness conversation"
                    } else {
                        "Orphaned harness conversation"
                    }
                    .into(),
                    kind,
                    session_id: None,
                    chat_title: None,
                    updated_at: None,
                    size: None,
                    error,
                });
        }
    }
    Ok(rows)
}

pub async fn summary(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    let config = adapter(&state, &id).await?;
    let known = known(&state, &id, &config).map_err(stored_error)?;
    let cleanable = known
        .values()
        .filter(|row| matches!(row.kind.as_str(), "orphan" | "ephemeral"))
        .count();
    Ok(Json(json!({"count": known.len(), "cleanable": cleanable})))
}

pub async fn list(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<ListQuery>,
) -> ApiResult<Value> {
    let activity = state.switch.supervisor.adapter_activity(&id).await;
    let _profile = activity.read_owned().await;
    let adapter = adapter(&state, &id).await?;
    let mut rows = known(&state, &id, &adapter).map_err(stored_error)?;
    let external = query.show_external && adapter.profile_dir.is_none();
    let mut next_cursor = None;
    let mut listing_error = None;
    match list_profile_conversations(&adapter, query.cursor.as_deref()).await {
        Ok(page) => {
            next_cursor = page["nextCursor"].as_str().map(str::to_owned);
            if let Some(native) = page["sessions"]
                .as_array()
                .or_else(|| page["data"].as_array())
            {
                for item in native {
                    let Some(key) = item["sessionId"].as_str().or_else(|| item["id"].as_str())
                    else {
                        continue;
                    };
                    let title = item["title"]
                        .as_str()
                        .or_else(|| item["name"].as_str())
                        .or_else(|| item["preview"].as_str());
                    let updated_at = item["updatedAt"]
                        .as_i64()
                        .map(|at| {
                            if at.unsigned_abs() < 10_000_000_000 {
                                at * 1000
                            } else {
                                at
                            }
                        })
                        .or_else(|| {
                            item["updatedAt"]
                                .as_str()
                                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                                .map(|at| at.timestamp_millis())
                        });
                    let size = item["size"].as_u64();
                    if let Some(row) = rows.get_mut(key) {
                        if let Some(title) = title {
                            row.title = title.to_owned();
                        }
                        row.updated_at = updated_at.or(row.updated_at);
                        row.size = size.or(row.size);
                    } else if external {
                        rows.insert(
                            key.to_owned(),
                            Conversation {
                                id: key.to_owned(),
                                title: title.unwrap_or("Harness conversation").into(),
                                kind: "external".into(),
                                session_id: None,
                                chat_title: None,
                                updated_at,
                                size,
                                error: None,
                            },
                        );
                    }
                }
            }
        }
        Err(error) => {
            if adapter.profile_dir.is_some()
                && crate::harness_jobs::has_saved_profile(
                    &state.switch.app_paths.data_dir,
                    &id,
                    adapter.profile_dir.as_deref(),
                )
            {
                let copy = adapter.clone();
                let aid = id.clone();
                if let Ok(Ok(native)) = tokio::task::spawn_blocking(move || {
                    mh_acp::native_import::scan(&aid, &copy, "")
                })
                .await
                {
                    for item in native {
                        if let Some(row) = rows.get_mut(&item.native_id) {
                            row.title = item.title;
                            row.updated_at = Some(item.updated_at);
                            row.size = Some(item.size_bytes);
                        }
                    }
                }
            }
            listing_error = Some(error.to_string());
        }
    }
    if let Some(profile) = adapter.profile_dir.as_deref().filter(|_| {
        crate::harness_jobs::has_saved_profile(
            &state.switch.app_paths.data_dir,
            &id,
            adapter.profile_dir.as_deref(),
        )
    }) {
        let ids = rows
            .values()
            .filter(|row| row.size.is_none())
            .map(|row| row.id.clone())
            .collect::<HashSet<_>>();
        if !ids.is_empty() {
            let profile = profile.to_owned();
            let adapter_id = id.clone();
            if let Ok(Ok(sizes)) = tokio::task::spawn_blocking(move || {
                let profile = mh_core::normalize_path(&profile)?;
                mh_acp::native_import::managed_transcript_sizes(&adapter_id, &profile, &ids)
            })
            .await
            {
                for (id, size) in sizes {
                    if let Some(row) = rows.get_mut(&id) {
                        row.size = Some(size);
                    }
                }
            }
        }
    }
    let mut counts = BTreeMap::<String, usize>::new();
    let mut total_size = 0u64;
    for row in rows.values() {
        *counts.entry(row.kind.clone()).or_default() += 1;
        total_size = total_size.saturating_add(row.size.unwrap_or_default());
    }
    let mut result = rows
        .into_values()
        .filter(|row| query.filter.as_deref().is_none_or(|kind| kind == row.kind))
        .collect::<Vec<_>>();
    result.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(Json(
        json!({"conversations":result, "counts":counts, "total_size":total_size, "next_cursor":next_cursor,
        "can_archive":adapter.quota_provider == "codex_local", "default_profile":adapter.profile_dir.is_none(), "listing_error":listing_error,
        "retention":state.switch.store.conversation_retention(&id).map_err(stored_error)?}),
    ))
}

pub async fn retention(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(retention): Json<ConversationRetention>,
) -> ApiResult<ConversationRetention> {
    adapter(&state, &id).await?;
    state
        .switch
        .store
        .save_conversation_retention(&id, retention)
        .map_err(stored_error)?;
    Ok(Json(retention))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Archive,
    Delete,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionRequest {
    action: Action,
    ids: Vec<String>,
}

pub async fn actions(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<ActionRequest>,
) -> ApiResult<Value> {
    if request.ids.is_empty() || request.ids.len() > 100 {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Select between 1 and 100 conversations.",
        ));
    }
    let _idle = state
        .switch
        .supervisor
        .adapter_activity(&id)
        .await
        .try_write_owned()
        .map_err(|_| {
            err_resp(
                StatusCode::CONFLICT,
                "Wait for active harness turns before managing conversations.",
            )
        })?;
    let adapter = adapter(&state, &id).await?;
    let known = known(&state, &id, &adapter).map_err(stored_error)?;
    let (action, verb) = match request.action {
        Action::Archive => (HarnessConversationAction::Archive, "archive"),
        Action::Delete => (HarnessConversationAction::Delete, "delete"),
    };
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    for conversation in request.ids.into_iter().filter(|id| seen.insert(id.clone())) {
        let reference = store_profile_session(adapter.profile_dir.as_deref(), &conversation);
        if !known.contains_key(&conversation) {
            results.push(json!({"id":conversation,"status":"protected"}));
        } else if state
            .switch
            .supervisor
            .conversation_is_loaded(&id, &reference)
            .await
        {
            results.push(json!({"id":conversation,"status":"busy"}));
        } else if update_harness_conversations(&adapter, action, std::slice::from_ref(&reference))
            .await
        {
            if matches!(action, HarnessConversationAction::Delete) {
                state
                    .switch
                    .store
                    .record_deleted_conversation(&id, &reference)
                    .map_err(stored_error)?;
            }
            results.push(json!({"id":conversation,"status":"done"}));
        } else {
            let row = &known[&conversation];
            let kind = if row.session_id.is_some() {
                "chat"
            } else {
                row.kind.as_str()
            };
            state
                .switch
                .store
                .enqueue_conversation_cleanup(
                    &id,
                    &reference,
                    kind,
                    verb,
                    chrono::Utc::now().timestamp_millis() + 60_000,
                )
                .map_err(stored_error)?;
            results.push(json!({"id":conversation,"status":"queued"}));
        }
    }
    Ok(Json(json!({"results":results})))
}
