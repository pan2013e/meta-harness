use std::path::PathBuf;

use axum::{Json, extract::State, http::StatusCode};
use mh_acp::worktree::{
    BuildOutput, clean_build_outputs, integration_worktree_path, list_build_outputs,
    member_worktree_path, verify_managed_checkout,
};
use mh_core::{IsolationMode, Session};
use mh_switch::SwitchError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ApiResult, err_resp, map_switch_err, reserve_worktree_cleanup};
use crate::AppState;

#[derive(Serialize)]
pub struct CheckoutOutputs {
    session_id: String,
    session_title: String,
    member: Option<String>,
    outputs: Vec<BuildOutput>,
    bytes: u64,
}

#[derive(Serialize)]
pub struct Inventory {
    worktrees: Vec<CheckoutOutputs>,
    incomplete: bool,
}

fn worktrees(
    state: &AppState,
    session: &Session,
) -> Result<Vec<(Option<String>, PathBuf)>, SwitchError> {
    if session.isolation_mode != IsolationMode::WorktreePerMember
        || session.side_chat_parent_id.is_some()
    {
        return Ok(Vec::new());
    }
    let root = state.switch.resolve_session_repo_root(session)?;
    if mh_acp::ssh_worktrees::is_remote(&root) {
        return Ok(Vec::new());
    }
    let integration = integration_worktree_path(&root, &session.id);
    let members = state.switch.store.list_members(&session.id)?;
    Ok(std::iter::once((None, integration))
        .chain(members.into_iter().map(|member| {
            let path = member_worktree_path(&root, &session.id, &member.handle);
            (Some(member.handle), path)
        }))
        .filter(|(_, path)| {
            path.is_dir()
                && mh_acp::virtual_worktrees::workspace(path).is_none()
                && !mh_acp::virtual_worktrees::has_virtual_backing(path)
        })
        .collect())
}

pub async fn list(State(state): State<AppState>) -> ApiResult<Inventory> {
    let mut inventory = Inventory {
        worktrees: Vec::new(),
        incomplete: false,
    };
    let sessions = state
        .switch
        .store
        .list_all_sessions(true)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    for session in sessions {
        let paths = match worktrees(&state, &session) {
            Ok(paths) if paths.is_empty() => continue,
            Ok(paths) => paths,
            Err(error) => {
                tracing::debug!(%error, session = %session.id, "Could not inspect build outputs");
                inventory.incomplete = true;
                continue;
            }
        };
        let root = state
            .switch
            .resolve_session_repo_root(&session)
            .map_err(map_switch_err)?;
        for (member, path) in paths {
            let outputs = match verify_managed_checkout(&root, &path).await {
                Ok(verified) => list_build_outputs(&verified).await,
                Err(error) => Err(error),
            };
            match outputs {
                Ok(outputs) if !outputs.is_empty() => inventory.worktrees.push(CheckoutOutputs {
                    session_id: session.id.clone(),
                    session_title: session.title.clone(),
                    member,
                    bytes: outputs
                        .iter()
                        .fold(0u64, |total, item| total.saturating_add(item.bytes)),
                    outputs,
                }),
                Ok(_) => {}
                Err(error) => {
                    tracing::debug!(%error, session = %session.id, "Could not inspect checkout build outputs");
                    inventory.incomplete = true;
                }
            }
        }
    }
    Ok(Json(inventory))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanRequest {
    session_id: String,
    member: Option<String>,
}

pub async fn clean(
    State(state): State<AppState>,
    Json(body): Json<CleanRequest>,
) -> ApiResult<Value> {
    // Keep ownership until Git exits even if the browser disconnects.
    tokio::spawn(async move {
        let runtime = state
            .switch
            .runtime(&body.session_id)
            .await
            .map_err(map_switch_err)?;
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        let session = state
            .switch
            .store
            .get_session(&body.session_id)
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?;
        let path = worktrees(&state, &session)
            .map_err(map_switch_err)?
            .into_iter()
            .find_map(|(member, path)| (member == body.member).then_some(path))
            .ok_or_else(|| {
                err_resp(
                    StatusCode::NOT_FOUND,
                    "The managed checkout is unavailable.",
                )
            })?;
        let _reservation = reserve_worktree_cleanup(&state, &body.session_id, &runtime).await?;
        if state.switch.has_open_workspace_shell(&body.session_id) {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "Close the workspace shell before cleaning build outputs.",
            ));
        }
        let supervisor = &state.switch.supervisor;
        supervisor.shutdown_session(&body.session_id).await;
        supervisor.reopen_session(&body.session_id).await;
        if supervisor.session_has_worker_scope(&body.session_id) {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "A worker still owns this workspace.",
            ));
        }
        let root = state
            .switch
            .resolve_session_repo_root(&session)
            .map_err(map_switch_err)?;
        clean_build_outputs(&root, &path, &state.switch.app_paths.data_dir)
            .await
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?;
        Ok(Json(json!({"cleaned": true})))
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}
