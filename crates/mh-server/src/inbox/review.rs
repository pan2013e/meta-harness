use std::path::Path;

use axum::{
    Extension, Json,
    extract::{Path as RoutePath, State},
    http::StatusCode,
};
use mh_acp::worktree::{clean_worktree_head, compute_numstat_between, worktree_contains_commit};
use mh_core::{GitCheckOutcome, IsolationMode, Session};
use serde::{Deserialize, Serialize};

use super::{RouteError, blocking_error, load_session, storage_error};
use crate::{
    AppState,
    routes::{ApiResult, err_resp, map_switch_err},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Revision {
    pub base: String,
    pub head: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewState {
    Working,
    Checking,
    Unverified,
    Failed,
    Ready,
    Reviewed,
    Applied,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Review {
    pub state: ReviewState,
    pub revision: Option<Revision>,
    pub check_configured: bool,
    pub changed_since_review: bool,
}

pub(crate) async fn review(
    state: &AppState,
    session: &Session,
) -> Result<Option<Review>, RouteError> {
    if session.archived_at.is_some()
        || session.isolation_mode != IsolationMode::WorktreePerMember
        || session.side_chat_parent_id.is_some()
    {
        return Ok(None);
    }
    let (Some(path), Some(base)) = (
        session.integration_wt_path.as_deref(),
        session.base_commit_sha.as_deref(),
    ) else {
        return Ok(None);
    };
    // Inspect existing worktrees without rehydrating them during Inbox refresh.
    let path = Path::new(path);
    if !tokio::fs::try_exists(path).await.unwrap_or(false) {
        return Ok(None);
    }
    let repo = state
        .switch
        .resolve_session_repo_root(session)
        .map_err(map_switch_err)?;
    mh_acp::worktree::verify_managed_checkout(&repo, path)
        .await
        .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
    let store = state.switch.store.clone();
    let session_for_store = session.clone();
    let (progress, command_sha256) = tokio::task::spawn_blocking(move || {
        let progress = store.inbox_progress(&session_for_store.id)?;
        let command = match session_for_store.check_command_override {
            Some(command) => Some(command),
            None => session_for_store
                .project_id
                .as_deref()
                .map(|id| store.get_project(id).map(|project| project.check_command))
                .transpose()?
                .flatten(),
        };
        Ok::<_, mh_store::StoreError>((
            progress,
            command
                .filter(|command| !command.trim().is_empty())
                .map(|command| {
                    hex::encode(ring::digest::digest(
                        &ring::digest::SHA256,
                        command.as_bytes(),
                    ))
                }),
        ))
    })
    .await
    .map_err(blocking_error)?
    .map_err(storage_error)?;

    let check_configured = command_sha256.is_some();
    let mut working = state.switch.has_open_workspace_shell(&session.id);
    if let Some(runtime) = state.switch.get_runtime(&session.id).await {
        working |= runtime.active_turn_count().await > 0
            || runtime
                .chains
                .lock()
                .await
                .values()
                .any(|chain| chain.has_pending_turns());
    }
    let mut details = Review {
        state: ReviewState::Working,
        revision: None,
        check_configured,
        changed_since_review: false,
    };
    if working {
        return Ok(Some(details));
    }
    let head = match clean_worktree_head(path).await {
        Ok(head) => head,
        Err(_) => {
            details.state = ReviewState::Unverified;
            return Ok(Some(details));
        }
    };
    if head == base
        || compute_numstat_between(path, base, &head)
            .await
            .0
            .files_changed
            == 0
    {
        return Ok(None);
    }
    let reviewed = progress.reviewed_base.as_deref() == Some(base)
        && progress.reviewed_head.as_deref() == Some(head.as_str());
    details.changed_since_review = progress.reviewed_head.is_some() && !reviewed;
    let check = session
        .last_check_status
        .as_ref()
        .filter(|check| check.commit_sha == head && check.command_sha256 == command_sha256);
    details.state = if !check_configured
        || check.is_some_and(|check| check.status == GitCheckOutcome::Passed)
    {
        if reviewed && progress.applied_as_patch {
            ReviewState::Applied
        } else if reviewed {
            ReviewState::Reviewed
        } else {
            ReviewState::Ready
        }
    } else {
        match check.map(|check| check.status) {
            Some(GitCheckOutcome::Failed) => ReviewState::Failed,
            Some(GitCheckOutcome::Running) => ReviewState::Checking,
            _ => ReviewState::Unverified,
        }
    };
    details.revision = Some(Revision {
        base: base.to_owned(),
        head,
    });
    Ok(Some(details))
}

pub(crate) async fn ensure_revision(
    state: &AppState,
    session: &Session,
    expected: &Revision,
) -> Result<(), RouteError> {
    let Some(path) = session.integration_wt_path.as_deref().map(Path::new) else {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "The integration checkout is unavailable.",
        ));
    };
    let current = state
        .switch
        .resolve_session_repo_root(session)
        .map_err(map_switch_err)?;
    if session.base_commit_sha.as_deref() == Some(expected.base.as_str())
        && mh_acp::worktree::verify_managed_checkout(&current, path)
            .await
            .is_ok()
        && clean_worktree_head(path)
            .await
            .is_ok_and(|head| head == expected.head)
    {
        return Ok(());
    }
    Err(err_resp(
        StatusCode::CONFLICT,
        "The review changed. Refresh to see the current diff.",
    ))
}

pub(crate) async fn mark_reviewed(
    State(state): State<AppState>,
    Extension(cache): Extension<super::review_cache::ReviewCache>,
    RoutePath(id): RoutePath<String>,
    Json(expected): Json<Revision>,
) -> ApiResult<Review> {
    let rt = state.switch.runtime(&id).await.map_err(map_switch_err)?;
    let _lifecycle = rt.lifecycle_lock.lock().await;
    let _checkout = rt.integration_checkout.try_read().map_err(|_| {
        err_resp(
            StatusCode::CONFLICT,
            "The integration checkout is in use. Refresh the review.",
        )
    })?;
    let _merge = rt.git_merge_lock.try_lock().map_err(|_| {
        err_resp(
            StatusCode::CONFLICT,
            "Integration is in progress. Refresh the review.",
        )
    })?;
    let session = load_session(&state, &id).await?;
    let Some(mut current) = review(&state, &session).await?.filter(|current| {
        matches!(current.state, ReviewState::Ready | ReviewState::Reviewed)
            && current.revision.as_ref() == Some(&expected)
    }) else {
        return Err(err_resp(
            StatusCode::CONFLICT,
            "The review changed. Refresh and check the current diff.",
        ));
    };
    let store = state.switch.store.clone();
    let session_id = id.clone();
    tokio::task::spawn_blocking(move || {
        store.record_inbox_review(&session_id, &expected.base, &expected.head, false)
    })
    .await
    .map_err(blocking_error)?
    .map_err(storage_error)?;
    current.state = ReviewState::Reviewed;
    cache.invalidate(&id);
    state.switch.publish_session_activity(&id).await;
    Ok(Json(current))
}

pub(crate) async fn recovery_is_resolved(
    state: &AppState,
    session: &Session,
    message: &mh_core::ChatMessage,
) -> bool {
    let metadata = &message.metadata;
    let Some(commit) = metadata
        .get("executor_conflict_resolution")
        .or_else(|| metadata.get("conflict_resolution"))
        .and_then(|conflict| conflict["member_commit"].as_str())
        .filter(|sha| {
            matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    else {
        return false;
    };
    let Some(path) = session.integration_wt_path.as_deref().map(Path::new) else {
        return false;
    };
    let Ok(repo) = state.switch.resolve_session_repo_root(session) else {
        return false;
    };
    mh_acp::worktree::verify_managed_checkout(&repo, path)
        .await
        .is_ok()
        && worktree_contains_commit(path, commit)
            .await
            .unwrap_or(false)
}
