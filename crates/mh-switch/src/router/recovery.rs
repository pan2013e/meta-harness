use super::*;

impl SwitchEngine {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn recover_failed_worktree(
        self: &Arc<Self>,
        checkout: &VerifiedCheckout,
        session: &Session,
        chain_id: &str,
        integration_write: bool,
        member: &SessionMember,
        use_user_git_identity: bool,
        project_root: &Path,
        work_cwd: &Path,
        rt: &SessionRuntime,
        epoch_at_start: u64,
        cancellation: &watch::Receiver<u64>,
    ) -> Result<Option<(String, VerifiedCheckout)>, SwitchError> {
        let session_id = session.id.as_str();
        Ok({
            let data = &self.app_paths.data_dir;
            if let Some((previous, fingerprint)) =
                matching_worktree_recovery(checkout, data, |id| {
                    let trajectory = self.store.get_trajectory(id).ok()?;
                    (trajectory.session_id == session_id
                        && trajectory.member_handle == member.handle
                        && matches!(
                            trajectory.status,
                            TurnStatus::Failed | TurnStatus::Cancelled
                        ))
                    .then_some(trajectory.started_at)
                })
                .await?
            {
                self.supervisor
                    .stop_member_for_git_recovery(session_id, &member.handle)
                    .await?;
                let prepared = prepare_worktree_checkpoint(
                    checkout,
                    data,
                    &format!(
                        "turn_cp_{}",
                        &uuid::Uuid::new_v4().simple().to_string()[..16]
                    ),
                    &fingerprint,
                    &format!("Recovered work from turn {previous}"),
                    Some((&member.handle, use_user_git_identity)),
                )
                .await?;
                if let Some(prepared) = prepared {
                    let current = verify_turn_checkout(project_root, work_cwd).await?;
                    let commit = prepared.candidate().to_owned();
                    let accepted = {
                        let epoch = rt.cancel_epoch.read().await;
                        let _guidance = rt.active_turn_cancellations.lock().await;
                        if *epoch != epoch_at_start || cancellation.has_changed().unwrap_or(true) {
                            return Err(SwitchError::Cancelled);
                        }
                        prepared.accept()
                    };
                    accepted.publish(&current).await?;
                    if integration_write && let Some(branch) = session.integration_branch.as_deref()
                    {
                        if let Ok(report) = get_session_diff_summary(
                            project_root,
                            work_cwd,
                            session.base_branch.as_deref(),
                            session.base_commit_sha.as_deref(),
                            branch,
                        )
                        .await
                        {
                            let _ = self.events_tx.send(WsEvent::GitBranchUpdated {
                                commit: None,
                                session_id: session.id.clone(),
                                integration_branch: branch.to_owned(),
                                ahead_commits: report.ahead_commits,
                                diff_stat: report.diff_stat,
                            });
                        }
                        self.schedule_check(
                            session,
                            chain_id,
                            work_cwd,
                            branch,
                            commit,
                            Some(current.head()),
                            &member.handle,
                            true,
                        )
                        .await;
                    }
                    if let Err(error) = remove_consumed_worktree_stage(&current, data, &previous) {
                        warn!(%error, "Could not remove the consumed worktree fingerprint stage");
                    }
                    let refreshed = verify_turn_checkout(project_root, work_cwd).await?;
                    Some((previous, refreshed))
                } else {
                    None
                }
            } else {
                None
            }
        })
    }
}
