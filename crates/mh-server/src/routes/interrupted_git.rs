use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use mh_acp::worktree::{
    integration_worktree_path, member_worktree_path, verify_managed_checkout,
    worker_git::{
        InterruptedGitStage, interrupted_stages, recover_interrupted_branch,
        save_interrupted_branch,
    },
};
use mh_core::{IsolationMode, Session, WsEvent};
use mh_switch::SwitchError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

use super::{
    ApiResult, close_session_processes, err_resp, map_switch_err, reserve_worktree_cleanup,
};
use crate::AppState;

type RouteError = (StatusCode, Json<Value>);

#[derive(Serialize)]
pub struct Entry {
    #[serde(flatten)]
    stage: InterruptedGitStage,
    member: Option<String>,
    started_at: Option<i64>,
    message: Option<MessagePointer>,
}

#[derive(Serialize)]
struct MessagePointer {
    id: String,
    seq: i64,
}

fn managed_paths(
    state: &AppState,
    session: &Session,
) -> Result<(PathBuf, Vec<PathBuf>), RouteError> {
    let repo = state
        .switch
        .resolve_session_repo_root(session)
        .map_err(map_switch_err)?;
    if mh_acp::ssh_worktrees::is_remote(&repo)
        || session.isolation_mode != IsolationMode::WorktreePerMember
        || session.side_chat_parent_id.is_some()
    {
        return Ok((repo, Vec::new()));
    }
    let mut paths = vec![integration_worktree_path(&repo, &session.id)];
    for member in state
        .switch
        .store
        .list_members(&session.id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?
    {
        paths.push(member_worktree_path(&repo, &session.id, &member.handle));
    }
    Ok((repo, paths))
}

pub async fn list(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Vec<Entry>> {
    let session = state
        .switch
        .store
        .get_session(&id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    let runtime = state.switch.runtime(&id).await.map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let _reservation = reserve_worktree_cleanup(&state, &id, &runtime).await?;
    let (repo, paths) = managed_paths(&state, &session)?;
    let mut entries = Vec::new();
    for path in paths.into_iter().filter(|path| path.is_dir()) {
        let checkout = verify_managed_checkout(&repo, &path)
            .await
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?;
        for mut stage in interrupted_stages(&checkout, &state.switch.app_paths.data_dir)
            .await
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?
        {
            // Applying to the integration branch preserves the normal publication boundary.
            stage.can_apply &=
                session.archived_at.is_none() && path == integration_worktree_path(&repo, &id);
            let turn = state
                .switch
                .store
                .get_trajectory(&stage.turn_id)
                .ok()
                .filter(|turn| turn.session_id == id);
            entries.push(Entry {
                message: state
                    .switch
                    .store
                    .turn_reply_pointer(&id, &stage.turn_id)
                    .map_err(SwitchError::from)
                    .map_err(map_switch_err)?
                    .map(|(id, seq)| MessagePointer { id, seq }),
                stage,
                member: turn.as_ref().map(|turn| turn.member_handle.clone()),
                started_at: turn.map(|turn| turn.started_at),
            });
        }
    }
    Ok(Json(entries))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Apply,
    SaveBranch,
    Discard,
}

pub async fn recover(
    State(state): State<AppState>,
    Path((id, turn)): Path<(String, String)>,
    Json(action): Json<Action>,
) -> ApiResult<Value> {
    if turn.len() > 120
        || !turn.starts_with("turn_")
        || !turn
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
    {
        return Err(err_resp(StatusCode::BAD_REQUEST, "Invalid turn ID."));
    }
    tokio::spawn(async move {
        let runtime = state.switch.runtime(&id).await.map_err(map_switch_err)?;
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        let session = state
            .switch
            .store
            .get_session(&id)
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?;
        if session.archived_at.is_some() || state.switch.has_open_workspace_shell(&id) {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "Restore the chat and close its shell before recovering Git work.",
            ));
        }
        let _closed = close_session_processes(&state, &id).await?;
        let reservations = reserve_worktree_cleanup(&state, &id, &runtime).await;
        state.switch.supervisor.reopen_session(&id).await;
        let _reservations = reservations?;
        let _merge = runtime.git_merge_lock.lock().await;
        let (repo, paths) = managed_paths(&state, &session)?;
        for path in paths.into_iter().filter(|path| path.is_dir()) {
            let checkout = verify_managed_checkout(&repo, &path)
                .await
                .map_err(SwitchError::from)
                .map_err(map_switch_err)?;
            if !interrupted_stages(&checkout, &state.switch.app_paths.data_dir)
                .await
                .map_err(SwitchError::from)
                .map_err(map_switch_err)?
                .iter()
                .any(|stage| stage.turn_id == turn)
            {
                continue;
            }
            return match action {
                Action::SaveBranch => {
                    save_interrupted_branch(&checkout, &state.switch.app_paths.data_dir, &turn, &id)
                        .await
                        .map(|branch| Json(json!({"branch": branch})))
                        .map_err(SwitchError::from)
                        .map_err(map_switch_err)
                }
                Action::Apply | Action::Discard => {
                    let apply = matches!(action, Action::Apply);
                    if apply && path != integration_worktree_path(&repo, &id) {
                        return Err(err_resp(
                            StatusCode::CONFLICT,
                            "Save this agent's interrupted work as a branch for review.",
                        ));
                    }
                    recover_interrupted_branch(
                        &checkout,
                        &state.switch.app_paths.data_dir,
                        &turn,
                        apply,
                    )
                    .await
                    .map_err(SwitchError::from)
                    .map_err(map_switch_err)?;
                    if apply
                        && let Some(branch) = session.integration_branch.as_deref()
                        && let Ok(diff) = mh_acp::get_session_diff_summary(
                            &repo,
                            &path,
                            session.base_branch.as_deref(),
                            session.base_commit_sha.as_deref(),
                            branch,
                        )
                        .await
                    {
                        let _ = state.switch.events_tx.send(WsEvent::GitBranchUpdated {
                            session_id: id.clone(),
                            integration_branch: branch.into(),
                            ahead_commits: diff.ahead_commits,
                            diff_stat: diff.diff_stat,
                        });
                    }
                    Ok(Json(json!({"recovered": true})))
                }
            };
        }
        Err(err_resp(
            StatusCode::NOT_FOUND,
            "Interrupted Git work was not found for this chat.",
        ))
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}
