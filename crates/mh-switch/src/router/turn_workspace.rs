use super::*;
use mh_acp::worktree::{
    capture_scoped_workspace,
    worker_git::{
        RecoveredWorkerBranch, interrupted_worker_branch, restore_interrupted_worker_branch,
    },
};

pub(super) struct TurnWorkspaceInput<'a> {
    pub(super) session_id: &'a str,
    pub(super) chain_id: &'a str,
    pub(super) session: &'a Session,
    pub(super) member: &'a mut SessionMember,
    pub(super) side_parent: Option<&'a Session>,
    pub(super) project_root: &'a Path,
    pub(super) previous_cwd: Option<&'a str>,
    pub(super) purpose: &'a TurnPurpose,
    pub(super) context: &'a TurnContext,
    pub(super) access: &'a mh_core::EffectiveAccessScope,
    pub(super) is_orchestrator_context: bool,
    pub(super) uses_integration: bool,
    pub(super) integration_write: bool,
    pub(super) runtime: &'a SessionRuntime,
    pub(super) workspace_runtime: &'a SessionRuntime,
    pub(super) epoch_at_start: u64,
    pub(super) cancellation: &'a watch::Receiver<u64>,
}

pub(super) struct PreparedTurnWorkspace {
    pub(super) work_cwd: PathBuf,
    pub(super) work_branch: Option<String>,
    pub(super) temporary_checkout: bool,
    pub(super) managed_local: bool,
    pub(super) visible_turn: bool,
    pub(super) fs_isolation: Option<mh_acp::FsIsolationPolicy>,
    pub(super) verified: Option<VerifiedCheckout>,
    pub(super) turn_id: String,
    pub(super) recovered_worktree: Option<String>,
    pub(super) protected_baseline: Option<Arc<ScopedWorkspaceBaseline>>,
    pub(super) current_private_resume: Option<PrivateTurnResume>,
    pub(super) restored_branch: Option<RecoveredWorkerBranch>,
    pub(super) worker_git_stage: Option<WorkerGitStage>,
}

impl SwitchEngine {
    pub(super) async fn prepare_turn_workspace(
        self: &Arc<Self>,
        input: TurnWorkspaceInput<'_>,
    ) -> Result<PreparedTurnWorkspace, SwitchError> {
        let TurnWorkspaceInput {
            session_id,
            chain_id,
            session,
            member,
            side_parent,
            project_root,
            previous_cwd,
            purpose,
            context,
            access,
            is_orchestrator_context,
            uses_integration,
            integration_write,
            runtime,
            workspace_runtime,
            epoch_at_start,
            cancellation,
        } = input;
        let (work_cwd, work_branch) = if let Some(parent) = side_parent {
            (self.session_workspace(parent).await?, None)
        } else {
            self.prepare_member_cwd(
                session,
                project_root,
                member,
                is_orchestrator_context || access.read_only,
            )
            .await?
        };
        if matches!(purpose, TurnPurpose::SketchboardPlan)
            && let Some(branch) = session.integration_branch.as_deref()
        {
            mh_acp::worktree::sync_member_worktree(&work_cwd, branch).await?;
        }
        let temporary_checkout = side_parent.is_none()
            && access.read_only
            && uses_integration
            && ((!is_orchestrator_context && !member.access.read_only)
                || previous_cwd
                    .map(Path::new)
                    .is_some_and(|previous| previous != dunce::simplified(&work_cwd))
                || (member.worktree_branch.is_some() && member.worktree_branch != work_branch));
        let managed_local = session.isolation_mode == IsolationMode::WorktreePerMember
            && !mh_acp::ssh_worktrees::is_remote(project_root);
        let visible_turn = !matches!(
            purpose,
            TurnPurpose::MemoryCuration | TurnPurpose::PeerConsult { .. }
        );
        let (mut fs_isolation, checked_workspace) = self
            .prepare_worker_fs_policy(
                side_parent.unwrap_or(session),
                project_root,
                &work_cwd,
                access.read_only || !visible_turn,
            )
            .await?;
        self.configure_agent_development(
            fs_isolation.as_mut(),
            session_id,
            &member.handle,
            purpose,
            access,
        )
        .await?;
        let mut verified = if managed_local {
            let checkout = match checked_workspace {
                Some(checkout) => checkout,
                None => verify_turn_checkout(project_root, &work_cwd).await?,
            };
            checkout.require_managed_head()?;
            Some(checkout)
        } else {
            None
        };
        if integration_write {
            let unfinished_merge = if let Some(checkout) = &verified {
                tokio::fs::try_exists(checkout.git_dir().join("MERGE_HEAD")).await?
            } else {
                mh_acp::worktree::worktree_has_merge(&work_cwd).await?
            };
            if unfinished_merge {
                return Err(SwitchError::Validation("Finish or abort the integration worktree's existing merge before starting another turn.".into()));
            }
        }
        let resume_git = context.private_git();
        let turn_id = match context {
            TurnContext::PlanTask(_, turn_id) => turn_id.clone(),
            TurnContext::WorkflowTask(task) => task.turn_id.clone(),
            _ => format!("turn_{}", uuid::Uuid::new_v4().simple()),
        };
        let use_user_git_identity = session
            .project_id
            .as_deref()
            .map(|project| self.store.get_project(project))
            .transpose()?
            .is_some_and(|project| project.use_user_git_identity);
        let private_git = cfg!(target_os = "linux")
            && fs_isolation.is_some()
            && !access.read_only
            && visible_turn;
        let recovered_worktree = if let Some(checkout) = verified.as_ref()
            && private_git
            && resume_git.is_none()
            && !access.has_restrictions()
        {
            self.recover_failed_worktree(
                checkout,
                session,
                chain_id,
                integration_write,
                member,
                use_user_git_identity,
                project_root,
                &work_cwd,
                runtime,
                epoch_at_start,
                cancellation,
            )
            .await?
            .map(|(previous, refreshed)| {
                verified = Some(refreshed);
                previous
            })
        } else {
            None
        };
        // An existing worktree may have been recorded with an alias in its parent path.
        let scope_cwd = verified
            .as_ref()
            .map_or(work_cwd.as_path(), |checkout| checkout.checkout());
        let private_checkout = verified.as_ref().filter(|_| private_git);
        if let Some(recovery) = resume_git
            && (private_checkout.is_none_or(|checkout| checkout.checkout() != recovery.checkout)
                || (access.has_restrictions() && !recovery.scoped))
        {
            return Err(self.private_resume_error(
                recovery,
                "The previous turn's private checkout is unavailable.",
            ));
        }
        let scratch = self.app_paths.data_dir.join("tmp");
        let mut recovery_material = None;
        #[cfg(target_os = "linux")]
        let isolated_side_chat = side_parent.is_some()
            && mh_acp::signal_scope::workers_scoped()
            && fs_isolation
                .as_ref()
                .is_some_and(|policy| policy.read_only_workspace);
        #[cfg(not(target_os = "linux"))]
        let isolated_side_chat = false;
        let protected_baseline = if let Some(recovery) = resume_git.filter(|resume| resume.scoped) {
            let checkout = private_checkout.ok_or_else(|| {
                self.private_resume_error(recovery, "The original checkout could not be verified.")
            })?;
            let retained = runtime
                .retained_private_baselines
                .lock()
                .await
                .get(&recovery.baseline_id)
                .cloned();
            if let Some(baseline) = retained
                && recovery.member_access == member.access
            {
                Some(baseline)
            } else if let Some(head) = &recovery.clean_head {
                Some(Arc::new(
                    ScopedWorkspaceBaseline::from_clean_verified_checkout(checkout, head, &scratch)
                        .await
                        .map_err(|error| self.private_resume_error(recovery, &error.to_string()))?,
                ))
            } else {
                return Err(self.private_resume_error(
                    recovery,
                    "The original rollback baseline or write scope is unavailable.",
                ));
            }
        } else if isolated_side_chat {
            // Landlock and broker policy keep this checkout read-only from initialization onward.
            None
        } else if access.read_only && uses_integration {
            // Concurrent readers must restore from the same pre-turn snapshot.
            // A nested consult can use it without waiting for the caller's turn.
            let mut shared = workspace_runtime.read_only_scope.lock().await;
            if let Some(baseline) = shared.upgrade() {
                Some(baseline)
            } else {
                let baseline =
                    Arc::new(capture_scoped_workspace(scope_cwd, access, &scratch).await?);
                *shared = Arc::downgrade(&baseline);
                Some(baseline)
            }
        } else if access.has_restrictions() || (private_checkout.is_some() && resume_git.is_none())
        {
            let mut baseline = capture_scoped_workspace(scope_cwd, access, &scratch).await?;
            if visible_turn && access.has_restrictions() && private_checkout.is_some() {
                recovery_material = baseline.retain_recovery().await?;
            }
            Some(Arc::new(baseline))
        } else {
            None
        };
        let current_private_resume = private_checkout.map(|checkout| {
            let mut recovery = resume_git.cloned().unwrap_or_else(|| PrivateTurnResume {
                stage_id: turn_id.clone(),
                baseline_id: turn_id.clone(),
                checkout: checkout.checkout().to_owned(),
                initially_dirty: protected_baseline
                    .as_ref()
                    .is_some_and(|baseline| baseline.initially_dirty()),
                scoped: access.has_restrictions(),
                member_access: member.access.clone(),
                clean_head: protected_baseline
                    .as_ref()
                    .and_then(|baseline| baseline.clean_head())
                    .map(str::to_owned),
                recovery_material,
            });
            recovery.stage_id.clone_from(&turn_id);
            recovery
        });
        let mut restored_branch = None;
        let worker_git_stage = if let (Some(checkout), Some(policy)) =
            (private_checkout, fs_isolation.as_mut())
        {
            let data = &self.app_paths.data_dir;
            if let Some(recovery) = resume_git
                && interrupted_worker_branch(checkout, data, &recovery.stage_id)?
            {
                self.supervisor
                    .stop_member_for_git_recovery(session_id, &member.handle)
                    .await?;
                restored_branch = restore_interrupted_worker_branch(
                    checkout,
                    data,
                    session_id,
                    &recovery.stage_id,
                    !recovery.initially_dirty && !recovery.scoped && !uses_integration,
                )
                .await
                .map_err(|error| self.private_resume_error(recovery, &error.to_string()))?;
            }
            let stage = WorkerGitStage::prepare_with_github_origin(
                checkout,
                &self.app_paths.data_dir,
                &turn_id,
                resume_git
                    .filter(|_| restored_branch.is_none())
                    .map(|recovery| recovery.stage_id.as_str()),
                policy.github.is_some(),
            )
            .await
            .map_err(|error| match resume_git {
                Some(recovery) => self.private_resume_error(recovery, &error.to_string()),
                None => SwitchError::Acp(error),
            })?;
            stage
                .configure_author(&member.handle, use_user_git_identity)
                .await
                .map_err(|error| match resume_git {
                    Some(recovery) => self.private_resume_error(recovery, &error.to_string()),
                    None => SwitchError::Acp(error),
                })?;
            policy.worker_git = Some(stage.launch_policy());
            if let (Some(recovery), Some(baseline)) = (&current_private_resume, &protected_baseline)
                && visible_turn
                && recovery.scoped
            {
                runtime
                    .retained_private_baselines
                    .lock()
                    .await
                    .insert(recovery.baseline_id.clone(), Arc::clone(baseline));
                runtime
                    .private_baseline_revision
                    .fetch_add(1, Ordering::Release);
            }
            Some(stage)
        } else {
            None
        };

        Ok(PreparedTurnWorkspace {
            work_cwd,
            work_branch,
            temporary_checkout,
            managed_local,
            visible_turn,
            fs_isolation,
            verified,
            turn_id,
            recovered_worktree,
            protected_baseline,
            current_private_resume,
            restored_branch,
            worker_git_stage,
        })
    }

    async fn prepare_member_cwd(
        &self,
        session: &Session,
        project_root: &Path,
        member: &mut SessionMember,
        is_orchestrator_context: bool,
    ) -> Result<(PathBuf, Option<String>), SwitchError> {
        if session.isolation_mode == IsolationMode::SharedCwd {
            return Ok((project_root.to_path_buf(), None));
        }

        let int = self
            .restore_integration_checkout(session, project_root)
            .await?;

        if is_orchestrator_context {
            return Ok((int.1, Some(int.0)));
        }

        let m_wt = self
            .ensure_executor_checkout(session, project_root, &int.0, &member.handle)
            .await?;
        member.worktree_branch = Some(m_wt.branch.clone());
        member.worktree_path = Some(dunce::simplified(&m_wt.path).to_string_lossy().into_owned());
        Ok((m_wt.path, Some(m_wt.branch)))
    }
}
