use std::{collections::HashMap, path::PathBuf};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use mh_acp::worktree::{self, versions};
use mh_core::{MessageKind, SenderKind, Session, WorkspaceBackendKind, WsEvent};
use mh_store::{NewMessageParams, sessions::CreateSessionMember};
use mh_switch::SwitchError;
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    AppState,
    routes::{ApiResult, err_resp, map_switch_err, require_group_chat},
};

#[derive(Serialize)]
struct Version {
    #[serde(flatten)]
    revision: versions::SavedRevision,
    name: Option<String>,
    task: Option<String>,
    can_undo: bool,
    #[serde(skip)]
    recorded: bool,
}

fn conflict(message: impl Into<String>) -> (StatusCode, Json<Value>) {
    err_resp(StatusCode::CONFLICT, message)
}

fn source(state: &AppState, id: &str) -> Result<(Session, PathBuf), (StatusCode, Json<Value>)> {
    require_group_chat(state, id)?;
    let session = state
        .switch
        .store
        .get_session(id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    let repo = state
        .switch
        .resolve_session_repo_root(&session)
        .map_err(map_switch_err)?;
    if session.integration_branch.is_none() || mh_acp::ssh_worktrees::is_remote(&repo) {
        return Err(conflict(
            "Saved versions require an isolated local Git chat.",
        ));
    }
    Ok((session, repo))
}

async fn catalog(
    state: &AppState,
    session: &Session,
    repo: &std::path::Path,
) -> Result<Vec<Version>, (StatusCode, Json<Value>)> {
    let branch = session
        .integration_branch
        .as_deref()
        .expect("validated Git session");
    let can_undo = session.archived_at.is_none()
        && state
            .switch
            .workspace_backend_kind(session)
            .map_err(map_switch_err)?
            == WorkspaceBackendKind::Native;
    let revisions = versions::saved_revisions(repo, branch, session.base_commit_sha.as_deref())
        .await
        .map_err(|error| conflict(error.to_string()))?;
    let mut saved: HashMap<_, _> = state
        .switch
        .store
        .session_versions(&session.id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?
        .into_iter()
        .map(|version| (version.sha.clone(), version))
        .collect();
    let mut result = Vec::new();
    for revision in revisions {
        let details = saved.remove(&revision.sha);
        result.push(Version {
            can_undo: can_undo
                && (details.as_ref().is_some_and(|saved| saved.integrated)
                    || session.base_commit_sha.as_deref() != Some(&revision.sha)),
            recorded: details.as_ref().is_some_and(|saved| saved.integrated),
            revision,
            name: details.as_ref().and_then(|saved| saved.name.clone()),
            task: details.and_then(|saved| saved.task),
        });
    }
    // A promotion can change the base or replace the integration tip.
    let retained = versions::describe_revisions(repo, saved.keys().map(String::as_str))
        .await
        .map_err(|error| conflict(error.to_string()))?;
    for revision in retained {
        if let Some(saved) = saved.remove(&revision.sha) {
            result.push(Version {
                revision,
                name: saved.name,
                task: saved.task,
                can_undo: can_undo && saved.integrated,
                recorded: saved.integrated,
            });
        }
    }
    result.sort_by_key(|entry| std::cmp::Reverse(entry.revision.committed_at));
    Ok(result)
}

async fn find_version(
    state: &AppState,
    session: &Session,
    repo: &std::path::Path,
    sha: &str,
) -> Result<Version, (StatusCode, Json<Value>)> {
    catalog(state, session, repo)
        .await?
        .into_iter()
        .find(|version| version.revision.sha == sha)
        .ok_or_else(|| {
            err_resp(
                StatusCode::NOT_FOUND,
                "This revision is not a saved version of the chat.",
            )
        })
}

pub async fn list(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    let runtime = state.switch.runtime(&id).await.map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let (session, repo) = source(&state, &id)?;
    Ok(Json(
        json!({"versions": catalog(&state, &session, &repo).await?}),
    ))
}

#[derive(serde::Deserialize)]
pub struct NameVersion {
    name: String,
}

pub async fn name(
    State(state): State<AppState>,
    Path((id, sha)): Path<(String, String)>,
    Json(body): Json<NameVersion>,
) -> ApiResult<Value> {
    let name = body.name.trim();
    if name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Enter a name of up to 100 characters on one line.",
        ));
    }
    let runtime = state.switch.runtime(&id).await.map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let (session, repo) = source(&state, &id)?;
    find_version(&state, &session, &repo, &sha).await?;
    versions::retain_revision(&repo, &id, &sha)
        .await
        .map_err(|error| conflict(error.to_string()))?;
    state
        .switch
        .store
        .name_session_version(&id, &sha, (!name.is_empty()).then_some(name))
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    Ok(Json(json!({"name": (!name.is_empty()).then_some(name)})))
}

pub async fn copy(
    State(state): State<AppState>,
    Path((id, sha)): Path<(String, String)>,
) -> ApiResult<Value> {
    tokio::spawn(copy_version(state, id, sha))
        .await
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

async fn copy_version(state: AppState, id: String, sha: String) -> ApiResult<Value> {
    let engine = &state.switch;
    let runtime = engine.runtime(&id).await.map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let (source, repo) = source(&state, &id)?;
    let version = find_version(&state, &source, &repo, &sha).await?;
    let members = engine
        .store
        .list_members(&id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?
        .into_iter()
        .map(|member| CreateSessionMember {
            handle: member.handle,
            adapter_id: member.adapter_id,
            display_name: member.display_name,
            role: member.role,
            persona_prompt: member.persona_prompt,
            access: member.access,
            active_model: member.active_model,
            active_effort: member.active_effort,
        })
        .collect();
    let copy_id = format!("s_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let destination = if source.project_id.is_some() {
        repo.clone()
    } else {
        mh_core::normalize_for_create(&engine.app_paths.workspaces_dir)
            .map_err(SwitchError::from)
            .map_err(map_switch_err)?
            .join(&copy_id)
    };
    let checkout = versions::create_historical_checkout(&repo, &destination, &copy_id, &sha)
        .await
        .map_err(|error| conflict(error.to_string()))?;
    let label = version
        .name
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or(&sha[..12]);
    let provenance = NewMessageParams {
        id: None,
        session_id: copy_id.clone(),
        chain_id: format!("version-{copy_id}"),
        parent_msg_id: None,
        sender_kind: SenderKind::System,
        sender_id: "git-broker".into(),
        recipients: Vec::new(),
        kind: MessageKind::SystemNotice,
        content: format!("Started from {label} ({}) in {}.", &sha[..12], source.title),
        turn_id: None,
        metadata: json!({
            "historical_source_session": source.id,
            "historical_revision": sha,
            "historical_task": version.task,
        }),
    };
    let result = engine.store.create_historical_session(
        mh_store::CreateSessionParams {
            id: Some(copy_id.clone()),
            project_id: source.project_id,
            title: format!("{} · {label}", source.title),
            base_branch: checkout.base_branch.clone(),
            base_commit_sha: Some(checkout.base_commit_sha.clone()),
            integration_branch: Some(checkout.branch.clone()),
            integration_wt_path: Some(
                dunce::simplified(&checkout.path)
                    .to_string_lossy()
                    .into_owned(),
            ),
            isolation_mode: mh_core::IsolationMode::WorktreePerMember,
            orchestrator_member: source.orchestrator_member,
            confirm_before_dispatch: source.confirm_before_dispatch,
            max_hops: source.max_hops,
            permission_policy: source.permission_policy,
        },
        members,
        &provenance,
    );
    if result.is_err() {
        let cleanup = if destination == repo {
            worktree::discard_new_integration_worktree(&destination, &checkout).await
        } else {
            tokio::fs::remove_dir_all(&destination)
                .await
                .map_err(Into::into)
        };
        if let Err(error) = cleanup {
            tracing::warn!(%error, "Could not remove the discarded historical workspace");
        }
    }
    let session = result.map_err(SwitchError::from).map_err(map_switch_err)?;
    let _ = engine.events_tx.send(WsEvent::SessionUpdated {
        session: session.clone(),
    });
    Ok(Json(json!({"session": session})))
}

pub async fn preview(
    State(state): State<AppState>,
    Path((id, sha)): Path<(String, String)>,
) -> ApiResult<Value> {
    undo_version(state, id, sha, None).await
}

#[derive(serde::Deserialize)]
pub struct ConfirmUndo {
    expected_head: String,
}

pub async fn undo(
    State(state): State<AppState>,
    Path((id, sha)): Path<(String, String)>,
    Json(body): Json<ConfirmUndo>,
) -> ApiResult<Value> {
    tokio::spawn(undo_version(state, id, sha, Some(body.expected_head)))
        .await
        .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

async fn undo_version(
    state: AppState,
    id: String,
    sha: String,
    expected_head: Option<String>,
) -> ApiResult<Value> {
    let engine = &state.switch;
    let runtime = engine.runtime(&id).await.map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    let (session, repo) = source(&state, &id)?;
    let version = find_version(&state, &session, &repo, &sha).await?;
    if !version.can_undo {
        return Err(conflict(
            "This revision cannot be undone here. Try this version in a new chat.",
        ));
    }
    if engine.has_open_workspace_shell(&id) || engine.session_has_pending_work(&id).await {
        return Err(conflict(
            "Wait for the chat’s work to finish and close its workspace shell before undoing a change.",
        ));
    }
    let members = engine
        .store
        .list_members(&id)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    let leases = runtime
        .try_reserve_idle_checkouts(members.iter().map(|member| member.handle.as_str()))
        .map_err(conflict)?;
    let git = runtime.git_merge_lock.lock().await;
    if engine.session_has_pending_work(&id).await {
        return Err(conflict(
            "Wait for the chat’s work to finish before undoing a change.",
        ));
    }
    let checkout = engine
        .session_workspace(&session)
        .await
        .map_err(map_switch_err)?;
    let base = session.base_commit_sha.as_deref();
    let undo_base = if version.recorded { None } else { base };
    for path in std::iter::once(checkout.as_path()).chain(
        members
            .iter()
            .filter_map(|member| member.worktree_path.as_deref())
            .map(std::path::Path::new)
            .filter(|path| *path != checkout && path.join(".git").is_file()),
    ) {
        let verified = worktree::verify_managed_checkout(&repo, path)
            .await
            .map_err(|error| conflict(error.to_string()))?;
        if worktree::pending_worker_stage(&verified, &engine.app_paths.data_dir)
            .await
            .map_err(|error| conflict(error.to_string()))?
        {
            return Err(conflict(
                "Resolve interrupted Git work before undoing a change.",
            ));
        }
        worktree::clean_worktree_head(path)
            .await
            .map_err(|_| conflict("Save workspace changes before undoing a change."))?;
    }
    let Some(expected) = expected_head else {
        let preview = versions::preview_undo(&repo, &checkout, &sha, undo_base)
            .await
            .map_err(|error| conflict(error.to_string()))?;
        return Ok(Json(json!(preview)));
    };
    let commit = versions::apply_undo(&repo, &checkout, &sha, undo_base, &expected)
        .await
        .map_err(|error| conflict(error.to_string()))?;
    let branch = session
        .integration_branch
        .as_deref()
        .expect("validated Git session");
    let chain = format!("undo-{}", &commit[..12]);
    let notice = engine.store.append_message(NewMessageParams {
        id: None,
        session_id: id.clone(),
        chain_id: chain.clone(),
        parent_msg_id: None,
        sender_kind: SenderKind::System,
        sender_id: "git-broker".into(),
        recipients: Vec::new(),
        kind: MessageKind::MergeNotice,
        content: format!(
            "Reversed change {} in commit {}.",
            &sha[..12],
            &commit[..12]
        ),
        turn_id: None,
        metadata: json!({"undo_revision": commit, "reversed_revision": sha}),
    });
    match notice {
        Ok(message) => {
            let _ = engine
                .events_tx
                .send(WsEvent::ChatMessageCreated { message });
        }
        Err(error) => tracing::warn!(%error, "Could not announce the reversal"),
    }
    if let Ok(diff) = mh_acp::get_session_diff_summary(
        &repo,
        &checkout,
        session.base_branch.as_deref(),
        base,
        branch,
    )
    .await
    {
        let _ = engine.events_tx.send(WsEvent::GitBranchUpdated {
            session_id: id,
            integration_branch: branch.to_owned(),
            ahead_commits: diff.ahead_commits,
            diff_stat: diff.diff_stat,
        });
    }
    drop(git);
    drop(leases);
    engine
        .after_integration_commit(&session, &chain, &checkout, branch, commit.clone(), "user")
        .await;
    Ok(Json(json!({"commit": commit})))
}
