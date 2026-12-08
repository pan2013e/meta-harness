use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use mh_acp::supervisor::{HarnessConversationAction, update_harness_conversations};
use mh_acp::worktree::{clean_worktree_head, reset_worktree_to_sha};
use mh_acp::{
    MemberSpawnSpec, ensure_member_worktree, ensure_session_integration_worktree,
    prune_session_worktrees,
};
use mh_core::{IsolationMode, Session};
use tokio::sync::{Mutex, RwLock};
use tracing::warn;

use crate::{SwitchEngine, SwitchError};

impl SwitchEngine {
    pub async fn native_fork_available(&self, id: &str, adapter: &mh_core::AdapterConfig) -> bool {
        let _activity = self
            .supervisor
            .adapter_activity(id)
            .await
            .read_owned()
            .await;
        let cwd = &self.app_paths.workspaces_dir;
        if tokio::fs::create_dir_all(cwd).await.is_err() {
            return false;
        }
        let Ok((policy, _)) = self
            .worker_fs_policy_for_checkout("ephemeral", IsolationMode::SharedCwd, cwd, cwd, true)
            .await
        else {
            return false;
        };
        self.supervisor
            .native_fork_available(adapter, cwd, policy)
            .await
    }

    pub async fn fork_native_conversation(
        &self,
        session: &mh_store::CreateSessionParams,
        root: &Path,
        adapter_id: &str,
        adapter: mh_core::AdapterConfig,
        native_id: &str,
    ) -> Result<String, SwitchError> {
        let session_id = session.id.as_deref().ok_or_else(|| {
            SwitchError::Validation("The new session must have a workspace identifier.".into())
        })?;
        let cwd = session
            .integration_wt_path
            .as_deref()
            .map_or(root, Path::new);
        let _activity = self
            .supervisor
            .adapter_activity(adapter_id)
            .await
            .read_owned()
            .await;
        let (fs_isolation, _) = self
            .worker_fs_policy_for_checkout(session_id, session.isolation_mode, root, cwd, true)
            .await?;
        let scope = mh_core::AccessScopeSpec {
            read_only: true,
            ..Default::default()
        };
        let effective_scope = mh_core::EffectiveAccessScope::resolve(&scope, &Default::default())
            .map_err(|error| SwitchError::Validation(error.to_string()))?;
        let profile = adapter.profile_dir.clone();
        let forked = self
            .supervisor
            .fork_member(
                MemberSpawnSpec {
                    effective_scope,
                    fs_isolation,
                    session_id: session_id.to_owned(),
                    member_handle: adapter_id.to_owned(),
                    adapter_id: adapter_id.to_owned(),
                    adapter,
                    project_root: root.to_owned(),
                    member_worktree: cwd.to_owned(),
                    skill_read_roots: Vec::new(),
                    permission_policy: mh_core::PermissionPolicy::RequireApproval,
                    existing_acp_session_id: None,
                    startup_deadline: Some(
                        tokio::time::Instant::now() + std::time::Duration::from_secs(30),
                    ),
                    startup_cancel: None,
                    extra_env: Vec::new(),
                    mcp_bridge_spec: None,
                    orchestrator_mcp_tools: false,
                    rules: Arc::new(RwLock::new(Vec::new())),
                },
                native_id,
            )
            .await;
        self.supervisor.remove_member(session_id, adapter_id).await;
        let forked = forked?;
        let reference = mh_acp::store_profile_session(profile.as_deref(), &forked);
        if forked.eq_ignore_ascii_case(native_id)
            || self
                .store
                .native_session_references(adapter_id)?
                .contains(&reference)
        {
            return Err(mh_acp::AcpError::InvalidSessionFork.into());
        }
        Ok(reference)
    }

    pub async fn fork_group_chat(&self, source_id: &str) -> Result<Session, SwitchError> {
        self.fork_group_chat_at(source_id, None).await
    }

    pub async fn fork_group_chat_at(
        &self,
        source_id: &str,
        through_seq: Option<i64>,
    ) -> Result<Session, SwitchError> {
        let runtime = self.runtime(source_id).await?;
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        let source = self.store.get_session(source_id)?;
        if let Some(seq) = through_seq
            && !self
                .store
                .list_messages(source_id, Some(seq.saturating_add(1)), 1)?
                .iter()
                .any(|message| message.seq == seq)
        {
            return Err(SwitchError::NotFound(
                "The selected chat message is no longer available.".into(),
            ));
        }
        if source.archived_at.is_some() {
            return Err(SwitchError::Validation(
                "Restore the source session before forking it.".into(),
            ));
        }
        if source.isolation_mode != IsolationMode::WorktreePerMember || source.project_id.is_none()
        {
            return Err(SwitchError::Validation(
                "Forking requires a Git-backed project session.".into(),
            ));
        }
        let mut members = self.store.list_members(source_id)?;
        // Hold every member's turn lock through the snapshot so no native context moves.
        let _members = {
            let mut locks = runtime.member_locks.lock().await;
            members
                .iter()
                .map(|member| {
                    Arc::clone(
                        locks
                            .entry(member.handle.clone())
                            .or_insert_with(|| Arc::new(Mutex::new(()))),
                    )
                    .try_lock_owned()
                    .map_err(|_| {
                        SwitchError::Validation(
                            "Wait for the agents to finish before forking the session.".into(),
                        )
                    })
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        let _checkout = runtime.integration_checkout.write().await;
        let root = self.resolve_session_repo_root(&source)?;
        let ssh = mh_acp::ssh_worktrees::is_remote(&root);
        if ssh {
            self.restore_integration_checkout(&source, &root).await?;
        }
        let source_path = source
            .integration_wt_path
            .as_deref()
            .map(Path::new)
            .ok_or_else(|| {
                SwitchError::Validation("The source has no integration checkout.".into())
            })?;
        let integration_head = {
            let _git = runtime.git_merge_lock.lock().await;
            clean_worktree_head(source_path).await?
        };
        let adapters = self.config.read().await.adapters.clone();
        let id = format!("s_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let mut created_conversations: HashMap<String, Vec<String>> = HashMap::new();
        let result = async {
            let mut fresh_contexts = Vec::new();
            let integration = if ssh {
                mh_acp::ssh_worktrees::ensure_integration(&root, &id, &self.app_paths.data_dir)
                    .await?
            } else {
                ensure_session_integration_worktree(&root, &id).await?
            };
            reset_worktree_to_sha(&integration.path, &integration_head).await?;
            for member in &mut members {
                let previous_path = member.worktree_path.as_deref().map(Path::new);
                let (branch, cwd) = match previous_path {
                    Some(path) if path != source_path => {
                        self.validate_stored_checkout(
                            path,
                            &mh_acp::worktree::member_worktree_path(
                                &root,
                                source_id,
                                &member.handle,
                            ),
                        )?;
                        if ssh && let Some(branch) = &source.integration_branch {
                            self.ensure_executor_checkout(&source, &root, branch, &member.handle)
                                .await?;
                        }
                        let sha = clean_worktree_head(path).await?;
                        let worktree = if ssh {
                            mh_acp::ssh_worktrees::ensure_member(
                                &root,
                                &id,
                                &integration.branch,
                                &member.handle,
                                &self.app_paths.data_dir,
                            )
                            .await?
                        } else {
                            ensure_member_worktree(&root, &id, &integration.branch, &member.handle)
                                .await?
                        };
                        reset_worktree_to_sha(&worktree.path, &sha).await?;
                        (worktree.branch, worktree.path)
                    }
                    _ => (integration.branch.clone(), integration.path.clone()),
                };
                if through_seq.is_some() {
                    member.acp_session_id = None;
                    member.last_seen_msg_seq = 0;
                } else if let Some(reference) = &member.acp_session_id {
                    let _adapter_use = self
                        .supervisor
                        .adapter_activity(&member.adapter_id)
                        .await
                        .read_owned()
                        .await;
                    let adapter = adapters.get(&member.adapter_id).cloned().ok_or_else(|| {
                        SwitchError::Validation(format!(
                            "The harness for @{} is unavailable.",
                            member.handle
                        ))
                    })?;
                    let profile_dir = adapter.profile_dir.clone();
                    let acp_source =
                        mh_acp::resume_profile_session(profile_dir.as_deref(), reference)
                            .ok_or_else(|| {
                                SwitchError::Validation(format!(
                                    "Select @{}'s original harness profile before forking.",
                                    member.handle
                                ))
                            })?;
                    let effective_scope =
                        mh_core::EffectiveAccessScope::resolve(&member.access, &Default::default())
                            .map_err(|error| SwitchError::Validation(error.to_string()))?;
                    let mut fork_session = source.clone();
                    fork_session.id.clone_from(&id);
                    let fs_isolation = self
                        .worker_fs_policy(&fork_session, &root, &cwd, effective_scope.read_only)
                        .await?;
                    let spec = MemberSpawnSpec {
                        effective_scope,
                        fs_isolation,
                        session_id: id.clone(),
                        member_handle: member.handle.clone(),
                        adapter_id: member.adapter_id.clone(),
                        adapter,
                        project_root: root.clone(),
                        member_worktree: cwd.clone(),
                        skill_read_roots: Vec::new(),
                        permission_policy: source.permission_policy,
                        existing_acp_session_id: None,
                        startup_deadline: None,
                        startup_cancel: None,
                        extra_env: Vec::new(),
                        // The bridge is attached when the committed fork is first opened.
                        mcp_bridge_spec: None,
                        orchestrator_mcp_tools: false,
                        rules: Arc::new(RwLock::new(Vec::new())),
                    };
                    match self.supervisor.fork_member(spec, &acp_source).await {
                        Ok(forked) => {
                            let forked =
                                mh_acp::store_profile_session(profile_dir.as_deref(), &forked);
                            created_conversations
                                .entry(member.adapter_id.clone())
                                .or_default()
                                .push(forked.clone());
                            member.acp_session_id = Some(forked);
                        }
                        Err(mh_acp::AcpError::SessionForkUnsupported(_)) => {
                            fresh_contexts.push(format!("@{}", member.handle));
                            member.acp_session_id = None;
                            member.last_seen_msg_seq = 0;
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
                member.session_id.clone_from(&id);
                member.worktree_branch = Some(branch);
                member.worktree_path = Some(dunce::simplified(&cwd).to_string_lossy().into_owned());
            }
            Ok(self.store.save_session_fork_at(
                source_id,
                &id,
                &integration.branch,
                &integration.path.to_string_lossy(),
                &members,
                &fresh_contexts,
                through_seq,
            )?)
        }
        .await;
        if result.is_err() {
            self.supervisor.reset_session_clients(&id).await;
            for (adapter_id, references) in created_conversations {
                if let Some(adapter) = adapters.get(&adapter_id) {
                    update_harness_conversations(
                        adapter,
                        HarnessConversationAction::Delete,
                        &references,
                    )
                    .await;
                }
            }
            if let Err(error) = prune_session_worktrees(&root, &id).await {
                warn!(%error, "Could not remove the discarded fork's worktrees");
            }
        }
        result
    }
}
