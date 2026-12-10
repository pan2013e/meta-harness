use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak, atomic::Ordering},
};

use mh_acp::{
    MemberWorktree,
    supervisor::IdleMemberObserver,
    worktree::{
        CowWorktreeOptions, WorkspaceBackend, dehydrate_worktree_with_storage,
        ensure_integration_with_backend, ensure_member_with_backend, member_worktree_path,
    },
};
use mh_core::{IsolationMode, Project, ProjectKind, Session, WorkspaceBackendKind};

use crate::{SwitchEngine, SwitchError};

pub(crate) struct WorkspaceReaper(pub Weak<SwitchEngine>);
pub(crate) type OpenShellCheck = Box<dyn Fn(&str) -> bool + Send + Sync>;

#[async_trait::async_trait]
impl IdleMemberObserver for WorkspaceReaper {
    async fn member_hibernated(&self, session_id: &str, handle: &str) {
        if let Some(engine) = self.0.upgrade()
            && let Err(error) = engine.dehydrate_executor(session_id, handle).await
        {
            tracing::debug!(%error, %session_id, %handle, "Could not dehydrate executor checkout");
        }
    }
}

impl SwitchEngine {
    pub fn allow_ssh_projects(&self) -> Result<(), SwitchError> {
        if self.remote_project_root.is_some()
            && std::env::var_os("MH_ALLOW_REMOTE_SSH").as_deref() != Some("1".as_ref())
        {
            return Err(SwitchError::Validation(
                "The container operator has disabled outbound SSH projects.".into(),
            ));
        }
        Ok(())
    }

    pub fn project_workspace_root(&self, project: &Project) -> Result<PathBuf, SwitchError> {
        let root = self.project_local_storage_root(project)?;
        if project.kind == ProjectKind::Local {
            return Ok(root);
        }
        let target = project
            .ssh_target
            .as_deref()
            .ok_or_else(|| SwitchError::Validation("Missing SSH target.".into()))?;
        let path = project
            .ssh_remote_path
            .as_deref()
            .ok_or_else(|| SwitchError::Validation("Missing SSH repository path.".into()))?;
        mh_acp::ssh_worktrees::register(
            &root,
            target,
            path,
            &self.self_exe,
            &self.app_paths.data_dir,
        )?;
        Ok(root)
    }

    pub fn project_local_storage_root(&self, project: &Project) -> Result<PathBuf, SwitchError> {
        if project.kind == ProjectKind::Local {
            return self.project_directory(&project.root_path);
        }
        self.allow_ssh_projects()?;
        let root = dunce::canonicalize(&project.root_path)?;
        let parent = dunce::canonicalize(self.app_paths.workspaces_dir.join("ssh-projects"))?;
        if root.parent() != Some(parent.as_path()) {
            return Err(SwitchError::Validation(
                "Invalid managed SSH project directory.".into(),
            ));
        }
        Ok(root)
    }

    pub fn workspace_backend_kind(
        &self,
        session: &Session,
    ) -> Result<WorkspaceBackendKind, SwitchError> {
        let project = session
            .project_id
            .as_deref()
            .map(|id| self.store.get_project(id))
            .transpose()?;
        if project
            .as_ref()
            .is_some_and(|project| project.kind == ProjectKind::Ssh)
        {
            return Ok(WorkspaceBackendKind::Vfs);
        }
        Ok(session
            .workspace_backend_override
            .or_else(|| project.map(|project| project.workspace_backend))
            .unwrap_or_default())
    }

    pub async fn vfs_options(
        &self,
        session_id: &str,
        checkout: &str,
    ) -> Result<mh_acp::virtual_worktrees::VfsWorktreeOptions, SwitchError> {
        let base = self.internal_mcp_url.read().await;
        let monitor_url = base
            .strip_suffix("/internal/mcp")
            .map(|prefix| format!("{prefix}/internal/vfs"))
            .ok_or_else(|| {
                SwitchError::Validation(
                    "The local virtual filesystem listener is unavailable.".into(),
                )
            })?;
        Ok(mh_acp::virtual_worktrees::VfsWorktreeOptions {
            data_dir: self.app_paths.data_dir.clone(),
            self_exe: self.self_exe.clone(),
            monitor_url,
            secret: self.workspace_capability(b"vfs-monitor\0", session_id, checkout),
            seed_dirs: self
                .store
                .get_session(session_id)
                .ok()
                .map(|session| self.cow_seeds(&session))
                .transpose()?
                .unwrap_or_default(),
        })
    }

    pub(crate) async fn harness_scratch(
        &self,
        adapter_id: &str,
    ) -> Result<(std::path::PathBuf, Option<mh_acp::FsIsolationPolicy>), SwitchError> {
        let cwd = self
            .app_paths
            .harness_scratch_dir(adapter_id)
            .map_err(mh_acp::AcpError::from)?;
        let (mut policy, _) = self
            .worker_fs_policy_for_checkout("ephemeral", IsolationMode::SharedCwd, &cwd, &cwd, true)
            .await?;
        if let Some(policy) = &mut policy {
            policy.harness_scratch = Some(cwd.clone());
        }
        Ok((cwd, policy))
    }

    pub(crate) async fn worker_fs_policy(
        &self,
        session: &Session,
        root: &Path,
        cwd: &Path,
        read_only: bool,
    ) -> Result<Option<mh_acp::FsIsolationPolicy>, SwitchError> {
        self.prepare_worker_fs_policy(session, root, cwd, read_only)
            .await
            .map(|(policy, _)| policy)
    }

    pub(crate) async fn prepare_worker_fs_policy(
        &self,
        session: &Session,
        root: &Path,
        cwd: &Path,
        read_only: bool,
    ) -> Result<
        (
            Option<mh_acp::FsIsolationPolicy>,
            Option<mh_acp::worktree::VerifiedCheckout>,
        ),
        SwitchError,
    > {
        self.worker_fs_policy_for_checkout(
            &session.id,
            session.isolation_mode,
            root,
            cwd,
            read_only,
        )
        .await
    }

    pub(crate) async fn worker_fs_policy_for_checkout(
        &self,
        session_id: &str,
        isolation_mode: IsolationMode,
        root: &Path,
        cwd: &Path,
        read_only: bool,
    ) -> Result<
        (
            Option<mh_acp::FsIsolationPolicy>,
            Option<mh_acp::worktree::VerifiedCheckout>,
        ),
        SwitchError,
    > {
        let Some(boundary) = &self.remote_project_root else {
            return Ok((None, None));
        };
        let mut verified = None;
        let mut policy = mh_acp::FsIsolationPolicy {
            read_only_workspace: read_only,
            workspace_root: root.to_owned(),
            workspace_boundaries: vec![boundary.clone(), self.app_paths.workspaces_dir.clone()],
            writable_worktree: (!read_only).then(|| cwd.to_owned()),
            worker_git: None,
            github: None,
            tool_cache: None,
            shared_tool_cache: None,
            git_common_dir: None,
            harness_home: None,
            harness_scratch: None,
            allowed_profile_dir: None,
            ssh_config_dir: None,
            data_dir: self.app_paths.data_dir.clone(),
            worktree_git_dir: None,
        };
        if isolation_mode == IsolationMode::WorktreePerMember
            && !mh_acp::ssh_worktrees::is_remote(root)
            && (!read_only || cwd.join(".git").exists())
        {
            let (common, git_dir) = if cwd == root && read_only {
                mh_acp::worktree::scoped_git_directories(cwd).await?
            } else {
                let checkout = mh_acp::worktree::verify_managed_checkout(root, cwd).await?;
                let already_isolated = checkout.has_isolated_worker_ref();
                if !read_only {
                    checkout.require_managed_head()?;
                    if !already_isolated {
                        mh_acp::worktree::isolate_worker_git_branch(cwd, session_id).await?;
                    }
                }
                let directories = (
                    checkout.common_dir().to_owned(),
                    checkout.git_dir().to_owned(),
                );
                if read_only || already_isolated {
                    verified = Some(checkout);
                }
                directories
            };
            policy.git_common_dir = Some(common);
            policy.worktree_git_dir = Some(git_dir);
        }
        Ok((Some(policy), verified))
    }

    pub(crate) async fn post_merge_fs_policy(
        &self,
        session: &Session,
        cwd: &Path,
    ) -> Result<Option<mh_acp::FsIsolationPolicy>, SwitchError> {
        if self.remote_project_root.is_none() {
            return Ok(None);
        }
        let root = self.resolve_session_repo_root(session)?;
        let mut policy = self.worker_fs_policy(session, &root, cwd, false).await?;
        if let Some(policy) = &mut policy {
            if cfg!(target_os = "linux") && policy.git_common_dir.is_some() {
                let verified = mh_acp::worktree::verify_managed_checkout(&root, cwd).await?;
                let id = format!("check-{}", uuid::Uuid::new_v4().simple());
                let stage = mh_acp::worktree::worker_git::WorkerGitStage::prepare(
                    &verified,
                    &self.app_paths.data_dir,
                    &id,
                    None,
                )
                .await?;
                policy.worker_git = Some(stage.launch_policy());
            }
            policy.workspace_boundaries.push(root);
            policy.workspace_root = cwd.to_owned();
        }
        Ok(policy)
    }

    pub fn set_open_shell_check(
        &self,
        has_open_shell: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) {
        let _ = self.open_shells.set(Box::new(has_open_shell));
    }

    pub fn has_open_workspace_shell(&self, session_id: &str) -> bool {
        self.open_shells
            .get()
            .is_some_and(|check| check(session_id))
    }

    pub async fn session_workspace(&self, session: &Session) -> Result<PathBuf, SwitchError> {
        let parent = session
            .side_chat_parent_id
            .as_deref()
            .map(|id| self.store.get_session(id))
            .transpose()?;
        let session = parent.as_ref().unwrap_or(session);
        if session.archived_at.is_some() {
            return Err(SwitchError::Validation(
                "Restore the session before opening its workspace.".into(),
            ));
        }
        let root = self.resolve_session_repo_root(session)?;
        match session.isolation_mode {
            IsolationMode::WorktreePerMember => {
                Ok(self.restore_integration_checkout(session, &root).await?.1)
            }
            IsolationMode::SharedCwd if root.is_dir() => Ok(root),
            IsolationMode::SharedCwd => Err(SwitchError::NotFound(
                "The session workspace is unavailable.".into(),
            )),
        }
    }

    pub(crate) async fn restore_integration_checkout(
        &self,
        session: &Session,
        root: &Path,
    ) -> Result<(String, PathBuf), SwitchError> {
        let runtime = self.runtime(&session.id).await?;
        runtime
            .last_workspace_use
            .store(chrono::Utc::now().timestamp_millis(), Ordering::Release);
        let _restore = runtime.workspace_restore.lock().await;
        let current = self.store.get_session(&session.id)?;
        if current.archived_at.is_some() {
            return Err(SwitchError::Cancelled);
        }
        if mh_acp::ssh_worktrees::is_remote(root) {
            if let (Some(branch), Some(path)) =
                (&current.integration_branch, &current.integration_wt_path)
                && mh_acp::ssh_worktrees::lookup(Path::new(path)).is_some()
            {
                return Ok((branch.clone(), PathBuf::from(path)));
            }
            let checkout = mh_acp::ssh_worktrees::ensure_integration(
                root,
                &current.id,
                &self.app_paths.data_dir,
            )
            .await?;
            return Ok((checkout.branch, checkout.path));
        }
        let kind = self.workspace_backend_kind(&current)?;
        if let (Some(branch), Some(path)) =
            (&current.integration_branch, &current.integration_wt_path)
        {
            let path = Path::new(path);
            let mounted = mh_acp::virtual_worktrees::workspace(path).is_some();
            if path.join(".git").is_file()
                && ((kind == WorkspaceBackendKind::Vfs && mounted)
                    || (kind == WorkspaceBackendKind::Native
                        && !mounted
                        && !mh_acp::virtual_worktrees::has_virtual_backing(path)))
            {
                return Ok((branch.clone(), path.to_owned()));
            }
        }
        let seeds = self.cow_seeds(&current)?;
        let enabled = self.config.read().await.git.enable_os_cow_reflinks;
        let vfs = if kind == WorkspaceBackendKind::Vfs {
            Some(self.vfs_options(&current.id, "_integration").await?)
        } else {
            None
        };
        let checkout = ensure_integration_with_backend(
            root,
            &current.id,
            vfs.as_ref().map_or(
                WorkspaceBackend::Native(CowWorktreeOptions {
                    enabled,
                    seed_dirs: &seeds,
                }),
                WorkspaceBackend::Vfs,
            ),
        )
        .await?;
        let checkout_path = dunce::simplified(&checkout.path).to_string_lossy();
        self.store.update_session_git_state(
            &current.id,
            current
                .base_branch
                .as_deref()
                .or(checkout.base_branch.as_deref()),
            current
                .base_commit_sha
                .as_deref()
                .or(Some(&checkout.base_commit_sha)),
            Some(&checkout.branch),
            Some(checkout_path.as_ref()),
            IsolationMode::WorktreePerMember,
        )?;
        Ok((checkout.branch, checkout.path))
    }

    pub async fn ensure_executor_checkout(
        &self,
        session: &Session,
        root: &Path,
        integration_branch: &str,
        handle: &str,
    ) -> Result<MemberWorktree, SwitchError> {
        self.validate_managed_path(&member_worktree_path(root, &session.id, handle))?;
        if mh_acp::ssh_worktrees::is_remote(root) {
            return Ok(mh_acp::ssh_worktrees::ensure_member(
                root,
                &session.id,
                integration_branch,
                handle,
                &self.app_paths.data_dir,
            )
            .await?);
        }
        let seeds = self.cow_seeds(session)?;
        let enabled = self.config.read().await.git.enable_os_cow_reflinks;
        let vfs = if self.workspace_backend_kind(session)? == WorkspaceBackendKind::Vfs {
            Some(self.vfs_options(&session.id, handle).await?)
        } else {
            None
        };
        Ok(ensure_member_with_backend(
            root,
            &session.id,
            integration_branch,
            handle,
            vfs.as_ref().map_or(
                WorkspaceBackend::Native(CowWorktreeOptions {
                    enabled,
                    seed_dirs: &seeds,
                }),
                WorkspaceBackend::Vfs,
            ),
        )
        .await?)
    }

    fn cow_seeds(&self, session: &Session) -> Result<Vec<String>, SwitchError> {
        session
            .project_id
            .as_deref()
            .map(|project| {
                self.store
                    .get_project(project)
                    .map(|project| project.cow_seed_dirs)
            })
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(Into::into)
    }

    async fn dehydrate_executor(&self, session_id: &str, handle: &str) -> Result<(), SwitchError> {
        if !self.config.read().await.git.dehydrate_idle_executors
            || self
                .open_shells
                .get()
                .is_some_and(|check| check(session_id))
        {
            return Ok(());
        }
        let runtime = self.runtime(session_id).await?;
        let member_lock = Arc::clone(
            runtime
                .member_locks
                .lock()
                .await
                .entry(handle.to_owned())
                .or_default(),
        );
        let Ok(_member) = member_lock.try_lock() else {
            return Ok(());
        };
        if self.supervisor.has_member_client(session_id, handle).await
            || self.supervisor.session_has_worker_scope(session_id)
        {
            return Ok(());
        }
        let session = self.store.get_session(session_id)?;
        if session.archived_at.is_some()
            || session.isolation_mode != IsolationMode::WorktreePerMember
        {
            return Ok(());
        }
        let root = self.resolve_session_repo_root(&session)?;
        if mh_acp::ssh_worktrees::is_remote(&root) {
            return Ok(());
        }
        let Some(branch) = session.integration_branch.as_deref() else {
            return Ok(());
        };
        let executor = member_worktree_path(&root, session_id, handle);
        self.validate_managed_path(&executor)?;
        let member = self.store.get_member(session_id, handle)?;
        if let (Some(path), Ok(expected)) = (
            member.worktree_path.as_deref(),
            dunce::canonicalize(&executor),
        ) && dunce::canonicalize(path).is_ok_and(|actual| actual == expected)
        {
            dehydrate_worktree_with_storage(
                &root,
                &executor,
                branch,
                Some(&self.app_paths.data_dir),
            )
            .await?;
        }
        Ok(())
    }

    pub async fn dehydrate_idle_integrations(
        &self,
        has_open_pty: impl Fn(&str) -> bool,
    ) -> Result<(), SwitchError> {
        let ttl = self.config.read().await.git.idle_integration_ttl_hours;
        if ttl == 0 {
            return Ok(());
        }
        let age = i64::try_from(ttl.saturating_mul(3_600_000)).unwrap_or(i64::MAX);
        let cutoff = chrono::Utc::now().timestamp_millis().saturating_sub(age);
        for session in self.store.list_all_sessions(false)? {
            if session.isolation_mode != IsolationMode::WorktreePerMember
                || session.updated_at > cutoff
            {
                continue;
            }
            let runtime = if let Some(runtime) = self.get_runtime(&session.id).await {
                runtime
            } else {
                // After a restart a dormant session may still have a physical
                // checkout to dehydrate. Reserve an actual checkout only.
                let Some(path) = session.integration_wt_path.as_deref().map(Path::new) else {
                    continue;
                };
                if !path.is_dir() || has_open_pty(&session.id) {
                    continue;
                }
                let Ok(runtime) = self.runtime(&session.id).await else {
                    continue;
                };
                runtime
            };
            let Ok(_lifecycle) = runtime.lifecycle_lock.try_lock() else {
                continue;
            };
            let members = self.store.list_members(&session.id)?;
            let member_guards = {
                let mut locks = runtime.member_locks.lock().await;
                members
                    .iter()
                    .map(|member| {
                        Arc::clone(locks.entry(member.handle.clone()).or_default()).try_lock_owned()
                    })
                    .collect::<Result<Vec<_>, _>>()
            };
            let Ok(_members) = member_guards else {
                continue;
            };
            let Ok(_checkout) = runtime.integration_checkout.try_write() else {
                continue;
            };
            let Ok(_restore) = runtime.workspace_restore.try_lock() else {
                continue;
            };
            if has_open_pty(&session.id)
                || self.supervisor.session_has_worker_scope(&session.id)
                || runtime.last_workspace_use.load(Ordering::Acquire) > cutoff
                || self.store.get_session(&session.id)?.updated_at > cutoff
            {
                continue;
            }
            if let (Some(path), Some(branch)) =
                (&session.integration_wt_path, &session.integration_branch)
            {
                let result = async {
                    let root = self.resolve_session_repo_root(&session)?;
                    if mh_acp::ssh_worktrees::is_remote(&root) {
                        return Ok(());
                    }
                    dehydrate_worktree_with_storage(
                        &root,
                        Path::new(path),
                        branch,
                        Some(&self.app_paths.data_dir),
                    )
                    .await?;
                    Ok::<_, SwitchError>(())
                }
                .await;
                if let Err(error) = result {
                    tracing::debug!(%error, session_id = %session.id, "Could not dehydrate integration checkout");
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mh_acp::{
        AcpSupervisor, QuotaTracker,
        worktree::{create_session_integration_worktree, init_git_repo, scoped_git_directories},
    };
    use mh_core::{AppConfig, AppPaths, PermissionPolicy};
    use mh_store::{CreateSessionParams, Store};

    #[tokio::test]
    async fn workspace_capabilities_separate_purposes_sessions_and_subjects() {
        let fixture = tempfile::tempdir().unwrap();
        let switch = SwitchEngine::new_with_workspace_root(
            AppConfig::default(),
            Store::open_in_memory().unwrap(),
            AcpSupervisor::new(300),
            Arc::new(QuotaTracker::new()),
            PathBuf::new(),
            String::new(),
            "fixture-bridge-secret".into(),
            AppPaths {
                config_dir: fixture.path().join("config"),
                data_dir: fixture.path().join("data"),
                workspaces_dir: fixture.path().join("standalone"),
            },
            None,
        );

        let token = switch.member_bridge_token("session", "reviewer");
        assert_eq!(switch.member_bridge_token("session", "reviewer"), token);
        assert_ne!(switch.member_bridge_token("session-two", "reviewer"), token);
        assert_ne!(switch.member_bridge_token("session", "another"), token);
        assert_ne!(
            switch.workspace_capability(b"vfs-monitor\0", "session", "reviewer"),
            token
        );
    }

    #[tokio::test]
    async fn remote_workers_scope_git_writes_to_the_session_and_prepare_the_active_reflog() {
        let fixture = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(fixture.path()).unwrap();
        let boundary = base.join("projects");
        let root = boundary.join("project");
        std::fs::create_dir_all(&root).unwrap();
        init_git_repo(&root).await.unwrap();
        assert!(
            std::process::Command::new("git")
                .current_dir(&root)
                .args(["config", "core.logAllRefUpdates", "false"])
                .status()
                .unwrap()
                .success()
        );
        let integration = create_session_integration_worktree(&root, "session")
            .await
            .unwrap();
        let sibling = create_session_integration_worktree(&root, "sibling")
            .await
            .unwrap();
        let (common, git_dir) = scoped_git_directories(&integration.path).await.unwrap();
        let flat = integration.branch.clone();
        let nested = "refs/heads/mh/session/worktrees/integration/head";
        let store = Store::open_in_memory().unwrap();
        let project = store
            .upsert_project("project", root.to_str().unwrap(), true)
            .unwrap();
        let session = store
            .create_session(CreateSessionParams {
                id: Some("session".into()),
                project_id: Some(project.id),
                title: "Session".into(),
                base_branch: integration.base_branch,
                base_commit_sha: Some(integration.base_commit_sha),
                integration_branch: Some(integration.branch),
                integration_wt_path: Some(integration.path.to_string_lossy().into_owned()),
                isolation_mode: IsolationMode::WorktreePerMember,
                orchestrator_member: None,
                confirm_before_dispatch: false,
                max_hops: 6,
                permission_policy: PermissionPolicy::RequireApproval,
            })
            .unwrap();
        let switch = SwitchEngine::new_with_workspace_root(
            AppConfig::default(),
            store,
            AcpSupervisor::new(300),
            Arc::new(QuotaTracker::new()),
            PathBuf::new(),
            String::new(),
            String::new(),
            AppPaths {
                config_dir: base.join("config"),
                data_dir: base.join("data"),
                workspaces_dir: base.join("standalone"),
            },
            Some(boundary.clone()),
        );

        let worker = switch
            .worker_fs_policy(&session, &root, &integration.path, false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(worker.workspace_root, root);
        assert!(worker.workspace_boundaries.contains(&boundary));
        assert!(worker.worker_git.is_none());
        assert_eq!(worker.git_common_dir, Some(common));
        assert_eq!(worker.worktree_git_dir, Some(git_dir));

        let check = switch
            .post_merge_fs_policy(&session, &integration.path)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(check.workspace_root, integration.path);
        assert_eq!(check.writable_worktree, Some(integration.path));
        assert!(check.workspace_boundaries.contains(&root));
        let git_value = |args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap()
        };
        let alias = git_value(&["symbolic-ref", &format!("refs/heads/{flat}")]);
        assert_eq!(String::from_utf8_lossy(&alias.stdout).trim(), nested);
        mh_acp::prune_session_worktree_checkouts(&root, "session")
            .await
            .unwrap();
        let restored = mh_acp::ensure_session_integration_worktree(&root, "session")
            .await
            .unwrap();
        assert_eq!(restored.branch, flat);
        switch
            .worker_fs_policy(&session, &root, &restored.path, false)
            .await
            .unwrap();
        assert_eq!(
            mh_acp::worktree::scoped_git_branch(&restored.path)
                .await
                .unwrap(),
            Path::new(nested)
        );
        mh_acp::prune_session_worktrees(&root, "session")
            .await
            .unwrap();
        assert!(
            !git_value(&["show-ref", "--verify", "--quiet", nested])
                .status
                .success()
        );
        assert!(
            !git_value(&[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{flat}")
            ])
            .status
            .success()
        );
        assert!(
            git_value(&[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{}", sibling.branch)
            ])
            .status
            .success()
        );
    }
}
