use super::*;
use mh_acp::{AgentGitHubGrant, worktree::worker_git::PublishPrRequest};

pub(super) struct ActivePrPublication {
    pub(super) stage: WorkerGitStage,
    pub(super) checkout: VerifiedCheckout,
    pub(super) grant: AgentGitHubGrant,
    pub(super) serial: Mutex<()>,
}

impl SwitchEngine {
    pub(crate) async fn publish_managed_pr(
        &self,
        session: &Session,
        caller: &str,
        turn: &ActiveMemberTurn,
        args: Value,
    ) -> Result<Value, SwitchError> {
        let Some(context) = &turn.pr_publication else {
            return Err(SwitchError::Validation(
                "PR publishing requires an unrestricted managed turn with agent GitHub access."
                    .into(),
            ));
        };
        let request: PublishPrRequest = serde_json::from_value(args)
            .map_err(|error| SwitchError::Validation(format!("Invalid PR request: {error}")))?;
        let branch = request.branch.clone();
        let mut cancelled = turn.cancellation.clone();
        let publish = async {
            let _lease = context.serial.lock().await;
            self.require_active_mcp_turn(&session.id, caller, Some(turn))
                .await?;
            if self.supervisor.agent_github_generation() != Some(context.grant.generation) {
                return Err(SwitchError::Validation(
                    "Agent GitHub access was revoked.".into(),
                ));
            }
            let root = self.resolve_session_repo_root(session)?;
            let verified = verify_turn_checkout(&root, &turn.workspace).await?;
            if verified.checkout() != context.checkout.checkout()
                || verified.git_dir() != context.checkout.git_dir()
            {
                return Err(SwitchError::Validation(
                    "The managed checkout changed before publishing the PR.".into(),
                ));
            }
            Ok::<_, SwitchError>(
                context
                    .stage
                    .publish_pr(&verified, &context.grant, request)
                    .await?,
            )
        };
        let _paused = turn.activity.pause();
        let published = tokio::select! {
            biased;
            result = tokio::time::timeout(Duration::from_secs(120), publish) => {
                result.map_err(|_| SwitchError::Validation("GitHub publishing timed out. Check the remote branch before retrying.".into()))??
            }
            _ = cancelled.changed() => return Err(SwitchError::Validation(format!("Publication stopped. Check branch {branch} and its PR before retrying. The push may have completed."))),
        };
        // Persist an observed remote outcome even if Stop arrives just after GitHub acknowledged it.
        let result = serde_json::to_value(&published).map_err(std::io::Error::other)?;
        let payload = json!({
            "title": "Published pull request",
            "tool": "git_publish_pr",
            "status": "completed",
            "pull_request": result,
        });
        let record = || -> Result<(), SwitchError> {
            for event in self.store.append_trajectory_events(
                &turn.turn_id,
                &[(TrajectoryEventKind::ToolCall, payload)],
            )? {
                let _ = self.events_tx.send(WsEvent::TrajectoryEvent {
                    session_id: session.id.clone(),
                    turn_id: turn.turn_id.clone(),
                    event,
                });
            }
            let message = self.store.append_message(NewMessageParams {
                id: None,
                session_id: session.id.clone(),
                chain_id: turn.chain_id.clone(),
                parent_msg_id: None,
                sender_kind: SenderKind::System,
                sender_id: "git-broker".into(),
                recipients: vec![caller.into()],
                kind: MessageKind::MergeNotice,
                content: format!(
                    "@{caller} published a pull request from {} into {}.",
                    published.branch, published.base
                ),
                turn_id: Some(turn.turn_id.clone()),
                metadata: json!({"git_published_pr": result}),
            })?;
            let _ = self.events_tx.send(WsEvent::ChatMessageCreated { message });
            Ok(())
        };
        if let Err(error) = record() {
            warn!(%error, "Could not record the published PR");
            let mut result = result;
            result["warning"] =
                json!("PR published. Could not record the result in local chat history.");
            return Ok(result);
        }
        Ok(result)
    }
}
