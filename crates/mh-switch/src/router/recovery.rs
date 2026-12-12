use super::*;

impl SwitchEngine {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn recover_failed_worktree(
        &self,
        checkout: &VerifiedCheckout,
        session_id: &str,
        member: &SessionMember,
        use_user_git_identity: bool,
        project_root: &Path,
        work_cwd: &Path,
        rt: &SessionRuntime,
        epoch_at_start: u64,
        cancellation: &watch::Receiver<u64>,
    ) -> Result<Option<(String, VerifiedCheckout)>, SwitchError> {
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
                    &format!("turn_checkpoint_{}", uuid::Uuid::new_v4().simple()),
                    &fingerprint,
                    &format!("Recovered work from turn {previous}"),
                    Some((&member.handle, use_user_git_identity)),
                )
                .await?;
                if let Some(prepared) = prepared {
                    let current = verify_turn_checkout(project_root, work_cwd).await?;
                    let accepted = {
                        let epoch = rt.cancel_epoch.read().await;
                        let _guidance = rt.active_turn_cancellations.lock().await;
                        if *epoch != epoch_at_start || cancellation.has_changed().unwrap_or(true) {
                            return Err(SwitchError::Cancelled);
                        }
                        prepared.accept()
                    };
                    accepted.publish(&current).await?;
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
