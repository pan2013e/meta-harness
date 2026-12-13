use axum::{
    Json,
    extract::{Path as AxumPath, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

use mh_acp::supervisor::{HarnessConversationAction, update_harness_conversations};
use mh_acp::worktree::{CleanupIntent, cleanup_session_checkouts};
use mh_acp::{inspect_repo, prune_session_worktrees};
use mh_core::{GuidanceMode, IsolationMode, MemberRole, PermissionPolicy, WsEvent};
use mh_store::{CreateSessionParams, PatchSessionParams};
use mh_switch::SwitchError;

use super::{
    ApiResult, close_session_processes, deserialize_orchestrator_patch, err_resp, map_switch_err,
    require_group_chat, require_repository_root, reserve_worktree_cleanup,
    unavailable_member_adapter, validate_check_command, validate_member_handle,
    validate_vfs_backend,
};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct CreateMemberInput {
    pub handle: String,
    pub adapter_id: String,
    pub display_name: Option<String>,
    pub role: Option<MemberRole>,
    pub persona_prompt: Option<String>,
    pub active_model: Option<String>,
    pub active_effort: Option<String>,
    #[serde(flatten)]
    pub access: mh_core::AccessScopeSpec,
}

#[derive(Debug, Deserialize)]
pub struct CreateSessionRequest {
    pub title: Option<String>,
    pub orchestrator_member: Option<String>,
    pub confirm_before_dispatch: Option<bool>,
    pub isolation_mode: Option<IsolationMode>,
    pub permission_policy: Option<PermissionPolicy>,
    pub members: Option<Vec<CreateMemberInput>>,
}

pub async fn create_session(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Json(body): Json<CreateSessionRequest>,
) -> ApiResult<Value> {
    create_session_internal(state, Some(project_id), body).await
}

pub async fn create_standalone_session(
    State(state): State<AppState>,
    Json(body): Json<CreateSessionRequest>,
) -> ApiResult<Value> {
    create_session_internal(state, None, body).await
}

async fn create_session_internal(
    state: AppState,
    project_id: Option<String>,
    body: CreateSessionRequest,
) -> ApiResult<Value> {
    if body.permission_policy == Some(PermissionPolicy::Unattended) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Unattended permissions are reserved for scheduled job runs.",
        ));
    }

    // Finish provisioning or rollback even when the client disconnects during a Git operation.
    tokio::spawn(provision_session(state, project_id, body))
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

async fn provision_session(
    state: AppState,
    project_id: Option<String>,
    body: CreateSessionRequest,
) -> ApiResult<Value> {
    // Finish provisioning or its rollback even if the requesting tab disconnects.
    tokio::spawn(create_session_workspace(state, project_id, body, None))
        .await
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

pub(crate) async fn create_session_workspace(
    state: AppState,
    project_id: Option<String>,
    body: CreateSessionRequest,
    imported: Option<crate::native_import::ImportSource>,
) -> ApiResult<Value> {
    let _workspaces = state.switch.workspace_paths_lock.lock().await;
    let cfg = state.switch.config.read().await.clone();
    let sid = format!("s_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let managed_workspace;
    let (root_path, git_workspace, cow_seed_dirs, backend_kind) = if let Some(ref pid) = project_id
    {
        let proj = state
            .switch
            .store
            .get_project(pid)
            .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
        let path = state
            .switch
            .project_workspace_root(&proj)
            .map_err(map_switch_err)?;
        if !path.is_dir() {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "The project folder is unavailable.",
            ));
        }
        let git =
            proj.is_git_repo || path.join(".git").exists() || inspect_repo(&path).await.is_git_repo;
        managed_workspace = None;
        (path, git, proj.cow_seed_dirs, proj.workspace_backend)
    } else {
        let parent = &state.switch.app_paths.workspaces_dir;
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        // Own only a freshly created directory. Roll it back if Git setup or session insertion fails.
        let workspace = tempfile::Builder::new()
            .prefix(&sid)
            .rand_bytes(0)
            .tempdir_in(parent)
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let path = workspace.path().to_path_buf();
        let git = which::which("git").is_ok();
        managed_workspace = Some(workspace);
        (path, git, Vec::new(), mh_core::WorkspaceBackendKind::Native)
    };

    let ready = state.switch.chat_adapter_ids(&cfg).await;
    let mut member_inputs = if let Some(members) = body.members {
        if let Some(member) = members.iter().find(|member| {
            !ready.contains(&member.adapter_id)
                && !imported.as_ref().is_some_and(|source| {
                    member.handle == source.adapter_id && member.adapter_id == source.adapter_id
                })
        }) {
            return Err(unavailable_member_adapter(&member.adapter_id));
        }
        members
    } else {
        let mut members = cfg
            .adapters
            .iter()
            .filter(|(id, _)| ready.contains(*id))
            .map(|(id, a)| CreateMemberInput {
                handle: id.clone(),
                adapter_id: id.clone(),
                display_name: Some(a.display_name.clone()),
                role: Some(MemberRole::Executor),
                persona_prompt: None,
                active_model: None,
                active_effort: None,
                access: Default::default(),
            })
            .collect::<Vec<_>>();
        let personas = state
            .switch
            .store
            .list_global_personas()
            .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        for persona in personas {
            if ready.contains(&persona.adapter_id)
                && !members
                    .iter()
                    .any(|m| m.handle.eq_ignore_ascii_case(&persona.handle))
            {
                members.push(CreateMemberInput {
                    handle: persona.handle,
                    adapter_id: persona.adapter_id,
                    display_name: Some(persona.display_name),
                    role: Some(MemberRole::Executor),
                    persona_prompt: Some(persona.persona_prompt),
                    active_model: persona.active_model,
                    active_effort: persona.active_effort,
                    access: persona.access,
                });
            }
        }
        members
    };

    let mut handles = std::collections::HashSet::new();
    for member in &mut member_inputs {
        validate_member_handle(&member.handle)?;
        if !handles.insert(member.handle.as_str()) {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Member handles must be unique.",
            ));
        }
        member.access = std::mem::take(&mut member.access)
            .validate()
            .map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    }
    if body
        .orchestrator_member
        .as_deref()
        .is_some_and(|handle| !handles.contains(handle))
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Choose an orchestrator from the session members.",
        ));
    }
    let orch = body.orchestrator_member.or_else(|| {
        member_inputs
            .iter()
            .min_by_key(|m| m.handle != "antigravity")
            .map(|m| m.handle.clone())
    });

    let clean_title = body
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "New session".into());

    let model_prefs = state
        .switch
        .store
        .list_adapter_model_prefs()
        .map_err(|e| err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let initial_members = member_inputs
        .into_iter()
        .map(|m| {
            let role = if orch.as_deref() == Some(&m.handle) {
                MemberRole::Both
            } else {
                m.role.unwrap_or(MemberRole::Executor)
            };
            let display_name = m.display_name.unwrap_or_else(|| {
                cfg.adapters
                    .get(&m.adapter_id)
                    .map(|a| a.display_name.clone())
                    .unwrap_or_else(|| m.handle.clone())
            });
            let pref = model_prefs.iter().find(|p| p.adapter_id == m.adapter_id);
            mh_store::sessions::CreateSessionMember {
                active_model: m
                    .active_model
                    .or_else(|| pref.and_then(|p| p.default_model.clone())),
                active_effort: m
                    .active_effort
                    .or_else(|| pref.and_then(|p| p.default_effort.clone())),
                handle: m.handle,
                adapter_id: m.adapter_id,
                display_name,
                role,
                persona_prompt: m.persona_prompt.unwrap_or_default(),
                access: m.access,
            }
        })
        .collect();

    let ssh = mh_acp::ssh_worktrees::is_remote(&root_path);
    if ssh && body.isolation_mode == Some(IsolationMode::SharedCwd) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "SSH sessions require isolated worktrees.",
        ));
    }
    let want_worktree = ssh
        || (imported.is_some() && git_workspace)
        || match body.isolation_mode {
            Some(IsolationMode::WorktreePerMember) => true,
            Some(IsolationMode::SharedCwd) => false,
            None => {
                git_workspace
                    && IsolationMode::parse(&cfg.git.isolation_mode)
                        == IsolationMode::WorktreePerMember
            }
        };
    let integration = if ssh {
        let result = mh_acp::ssh_worktrees::ensure_integration(
            &root_path,
            &sid,
            &state.switch.app_paths.data_dir,
        )
        .await;
        match result {
            Ok(checkout) => Some(checkout),
            Err(error) => {
                let _ = prune_session_worktrees(&root_path, &sid).await;
                return Err(err_resp(StatusCode::CONFLICT, error.to_string()));
            }
        }
    } else if managed_workspace.is_some() && git_workspace {
        mh_acp::worktree::initialize_quick_session(&root_path, &sid, want_worktree)
            .await
            .map_err(|error| {
                err_resp(
                    StatusCode::CONFLICT,
                    format!("Could not prepare the Quick Session repository: {error}"),
                )
            })?
    } else if want_worktree {
        if !git_workspace {
            return Err(err_resp(
                StatusCode::CONFLICT,
                "Initialize Git in the project or choose shared-folder mode to create a session.",
            ));
        }
        if project_id.is_some() {
            require_repository_root(&root_path).await?;
        }
        let virtual_options = if backend_kind == mh_core::WorkspaceBackendKind::Vfs {
            let mut options = state
                .switch
                .vfs_options(&sid, "_integration")
                .await
                .map_err(map_switch_err)?;
            options.seed_dirs = cow_seed_dirs.clone();
            Some(options)
        } else {
            None
        };
        Some(
            mh_acp::worktree::create_integration_with_backend(
                &root_path,
                &sid,
                virtual_options.as_ref().map_or(
                    mh_acp::worktree::WorkspaceBackend::Native(
                        mh_acp::worktree::CowWorktreeOptions {
                            enabled: cfg.git.enable_os_cow_reflinks,
                            seed_dirs: &cow_seed_dirs,
                        },
                    ),
                    mh_acp::worktree::WorkspaceBackend::Vfs,
                ),
            )
            .await
            .map_err(|e| {
                err_resp(
                    StatusCode::CONFLICT,
                    format!("Could not create the session's isolated Git worktree: {e}"),
                )
            })?,
        )
    } else {
        None
    };

    let params = CreateSessionParams {
        id: Some(sid.clone()),
        project_id,
        title: clean_title,
        base_branch: integration.as_ref().and_then(|int| int.base_branch.clone()),
        base_commit_sha: integration.as_ref().map(|int| int.base_commit_sha.clone()),
        integration_branch: integration.as_ref().map(|int| int.branch.clone()),
        integration_wt_path: integration
            .as_ref()
            .map(|int| dunce::simplified(&int.path).to_string_lossy().into_owned()),
        isolation_mode: if want_worktree {
            IsolationMode::WorktreePerMember
        } else {
            IsolationMode::SharedCwd
        },
        orchestrator_member: orch,
        confirm_before_dispatch: body.confirm_before_dispatch.unwrap_or(false),
        max_hops: state
            .switch
            .store
            .default_session_hops()
            .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .unwrap_or(cfg.switch.max_agent_hops_per_user_turn),
        permission_policy: body
            .permission_policy
            .unwrap_or_else(|| PermissionPolicy::parse(&cfg.switch.default_permission_policy)),
    };
    let mut cleanup_adapter = None;
    let history = if let Some(source) = imported {
        let native_id = &source.transcript.session.native_id;
        let (source_reference, fork_reference) = match source.adapter {
            Some(adapter) => {
                let source_reference =
                    mh_acp::store_profile_session(adapter.profile_dir.as_deref(), native_id);
                let fork = state
                    .switch
                    .fork_native_conversation(
                        &params,
                        &root_path,
                        &source.adapter_id,
                        adapter.clone(),
                        native_id,
                    )
                    .await;
                let fork_reference = match fork {
                    Ok(reference) => {
                        cleanup_adapter = Some(adapter);
                        Some(reference)
                    }
                    Err(error) => {
                        tracing::debug!(adapter = %source.adapter_id, %error, "Native import will use fresh context");
                        None
                    }
                };
                (source_reference, fork_reference)
            }
            None => (format!("mh-upload:{native_id}"), None),
        };
        Some(mh_store::native_import::ImportHistory {
            adapter_id: source.adapter_id,
            source_reference,
            fork_reference,
            transcript: source.transcript,
        })
    } else {
        None
    };
    let created =
        state
            .switch
            .store
            .create_session_with_history(params, initial_members, history.as_ref());
    match created {
        Ok((session, members)) => {
            if let Some(workspace) = managed_workspace {
                let _ = workspace.keep();
            }
            let _ = state.switch.events_tx.send(WsEvent::SessionUpdated {
                session: session.clone(),
            });
            Ok(Json(json!({ "session": session, "members": members })))
        }
        Err(error) => {
            if let (Some(adapter), Some(fork)) = (
                cleanup_adapter,
                history.and_then(|history| history.fork_reference),
            ) {
                mh_acp::supervisor::update_harness_conversations(
                    &adapter,
                    mh_acp::supervisor::HarnessConversationAction::Delete,
                    &[fork],
                )
                .await;
            }
            if managed_workspace.is_none()
                && let Some(int) = integration
                && let Err(cleanup) = if ssh {
                    prune_session_worktrees(&root_path, &sid).await
                } else {
                    mh_acp::worktree::discard_new_integration_worktree(&root_path, &int).await
                }
            {
                return Err(err_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("{error}. Could not remove the new session worktree: {cleanup}"),
                ));
            }
            Err(err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                error.to_string(),
            ))
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct PatchSessionRequest {
    pub title: Option<String>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub orchestrator_member: Option<Option<String>>,
    pub confirm_before_dispatch: Option<bool>,
    pub auto_handoff_on_rate_limit: Option<bool>,
    pub max_hops: Option<u32>,
    pub permission_policy: Option<PermissionPolicy>,
    pub archived: Option<bool>,
    pub pinned: Option<bool>,
    pub guidance_mode: Option<GuidanceMode>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub check_command_override: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub workspace_backend_override: Option<Option<mh_core::WorkspaceBackendKind>>,
    #[serde(default, deserialize_with = "deserialize_orchestrator_patch")]
    pub active_whiteboard_id: Option<Option<String>>,
}

pub async fn patch_session(
    State(state): State<AppState>,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<PatchSessionRequest>,
) -> ApiResult<Value> {
    if body.permission_policy == Some(PermissionPolicy::Unattended) {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "Unattended permissions are reserved for scheduled job runs.",
        ));
    }

    require_group_chat(&state, &session_id)?;
    let check_command_override = validate_check_command(body.check_command_override)?;
    let runtime = state
        .switch
        .runtime(&session_id)
        .await
        .map_err(map_switch_err)?;
    let _lifecycle = runtime.lifecycle_lock.lock().await;
    if let Some(Some(handle)) = body.orchestrator_member.as_ref() {
        state
            .switch
            .store
            .get_member(&session_id, handle)
            .map_err(|e| err_resp(StatusCode::BAD_REQUEST, e.to_string()))?;
    }
    let existing = state
        .switch
        .store
        .get_session(&session_id)
        .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;

    if body.workspace_backend_override.flatten() == Some(mh_core::WorkspaceBackendKind::Native)
        && let Some(project) = &existing.project_id
        && state
            .switch
            .store
            .get_project(project)
            .is_ok_and(|project| project.kind == mh_core::ProjectKind::Ssh)
    {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "SSH projects require virtual worktrees.",
        ));
    }
    validate_vfs_backend(
        body.workspace_backend_override.flatten(),
        existing.isolation_mode == IsolationMode::WorktreePerMember,
    )?;
    if let Some(Some(wb_id)) = body.active_whiteboard_id.as_ref() {
        let board = state
            .switch
            .store
            .get_whiteboard(wb_id)
            .map_err(|e| err_resp(StatusCode::NOT_FOUND, e.to_string()))?;
        let same_owner = if let Some(pid) = existing.project_id.as_deref() {
            board.summary.project_id.as_deref() == Some(pid) && board.summary.session_id.is_none()
        } else {
            board.summary.project_id.is_none()
                && board.summary.session_id.as_deref() == Some(existing.id.as_str())
        };
        if !same_owner || board.summary.archived_at.is_some() {
            return Err(err_resp(
                StatusCode::BAD_REQUEST,
                "Selected whiteboard is not active in this workspace.",
            ));
        }
    }
    let mut archived_at_patch: Option<Option<i64>> = None;
    let mut recovery_warnings = Vec::new();
    let _shell_cleanup;
    let _reservations;
    if let Some(archive) = body.archived {
        if archive && existing.archived_at.is_none() {
            for child in state
                .switch
                .store
                .list_side_chats(&session_id)
                .map_err(SwitchError::from)
                .map_err(map_switch_err)?
            {
                state.switch.cancel_all_in_session(&child.id).await;
            }
            let repo_root = state
                .switch
                .resolve_session_repo_root(&existing)
                .map_err(map_switch_err)?;
            _shell_cleanup = close_session_processes(&state, &session_id).await?;
            _reservations = match reserve_worktree_cleanup(&state, &session_id, &runtime).await {
                Ok(reservations) => reservations,
                Err(error) => {
                    state.switch.supervisor.reopen_session(&session_id).await;
                    return Err(error);
                }
            };
            match cleanup_session_checkouts(
                &repo_root,
                &session_id,
                &state.switch.app_paths.data_dir,
                CleanupIntent::Archive(&existing.title),
            )
            .await
            {
                Ok(locations) => recovery_warnings = locations,
                Err(error) => {
                    state.switch.supervisor.reopen_session(&session_id).await;
                    return Err(err_resp(
                        StatusCode::CONFLICT,
                        format!("Could not archive the session: {error}"),
                    ));
                }
            }
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            archived_at_patch = Some(Some(now_ms));
        } else if !archive && existing.archived_at.is_some() {
            if existing.isolation_mode == IsolationMode::WorktreePerMember {
                let repo_root = state
                    .switch
                    .resolve_session_repo_root(&existing)
                    .map_err(map_switch_err)?;
                let mut restored = existing.clone();
                if let Some(kind) = body.workspace_backend_override {
                    restored.workspace_backend_override = kind;
                }
                let vfs = if state
                    .switch
                    .workspace_backend_kind(&restored)
                    .map_err(map_switch_err)?
                    == mh_core::WorkspaceBackendKind::Vfs
                {
                    Some(
                        state
                            .switch
                            .vfs_options(&session_id, "_integration")
                            .await
                            .map_err(map_switch_err)?,
                    )
                } else {
                    None
                };
                let int = if mh_acp::ssh_worktrees::is_remote(&repo_root) {
                    mh_acp::ssh_worktrees::ensure_integration(
                        &repo_root,
                        &session_id,
                        &state.switch.app_paths.data_dir,
                    )
                    .await
                } else {
                    mh_acp::worktree::ensure_integration_with_backend(
                        &repo_root,
                        &session_id,
                        vfs.as_ref().map_or(
                            mh_acp::worktree::WorkspaceBackend::Native(Default::default()),
                            mh_acp::worktree::WorkspaceBackend::Vfs,
                        ),
                    )
                    .await
                }
                .map_err(|error| err_resp(StatusCode::CONFLICT, error.to_string()))?;
                let int_wt = dunce::simplified(&int.path).to_string_lossy().into_owned();
                state
                    .switch
                    .store
                    .update_session_git_state(
                        &session_id,
                        existing
                            .base_branch
                            .as_deref()
                            .or(int.base_branch.as_deref()),
                        existing
                            .base_commit_sha
                            .as_deref()
                            .or(Some(int.base_commit_sha.as_str())),
                        Some(&int.branch),
                        Some(&int_wt),
                        existing.isolation_mode,
                    )
                    .map_err(|error| {
                        err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
                    })?;
            }
            archived_at_patch = Some(None);
        }
    }

    let patched = state.switch.store.patch_session(
        &session_id,
        PatchSessionParams {
            title: body.title,
            orchestrator_member: body.orchestrator_member,
            confirm_before_dispatch: body.confirm_before_dispatch,
            auto_handoff_on_rate_limit: body.auto_handoff_on_rate_limit,
            max_hops: body.max_hops,
            permission_policy: body.permission_policy,
            working_summary: None,
            archived_at: archived_at_patch,
            pinned: body.pinned,
            guidance_mode: body.guidance_mode,
            check_command_override,
            workspace_backend_override: body.workspace_backend_override,
            active_whiteboard_id: body.active_whiteboard_id,
        },
    );
    if matches!(archived_at_patch, Some(Some(_))) && patched.is_err() {
        state.switch.supervisor.reopen_session(&session_id).await;
    }
    let sess = patched.map_err(|error| err_resp(StatusCode::BAD_REQUEST, error.to_string()))?;
    if matches!(
        (existing.permission_policy, sess.permission_policy),
        (
            PermissionPolicy::FullAccess,
            PermissionPolicy::ApproveForMe | PermissionPolicy::RequireApproval
        ) | (
            PermissionPolicy::ApproveForMe,
            PermissionPolicy::RequireApproval
        )
    ) {
        state.switch.cancel_all_in_session(&session_id).await;
    }
    recovery_warnings.extend(match archived_at_patch {
        Some(Some(_)) => {
            sync_harness_conversations(&state, &session_id, HarnessConversationAction::Archive)
                .await
        }
        Some(None) => {
            let warnings =
                sync_harness_conversations(&state, &session_id, HarnessConversationAction::Restore)
                    .await;
            state.switch.supervisor.reopen_session(&session_id).await;
            warnings
        }
        None => Vec::new(),
    });
    let _ = state.switch.events_tx.send(WsEvent::SessionUpdated {
        session: sess.clone(),
    });
    Ok(Json(
        json!({ "session": sess, "harness_warnings": recovery_warnings }),
    ))
}

pub(super) async fn sync_harness_conversations(
    state: &AppState,
    session_id: &str,
    action: HarnessConversationAction,
) -> Vec<String> {
    let verb = match action {
        HarnessConversationAction::Archive => "archive",
        HarnessConversationAction::Restore => "restore",
        HarnessConversationAction::Delete => "delete",
    };
    let references = match state.switch.store.list_harness_conversations(session_id) {
        Ok(references) => references,
        Err(error) => {
            tracing::warn!(%error, session_id, "Could not load recorded harness conversations");
            return vec![format!(
                "Couldn’t find the harness conversations to {verb}."
            )];
        }
    };
    let mut by_adapter = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (adapter, reference) in references {
        by_adapter.entry(adapter).or_default().push(reference);
    }
    let adapters = state.switch.config.read().await.adapters.clone();
    let mut warnings = Vec::new();
    for (id, references) in by_adapter {
        let Some(adapter) = adapters.get(&id) else {
            warnings.push(format!("Couldn’t {verb} conversations for @{id}."));
            continue;
        };
        if matches!(
            adapter.quota_provider.as_str(),
            "codex_local" | "claude_local"
        ) || (adapter.quota_provider == "google_local"
            && matches!(action, HarnessConversationAction::Delete))
        {
            let _activity = state
                .switch
                .supervisor
                .adapter_activity(&id)
                .await
                .write_owned()
                .await;
            let mut failed = false;
            for reference in &references {
                if update_harness_conversations(adapter, action, std::slice::from_ref(reference))
                    .await
                {
                    if let Err(error) = state
                        .switch
                        .store
                        .cancel_conversation_cleanup(&id, reference)
                    {
                        tracing::warn!(%error, %id, "Could not clear obsolete harness conversation retries");
                    }
                } else {
                    failed = true;
                    if let Err(error) = state.switch.store.enqueue_conversation_cleanup(
                        &id,
                        reference,
                        if matches!(action, HarnessConversationAction::Delete) {
                            "orphan"
                        } else {
                            "chat"
                        },
                        verb,
                        chrono::Utc::now().timestamp_millis() + 60_000,
                    ) {
                        tracing::warn!(%error, %id, "Could not queue a harness conversation retry");
                    }
                }
            }
            if failed {
                warnings.push(format!(
                    "{} couldn’t {verb} all linked conversations.",
                    adapter.display_name
                ));
            }
        } else if adapter.quota_provider == "google_local" {
            if matches!(action, HarnessConversationAction::Archive) {
                warnings.push(format!("The group chat was archived in Meta-Harness. {} keeps its native conversation available for restore.", adapter.display_name));
            }
        } else {
            warnings.push(format!(
                "{} keeps its own conversation history.",
                adapter.display_name
            ));
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orchestrator_patch_can_leave_set_or_clear_the_member() {
        for (body, expected) in [
            (json!({}), None),
            (json!({"orchestrator_member": null}), Some(None)),
            (
                json!({"orchestrator_member": "codex"}),
                Some(Some("codex".into())),
            ),
        ] {
            let patch: PatchSessionRequest = serde_json::from_value(body).unwrap();
            assert_eq!(patch.orchestrator_member, expected);
        }
    }
}
