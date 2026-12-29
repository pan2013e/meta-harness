use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use mh_acp::worktree::{
    VerifiedCheckout, integration_worktree_path, member_worktree_path, verify_managed_checkout,
    worker_git::{
        InterruptedGitStage, has_interrupted_stage, interrupted_branch_name, interrupted_stages,
        recover_interrupted_branch, restored_worker_commit, save_interrupted_branch,
    },
};
use mh_core::{IsolationMode, Session, TurnStatus, WsEvent};
use mh_switch::SwitchError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path as FsPath, PathBuf};

use super::{ApiResult, err_resp, map_switch_err};
use crate::AppState;

mod checkpoint;
pub use checkpoint::checkpoint;

type RouteError = (StatusCode, Json<Value>);

#[derive(Serialize)]
pub struct Entry {
    #[serde(flatten)]
    stage: InterruptedGitStage,
    recovery_branch: String,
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
    let (repo, paths) = managed_paths(&state, &session)?;
    let mut entries = Vec::new();
    for path in paths.into_iter().filter(|path| path.is_dir()) {
        let checkout = verify_managed_checkout(&repo, &path)
            .await
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?;
        for mut stage in interrupted_stages(
            &checkout,
            &state.switch.app_paths.data_dir,
            |turn_id| match state.switch.store.get_trajectory(turn_id) {
                Ok(turn) => turn.session_id == id && turn.status != TurnStatus::Running,
                Err(mh_store::StoreError::NotFound(_)) => true,
                Err(_) => false,
            },
        )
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
                recovery_branch: interrupted_branch_name(&id, &stage.turn_id),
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
    ApplyRecovered,
    LeaveRecovered,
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
        let (repo, paths) = managed_paths(&state, &session)?;
        let data = &state.switch.app_paths.data_dir;
        let checkout = find_stage(&repo, paths, data, &turn).await?;
        let path = checkout.checkout().to_owned();
        let members = state
            .switch
            .store
            .list_members(&id)
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?;
        let _checkouts = runtime
            .try_reserve_idle_checkouts(members.iter().map(|member| member.handle.as_str()))
            .map_err(|reason| err_resp(StatusCode::CONFLICT, reason))?;
        let _merge = runtime.git_merge_lock.lock().await;
        // The turn may have finished and published the stage before we reserved the checkouts.
        let checkout = find_stage(&repo, [path.clone()], data, &turn).await?;
        if matches!(action, Action::Apply) && path != integration_worktree_path(&repo, &id) {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "Save this agent's interrupted work as a branch for review.",
            ));
        }

        // Close idle ACP clients and detached workers before touching their private Git files.
        // The checkout reservation keeps queued turns from starting until recovery finishes.
        state.switch.supervisor.shutdown_session(&id).await;
        state.switch.supervisor.reopen_session(&id).await;
        if state.switch.supervisor.session_has_worker_scope(&id) {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "A background worker is still shutting down. Retry when it stops.",
            ));
        }

        match action {
            Action::ApplyRecovered | Action::LeaveRecovered => {
                let commit = restored_worker_commit(&checkout, data, &id, &turn).await
                    .map_err(SwitchError::from).map_err(map_switch_err)?
                    .ok_or_else(|| err_resp(StatusCode::CONFLICT, "Restore the managed checkout before deciding what to do with this branch."))?;
                let applying = matches!(action, Action::ApplyRecovered);
                if applying {
                    let branch = session.integration_branch.as_deref().ok_or_else(||
                        err_resp(StatusCode::CONFLICT, "The chat has no integration branch."))?;
                    let integration = integration_worktree_path(&repo, &id);
                    let merged = apply_recovered_commit(&state, &session, &repo, &integration, branch, &commit).await?;
                    drop(_merge);
                    drop(_checkouts);
                    if let Some((merged, previous_head)) = merged {
                        state.switch.after_integration_commit(
                            &session, &turn, &integration, branch, merged, Some(&previous_head), "git-broker",
                        ).await;
                    }
                }
                let decision = if applying { "applied" } else { "left out" };
                let notice = state.switch.store.append_message(mh_store::NewMessageParams {
                    id: None,
                    session_id: id.clone(),
                    chain_id: format!("ch_{turn}"),
                    parent_msg_id: None,
                    sender_kind: mh_core::SenderKind::System,
                    sender_id: "git-broker".into(),
                    recipients: Vec::new(),
                    kind: mh_core::MessageKind::MergeNotice,
                    content: format!("Recovered Git work was {decision}. The recovery branch is available for review."),
                    turn_id: Some(turn.clone()),
                    metadata: json!({"off_branch_decision_for": turn, "off_branch_decision": decision, "resolved_recovery_turn": turn}),
                }).map_err(SwitchError::from).map_err(map_switch_err)?;
                let _ = state.switch.events_tx.send(WsEvent::ChatMessageCreated { message: notice.clone() });
                Ok(Json(json!({"recovered": true, "message": notice})))
            }
            Action::SaveBranch => save_interrupted_branch(&checkout, data, &turn, &id)
                .await
                .map(|branch| Json(json!({"branch": branch})))
                .map_err(SwitchError::from)
                .map_err(map_switch_err),
            Action::Apply | Action::Discard => {
                let apply = matches!(action, Action::Apply);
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
                        commit: None,
                        session_id: id.clone(),
                        integration_branch: branch.into(),
                        ahead_commits: diff.ahead_commits,
                        diff_stat: diff.diff_stat,
                    });
                }
                let message = state.switch.store.append_message(mh_store::NewMessageParams {
                    id: None, session_id: id.clone(), chain_id: format!("ch_{turn}"), parent_msg_id: None,
                    sender_kind: mh_core::SenderKind::System, sender_id: "git-broker".into(),
                    recipients: Vec::new(), kind: mh_core::MessageKind::MergeNotice,
                    content: if apply { "Applied interrupted Git work." } else { "Discarded interrupted Git work." }.into(),
                    turn_id: Some(turn.clone()), metadata: json!({"resolved_recovery_turn": turn}),
                }).map_err(SwitchError::from).map_err(map_switch_err)?;
                let _ = state.switch.events_tx.send(WsEvent::ChatMessageCreated { message: message.clone() });
                Ok(Json(json!({"recovered": true,"message":message})))
            }
        }
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

async fn apply_recovered_commit(
    state: &AppState,
    session: &Session,
    repo: &FsPath,
    integration: &FsPath,
    branch: &str,
    commit: &str,
) -> Result<Option<(String, String)>, RouteError> {
    let merged = mh_acp::worktree::merge_published_member(integration, branch, commit, false)
        .await
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    match merged {
        mh_acp::MergeOutcome::Clean {
            merged_sha,
            previous_head,
            ..
        } => {
            if let Ok(diff) = mh_acp::get_session_diff_summary(
                repo,
                integration,
                session.base_branch.as_deref(),
                session.base_commit_sha.as_deref(),
                branch,
            )
            .await
            {
                let _ = state.switch.events_tx.send(WsEvent::GitBranchUpdated {
                    commit: None,
                    session_id: session.id.clone(),
                    integration_branch: branch.into(),
                    ahead_commits: diff.ahead_commits,
                    diff_stat: diff.diff_stat,
                });
            }
            Ok(Some((merged_sha, previous_head)))
        }
        mh_acp::MergeOutcome::NoChanges => Ok(None),
        mh_acp::MergeOutcome::Conflict {
            conflicting_files, ..
        } => Err(err_resp(
            StatusCode::CONFLICT,
            format!(
                "The recovery branch conflicts with the chat in {}. The branch is available for manual review.",
                conflicting_files.join(", "),
            ),
        )),
    }
}

async fn find_stage(
    repo: &FsPath,
    paths: impl IntoIterator<Item = PathBuf>,
    data: &FsPath,
    turn: &str,
) -> Result<VerifiedCheckout, RouteError> {
    for path in paths.into_iter().filter(|path| path.is_dir()) {
        let checkout = verify_managed_checkout(repo, &path)
            .await
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?;
        if has_interrupted_stage(&checkout, data, turn)
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?
        {
            return Ok(checkout);
        }
    }
    Err(err_resp(
        StatusCode::NOT_FOUND,
        "Interrupted Git work was not found for this chat.",
    ))
}
