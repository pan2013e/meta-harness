use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::PathBuf,
};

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
    current: bool,
    #[serde(skip)]
    previous_head: Option<String>,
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

fn undo_supported(state: &AppState, session: &Session) -> Result<bool, (StatusCode, Json<Value>)> {
    Ok(session.archived_at.is_none()
        && state
            .switch
            .workspace_backend_kind(session)
            .map_err(map_switch_err)?
            == WorkspaceBackendKind::Native)
}

fn version(
    revision: versions::SavedRevision,
    details: Option<mh_store::session_versions::RecordedVersion>,
    native_undo: bool,
    inferred: bool,
    current: bool,
) -> Version {
    let integrated = details.as_ref().is_some_and(|saved| saved.integrated);
    let previous_head = details
        .as_ref()
        .and_then(|saved| saved.previous_head.clone());
    Version {
        revision,
        name: details.as_ref().and_then(|saved| saved.name.clone()),
        task: details.and_then(|saved| saved.task),
        can_undo: native_undo && (previous_head.is_some() || (!integrated && inferred)),
        current,
        previous_head,
    }
}

fn integrated_intermediates<'a>(
    revisions: &'a [versions::SavedRevision],
    saved: &HashMap<String, mh_store::session_versions::RecordedVersion>,
) -> HashSet<&'a str> {
    let positions: HashMap<_, _> = revisions
        .iter()
        .enumerate()
        .map(|(position, revision)| (revision.sha.as_str(), position))
        .collect();
    let mut covered = HashSet::new();
    for (index, revision) in revisions.iter().enumerate() {
        let Some(parent) = saved
            .get(&revision.sha)
            .and_then(|saved| saved.previous_head.as_deref())
        else {
            continue;
        };
        let Some(&end) = positions.get(parent).filter(|&&end| end > index + 1) else {
            continue;
        };
        // The displayed history also includes the base snapshot, which might
        // be on a different first-parent path after a base update.
        if revisions[end - 1].first_parent.as_deref() == Some(parent) {
            covered.extend(revisions[index + 1..end].iter().map(|rev| rev.sha.as_str()));
        }
    }
    covered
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
    let tip = versions::integration_tip(repo, branch)
        .await
        .map_err(|error| conflict(error.to_string()))?;
    let native_undo = undo_supported(state, session)?;
    let base = session.base_commit_sha.as_deref();
    let revisions = versions::saved_revisions(repo, &tip, base)
        .await
        .map_err(|error| conflict(error.to_string()))?;
    let git_window: Vec<_> = revisions
        .iter()
        .map(|revision| revision.sha.as_str())
        .collect();
    let mut saved: HashMap<_, _> = state
        .switch
        .store
        .session_versions(&session.id, &git_window)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?
        .into_iter()
        .map(|version| (version.sha.clone(), version))
        .collect();
    let covered: HashSet<String> = integrated_intermediates(&revisions, &saved)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut result = Vec::new();
    for revision in revisions {
        let details = saved.remove(&revision.sha);
        let current = tip == revision.sha;
        if covered.contains(&revision.sha)
            && !current
            && !details
                .as_ref()
                .is_some_and(|saved| saved.integrated || saved.name.is_some())
        {
            continue;
        }
        let inferred = base.is_some_and(|base| base != revision.sha);
        result.push(version(revision, details, native_undo, inferred, current));
    }
    // Retained versions may be older than the Git window or predate a promotion.
    let retained = versions::describe_revisions(repo, saved.keys().map(String::as_str))
        .await
        .map_err(|error| conflict(error.to_string()))?;
    for revision in retained {
        let details = saved.remove(&revision.sha);
        let current = tip == revision.sha;
        result.push(version(revision, details, native_undo, false, current));
    }
    result.sort_by_key(|entry| (Reverse(entry.current), Reverse(entry.revision.committed_at)));
    let mut unnamed = 0;
    result.retain(|entry| {
        if entry.current || entry.name.is_some() || base == Some(&entry.revision.sha) {
            return true;
        }
        unnamed += 1;
        unnamed <= 100
    });
    Ok(result)
}

async fn find_version(
    state: &AppState,
    session: &Session,
    repo: &std::path::Path,
    sha: &str,
) -> Result<Version, (StatusCode, Json<Value>)> {
    let missing = || {
        err_resp(
            StatusCode::NOT_FOUND,
            "This revision is not a saved version of the chat.",
        )
    };
    let details = state
        .switch
        .store
        .session_version(&session.id, sha)
        .map_err(SwitchError::from)
        .map_err(map_switch_err)?;
    let inferred = if details.as_ref().is_some_and(|saved| saved.integrated) {
        false
    } else {
        let branch = session
            .integration_branch
            .as_deref()
            .expect("validated Git session");
        let tip = versions::integration_tip(repo, branch)
            .await
            .map_err(|error| conflict(error.to_string()))?;
        let base = session.base_commit_sha.as_deref();
        let recent = versions::in_recent_history(repo, &tip, base, sha)
            .await
            .map_err(|error| conflict(error.to_string()))?;
        if !recent && !details.as_ref().is_some_and(|saved| saved.name.is_some()) {
            return Err(missing());
        }
        recent && base.is_some_and(|base| base != sha)
    };
    let revision = versions::describe_revisions(repo, [sha])
        .await
        .map_err(|error| conflict(error.to_string()))?
        .into_iter()
        .find(|revision| revision.sha == sha && !revision.subject.starts_with("mh(archive):"))
        .ok_or_else(missing)?;
    Ok(version(
        revision,
        details,
        undo_supported(state, session)?,
        inferred,
        false,
    ))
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
    let version = find_version(&state, &session, &repo, &sha).await?;
    if !version.can_undo {
        return Err(conflict(
            "This revision cannot be undone here. Try this version in a new chat.",
        ));
    }
    let checkout = engine
        .session_workspace(&session)
        .await
        .map_err(map_switch_err)?;
    let base = session.base_commit_sha.as_deref();
    let boundary = if let Some(previous_head) = &version.previous_head {
        versions::UndoBoundary::Integration { previous_head }
    } else {
        versions::UndoBoundary::Commit {
            session_base: base.expect("validated undo boundary"),
        }
    };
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
        let preview = versions::preview_undo(&repo, &checkout, &sha, boundary)
            .await
            .map_err(|error| conflict(error.to_string()))?;
        return Ok(Json(json!(preview)));
    };
    let commit = versions::apply_undo(&repo, &checkout, &sha, boundary, &expected)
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
            commit: None,
            session_id: id,
            integration_branch: branch.to_owned(),
            ahead_commits: diff.ahead_commits,
            diff_stat: diff.diff_stat,
        });
    }
    drop(git);
    drop(leases);
    engine
        .after_integration_commit(
            &session,
            &chain,
            &checkout,
            branch,
            commit.clone(),
            Some(&expected),
            "user",
        )
        .await;
    Ok(Json(json!({"commit": commit})))
}
