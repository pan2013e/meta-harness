use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak, atomic::Ordering},
};

use mh_acp::{
    MemberWorktree,
    supervisor::IdleMemberObserver,
    worktree::{
        CowWorktreeOptions, WorkspaceBackend, dehydrate_merged_worktree,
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
            secret: self.member_bridge_token(session_id, &format!("vfs:{checkout}")),
            seed_dirs: self
                .store
                .get_session(session_id)
                .ok()
                .map(|session| self.cow_seeds(&session))
                .transpose()?
                .unwrap_or_default(),
        })
    }

    pub(crate) async fn worker_fs_policy(
        &self,
        session: &Session,
        root: &Path,
        cwd: &Path,
        read_only: bool,
    ) -> Result<Option<mh_acp::FsIsolationPolicy>, SwitchError> {
        let Some(boundary) = &self.remote_project_root else {
            return Ok(None);
        };
        let workspace_root = if root.starts_with(boundary) {
            boundary.clone()
        } else {
            root.to_owned()
        };
        let (common, git_dir) = if session.isolation_mode == IsolationMode::WorktreePerMember
            && !read_only
            && !mh_acp::ssh_worktrees::is_remote(root)
        {
            let (common, git_dir) = mh_acp::worktree::scoped_git_directories(cwd).await?;
            (Some(common), Some(git_dir))
        } else {
            (None, None)
        };
        let managed_refs =
            PathBuf::from("refs/heads/mh").join(mh_acp::sanitize_ref_component(&session.id));
        Ok(Some(mh_acp::FsIsolationPolicy {
            read_only_workspace: read_only,
            workspace_root,
            writable_worktree: (!read_only).then(|| cwd.to_owned()),
            branch_refs_dir: common.as_ref().map(|dir| dir.join(&managed_refs)),
            branch_logs_dir: common
                .as_ref()
                .map(|dir| dir.join("logs").join(&managed_refs)),
            git_common_dir: common,
            allowed_profile_dir: None,
            data_dir: self.app_paths.data_dir.clone(),
            worktree_git_dir: git_dir,
        }))
    }

    pub fn set_open_shell_check(
        &self,
        has_open_shell: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) {
        let _ = self.open_shells.set(Box::new(has_open_shell));
    }

    pub async fn session_workspace(&self, session: &Session) -> Result<PathBuf, SwitchError> {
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
        let runtime = self.runtime(&session.id).await;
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
        let runtime = self.runtime(session_id).await;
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
        if self.supervisor.has_member_client(session_id, handle).await {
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
            dehydrate_merged_worktree(&root, &executor, branch).await?;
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
            let runtime = self.runtime(&session.id).await;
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
                    dehydrate_merged_worktree(&root, Path::new(path), branch).await?;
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
