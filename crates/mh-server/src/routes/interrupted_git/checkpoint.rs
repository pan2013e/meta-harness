use super::*;
use mh_acp::worktree::worker_git::{WorktreeFingerprint, prepare_worktree_checkpoint};
use mh_core::{ChatMessage, MessageKind, SenderKind};
use mh_store::NewMessageParams;

pub async fn checkpoint(
    State(state): State<AppState>,
    Path((id, notice)): Path<(String, String)>,
) -> ApiResult<ChatMessage> {
    tokio::spawn(async move {
        let engine = &state.switch;
        let runtime = engine.runtime(&id).await.map_err(map_switch_err)?;
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        let session = engine.store.get_session(&id).map_err(SwitchError::from).map_err(map_switch_err)?;
        if session.archived_at.is_some()
            || session.side_chat_parent_id.is_some()
            || session.isolation_mode != IsolationMode::WorktreePerMember
            || engine.has_open_workspace_shell(&id)
        {
            return Err(err_resp(StatusCode::CONFLICT, "Open the original chat and close its workspace shell before checkpointing changes."));
        }
        let message = engine.store.get_message(&notice).map_err(SwitchError::from).map_err(map_switch_err)?;
        if message.session_id != id
            || message.kind != MessageKind::MergeNotice
            || message.sender_kind != SenderKind::System
            || message.sender_id != "git-broker"
            || message.metadata["existing_workspace_changes"] != true
            || message.metadata["forked_history"] == true
        {
            return Err(err_resp(StatusCode::NOT_FOUND, "No checkpoint offer matches this message."));
        }
        let expected: WorktreeFingerprint = serde_json::from_value(message.metadata["checkpoint_fingerprint"].clone())
            .map_err(|_| err_resp(StatusCode::NOT_FOUND, "This checkpoint offer is unavailable."))?;
        let member = message.recipients.first()
            .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "The checkout owner is unavailable."))?;
        let members = engine.store.list_members(&id).map_err(SwitchError::from).map_err(map_switch_err)?;
        if !members.iter().any(|candidate| &candidate.handle == member) {
            return Err(err_resp(StatusCode::NOT_FOUND, "The checkout owner is unavailable."));
        }
        let _leases = runtime.try_reserve_idle_checkouts(members.iter().map(|member| member.handle.as_str()))
            .map_err(|reason| err_resp(StatusCode::CONFLICT, reason))?;
        let _merge = runtime.git_merge_lock.lock().await;
        let repo = engine.resolve_session_repo_root(&session).map_err(map_switch_err)?;
        if mh_acp::ssh_worktrees::is_remote(&repo) {
            return Err(err_resp(StatusCode::CONFLICT, "This checkpoint requires a local Git worktree."));
        }
        let integration = message.metadata["checkpoint_integration"] == true;
        let path = if integration {
            integration_worktree_path(&repo, &id)
        } else {
            member_worktree_path(&repo, &id, member)
        };
        let before = verify_managed_checkout(&repo, &path).await.map_err(SwitchError::from).map_err(map_switch_err)?;
        if WorktreeFingerprint::capture(&before).await.map_err(SwitchError::from).map_err(map_switch_err)?.as_ref() != Some(&expected) {
            return Err(err_resp(StatusCode::CONFLICT, "The checkout changed since this offer. Review its current changes before checkpointing."));
        }
        engine.supervisor.stop_member_for_git_recovery(&id, member).await
            .map_err(SwitchError::from).map_err(map_switch_err)?;
        let verified = verify_managed_checkout(&repo, &path).await.map_err(SwitchError::from).map_err(map_switch_err)?;
        let use_user_identity = session.project_id.as_deref()
            .map(|project| engine.store.get_project(project)).transpose()
            .map_err(SwitchError::from).map_err(map_switch_err)?
            .is_some_and(|project| project.use_user_git_identity);
        let checkpoint = prepare_worktree_checkpoint(
            &verified,
            &engine.app_paths.data_dir,
            &format!("turn_cp_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]),
            &expected,
            "Checkpoint workspace changes",
            Some((member, use_user_identity)),
        ).await.map_err(SwitchError::from).map_err(map_switch_err)?
            .ok_or_else(|| err_resp(StatusCode::CONFLICT, "The checkout changed since this offer. Review its current changes before checkpointing."))?;
        let commit = checkpoint.candidate().to_owned();
        let current = verify_managed_checkout(&repo, &path).await.map_err(SwitchError::from).map_err(map_switch_err)?;
        checkpoint.publish(&current).await.map_err(SwitchError::from).map_err(map_switch_err)?;
        if integration
            && let Some(branch) = session.integration_branch.as_deref()
            && let Ok(diff) = mh_acp::get_session_diff_summary(
                &repo, &path, session.base_branch.as_deref(), session.base_commit_sha.as_deref(), branch,
            ).await
        {
            let _ = engine.events_tx.send(WsEvent::GitBranchUpdated {
                commit: None,
                session_id: id.clone(),
                integration_branch: branch.to_owned(),
                ahead_commits: diff.ahead_commits,
                diff_stat: diff.diff_stat,
            });
        }
        // Peer synchronization takes the member registry lock held by the reservation.
        drop(_merge);
        drop(_leases);
        if integration && let Some(branch) = session.integration_branch.as_deref() {
            engine.after_integration_commit(&session, &message.chain_id, &path, branch, commit.clone(), Some(current.head()), member).await;
        }
        let saved = engine.store.append_message(NewMessageParams {
            id: None,
            session_id: id,
            chain_id: message.chain_id,
            parent_msg_id: Some(notice.clone()),
            sender_kind: SenderKind::System,
            sender_id: "git-broker".into(),
            recipients: vec![member.clone()],
            kind: MessageKind::MergeNotice,
            content: format!("Saved workspace changes in commit {}.", &commit[..12]),
            turn_id: message.turn_id,
            metadata: json!({"checkpoint_for": notice, "checkpoint_commit": commit}),
        }).map_err(SwitchError::from).map_err(map_switch_err)?;
        let _ = engine.events_tx.send(WsEvent::ChatMessageCreated { message: saved.clone() });
        Ok(Json(saved))
    })
    .await
    .map_err(|error| err_resp(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}
