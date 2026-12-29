use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use mh_acp::{get_head_sha, run_post_merge_check, sync_member_worktree};
use mh_core::{
    GitCheckOutcome, GitCheckStatus, MessageKind, SenderKind, Session, TurnModelSelection, WsEvent,
};
use mh_store::NewMessageParams;
use serde_json::json;

use crate::{SwitchEngine, SwitchError, UserMessageContext};

fn fix_message_id(session_id: &str, commit: &str) -> uuid::Uuid {
    let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
    digest.update(b"meta-harness:check-fix:v1\0");
    digest.update(session_id.as_bytes());
    digest.update(b"\0");
    digest.update(commit.as_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest.finish().as_ref()[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

#[derive(Default)]
pub(crate) struct GitCheckController {
    generation: u64,
    pending: Option<tokio::task::AbortHandle>,
    pending_chain_id: Option<String>,
    fix_requested: Option<String>,
}

impl GitCheckController {
    pub(crate) fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending_chain_id = None;
        if let Some(pending) = self.pending.take() {
            pending.abort();
        }
    }

    pub(crate) fn pending_chain(&self) -> Option<&str> {
        self.pending
            .as_ref()
            .filter(|pending| !pending.is_finished())?;
        self.pending_chain_id.as_deref()
    }
}

impl Drop for GitCheckController {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct PendingCheck {
    session_id: String,
    chain_id: String,
    checkout: PathBuf,
    branch: String,
    command: String,
    report: GitCheckStatus,
}

impl SwitchEngine {
    #[allow(clippy::too_many_arguments)]
    pub async fn after_integration_commit(
        self: &Arc<Self>,
        session: &Session,
        chain_id: &str,
        checkout: &Path,
        branch: &str,
        commit: String,
        previous_head: Option<&str>,
        member: &str,
    ) {
        self.schedule_check(
            session,
            chain_id,
            checkout,
            branch,
            commit,
            previous_head,
            member,
            false,
        )
        .await;
    }

    async fn record_saved_revision(
        &self,
        session: &Session,
        commit: &str,
        previous_head: Option<&str>,
        chain_id: &str,
    ) -> Result<(), SwitchError> {
        let repo = self.resolve_session_repo_root(session)?;
        if mh_acp::ssh_worktrees::is_remote(&repo) || previous_head == Some(commit) {
            return Ok(());
        }
        mh_acp::worktree::versions::retain_revision(&repo, &session.id, commit).await?;
        self.store
            .record_session_version(&session.id, commit, previous_head, chain_id)?;
        Ok(())
    }

    // A recovered turn already owns the integration checkout. Finish checking
    // its published files before the next prompt can modify the same checkout.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn schedule_check(
        self: &Arc<Self>,
        session: &Session,
        chain_id: &str,
        checkout: &Path,
        branch: &str,
        commit: String,
        previous_head: Option<&str>,
        member: &str,
        holds_checkout: bool,
    ) {
        if let Err(error) = self
            .record_saved_revision(session, &commit, previous_head, chain_id)
            .await
        {
            tracing::warn!(%error, "Could not retain the saved workspace revision");
        }
        let decision = self.effective_check_command(&session.id);
        let Ok(command) = decision else {
            if let Err(error) = decision {
                tracing::warn!(%error, "Could not read post-merge check settings");
            }
            return;
        };
        let Some(runtime) = self.get_runtime(&session.id).await else {
            return;
        };
        let mut controller = runtime.git_check.lock().await;
        if get_head_sha(checkout).await.as_deref() != Some(commit.as_str()) {
            return;
        }
        controller.cancel();
        let Some(command) = command else {
            drop(controller);
            self.sync_idle_peers(&session.id, checkout, branch, member)
                .await;
            return;
        };
        let command_sha256 = hex::encode(ring::digest::digest(
            &ring::digest::SHA256,
            command.as_bytes(),
        ));
        let check = PendingCheck {
            session_id: session.id.clone(),
            chain_id: chain_id.to_owned(),
            checkout: checkout.to_owned(),
            branch: branch.to_owned(),
            command,
            report: GitCheckStatus {
                commit_sha: commit,
                chain_id: Some(chain_id.to_owned()),
                command_sha256: Some(command_sha256),
                status: GitCheckOutcome::Running,
                summary: "Running the post-merge check.".into(),
                output_excerpt: String::new(),
                last_member: member.to_owned(),
            },
        };
        let engine = Arc::clone(self);
        let generation = controller.generation;
        controller.pending_chain_id = Some(chain_id.to_owned());
        let task = tokio::spawn(async move {
            if let Err(error) = engine
                .run_git_check(check, generation, holds_checkout)
                .await
            {
                tracing::warn!(%error, "Could not complete the post-merge check");
            }
        });
        controller.pending = Some(task.abort_handle());
        drop(controller);
        if holds_checkout {
            let _ = task.await;
        }
    }

    pub(super) fn effective_check_command(
        &self,
        session_id: &str,
    ) -> Result<Option<String>, SwitchError> {
        let session = self.store.get_session(session_id)?;
        let command = match session.check_command_override {
            Some(command) => Some(command),
            None => session
                .project_id
                .as_deref()
                .map(|id| {
                    self.store
                        .get_project(id)
                        .map(|project| project.check_command)
                })
                .transpose()?
                .flatten(),
        };
        Ok(command.filter(|command| !command.trim().is_empty()))
    }

    async fn run_git_check(
        &self,
        mut check: PendingCheck,
        generation: u64,
        holds_checkout: bool,
    ) -> Result<(), SwitchError> {
        if !holds_checkout {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let Some(runtime) = self.get_runtime(&check.session_id).await else {
            return Ok(());
        };
        {
            let controller = runtime.git_check.lock().await;
            if controller.generation != generation
                || get_head_sha(&check.checkout).await.as_deref() != Some(&check.report.commit_sha)
            {
                return Ok(());
            }
            self.publish_git_check(&check)?;
        }
        // No Git lock or workspace-edit reservation is held while the check runs.
        let session = self.store.get_session(&check.session_id)?;
        let outcome = match self.post_merge_fs_policy(&session, &check.checkout).await {
            Ok(policy) => run_post_merge_check(
                &check.checkout,
                &check.command,
                policy
                    .as_ref()
                    .map(|policy| (self.self_exe.as_path(), policy)),
            )
            .await
            .map_err(SwitchError::from),
            Err(error) => Err(error),
        };
        let (status, summary, output) = match outcome {
            Ok((0, output)) => (
                GitCheckOutcome::Passed,
                "Post-merge check passed.".into(),
                output,
            ),
            Ok((status, output)) => (
                GitCheckOutcome::Failed,
                format!("Post-merge check exited with status {status}."),
                output,
            ),
            Err(error) => (
                GitCheckOutcome::Failed,
                "Could not complete the post-merge check.".into(),
                error.to_string(),
            ),
        };
        let _publication = if holds_checkout {
            None
        } else {
            // Save, commit and discard enter the lifecycle gate before testing
            // for an active turn. Give result publication the same lock order
            // so its short read reservation cannot look like an active agent.
            loop {
                let lifecycle = runtime.lifecycle_lock.lock().await;
                if let Ok(checkout) = runtime.integration_checkout.try_read() {
                    break Some((checkout, lifecycle));
                }
                // A real writer can run for a whole turn. Never hold up the
                // session or a file operation while waiting for that writer.
                drop(lifecycle);
                drop(runtime.integration_checkout.read().await);
            }
        };
        let _git = runtime.git_merge_lock.lock().await;
        let mut controller = runtime.git_check.lock().await;
        if controller.generation != generation
            || get_head_sha(&check.checkout).await.as_deref() != Some(&check.report.commit_sha)
        {
            return Ok(());
        }
        check.report.status = status;
        check.report.summary = summary;
        check.report.output_excerpt = output;
        self.publish_git_check(&check)?;
        controller.pending = None;
        controller.pending_chain_id = None;
        drop(controller);
        let metadata = if status == GitCheckOutcome::Passed {
            json!({
                "kind":"post_merge_check_passed", "commit_sha":check.report.commit_sha,
                "command_sha256":check.report.command_sha256, "last_member":check.report.last_member,
            })
        } else {
            json!({
                "kind":"post_merge_check_failed", "commit_sha":check.report.commit_sha,
                "command_sha256":check.report.command_sha256,
                "last_member":check.report.last_member, "command":check.command,
                "output_excerpt":check.report.output_excerpt,
            })
        };
        let notice = self.store.append_message(NewMessageParams {
            id: None,
            session_id: check.session_id.clone(),
            chain_id: check.chain_id,
            parent_msg_id: None,
            sender_kind: SenderKind::System,
            sender_id: "git-broker".into(),
            recipients: Vec::new(),
            kind: MessageKind::MergeNotice,
            content: check.report.summary,
            turn_id: None,
            metadata,
        });
        if let Ok(message) = &notice {
            let _ = self.events_tx.send(WsEvent::ChatMessageCreated {
                message: message.clone(),
            });
        }
        if status == GitCheckOutcome::Passed {
            self.sync_idle_peers(
                &check.session_id,
                &check.checkout,
                &check.branch,
                &check.report.last_member,
            )
            .await;
        }
        notice?;
        Ok(())
    }

    fn publish_git_check(&self, check: &PendingCheck) -> Result<(), SwitchError> {
        self.store
            .set_last_git_check(&check.session_id, &check.report)?;
        let _ = self.events_tx.send(WsEvent::GitCheckUpdated {
            session_id: check.session_id.clone(),
            check: check.report.clone(),
        });
        Ok(())
    }

    async fn sync_idle_peers(
        &self,
        session_id: &str,
        checkout: &Path,
        branch: &str,
        exclude: &str,
    ) {
        if !self.config.read().await.git.sync_idle_worktrees_after_merge {
            return;
        }
        let Ok(members) = self.store.list_members(session_id) else {
            return;
        };
        let Some(runtime) = self.get_runtime(session_id).await else {
            return;
        };
        for member in members {
            if let Some(path) = member.worktree_path.as_deref().map(Path::new)
                && member.handle != exclude
                && path != checkout
                && (path.join(".git").is_file() || mh_acp::ssh_worktrees::lookup(path).is_some())
            {
                let lock = Arc::clone(
                    runtime
                        .member_locks
                        .lock()
                        .await
                        .entry(member.handle.clone())
                        .or_default(),
                );
                if let Ok(_idle) = lock.try_lock()
                    && let Err(error) = sync_member_worktree(path, branch).await
                {
                    tracing::warn!(%error, member = %member.handle, "Could not sync peer worktree");
                }
            }
        }
    }

    pub async fn request_check_fix(
        self: &Arc<Self>,
        session_id: &str,
        commit_sha: &str,
    ) -> Result<mh_core::ChatMessage, SwitchError> {
        let engine = Arc::clone(self);
        let session_id = session_id.to_owned();
        let commit_sha = commit_sha.to_owned();
        tokio::spawn(async move { engine.submit_check_fix(&session_id, &commit_sha).await })
            .await
            .map_err(std::io::Error::other)?
    }

    async fn submit_check_fix(
        self: &Arc<Self>,
        session_id: &str,
        commit_sha: &str,
    ) -> Result<mh_core::ChatMessage, SwitchError> {
        let session = self.store.get_session(session_id)?;
        let check = session
            .last_check_status
            .as_ref()
            .filter(|check| {
                check.status == GitCheckOutcome::Failed && check.commit_sha == commit_sha
            })
            .ok_or_else(|| {
                SwitchError::Validation(
                    "This check no longer describes the latest failed commit.".into(),
                )
            })?;
        let workspace = self.session_workspace(&session).await?;
        if get_head_sha(&workspace).await.as_deref() != Some(commit_sha) {
            return Err(SwitchError::Validation(
                "The integration branch changed since this check.".into(),
            ));
        }
        let members = self.store.list_members(session_id)?;
        let available = self.available_members(&members).await;
        let target = if available.contains(&check.last_member) {
            check.last_member.as_str()
        } else if session
            .orchestrator_member
            .as_deref()
            .is_some_and(|handle| available.contains(handle))
        {
            "orchestrator"
        } else {
            return Err(SwitchError::Validation(
                "The original member and the orchestrator are unavailable.".into(),
            ));
        };
        let message_id = fix_message_id(session_id, commit_sha);
        let runtime = self.runtime(session_id).await?;
        let mut controller = runtime.git_check.lock().await;
        if controller.fix_requested.as_deref() == Some(commit_sha)
            || self
                .store
                .get_client_message(session_id, message_id)?
                .is_some()
        {
            return Err(SwitchError::Validation(
                "A fix has already been requested for this check.".into(),
            ));
        }
        controller.fix_requested = Some(commit_sha.to_owned());
        drop(controller);
        let excerpt = fenced_check_output(&check.output_excerpt);
        let result = self.handle_user_message_with_overrides(
            session_id,
            format!("@{target} Fix the failed post-merge check for commit {commit_sha}. Review the latest integration changes and address the failure.\n\n{excerpt}"),
            TurnModelSelection::default(),
            Default::default(),
            Vec::new(),
            UserMessageContext { id: Some(message_id), check_fix: true, ..Default::default() },
        ).await;
        let mut controller = runtime.git_check.lock().await;
        if controller.fix_requested.as_deref() == Some(commit_sha) {
            controller.fix_requested = None;
        }
        result
    }
}

fn fenced_check_output(output: &str) -> String {
    let excerpt = crate::orchestrator::truncate_str(output, 2_000);
    let longest_run = excerpt
        .split(|char| char != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(3.max(longest_run + 1));
    format!("{fence}\n{excerpt}\n{fence}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_output_remains_inside_one_fence() {
        let excerpt = "report:\n````\n/reports\n```";
        let fenced = fenced_check_output(excerpt);
        assert!(fenced.starts_with("`````\n"));
        assert!(fenced.ends_with("\n`````"));
        assert!(mh_core::parse_slash_tokens(&fenced).is_empty());
    }
}
