use mh_acp::worktree::{
    BaseUpdateStatus, apply_base_update, base_update_status, clean_base_update_member,
    get_session_diff_summary, sync_member_worktree,
};
use mh_core::{BaseUpdatePhase, IsolationMode, Session, WsEvent};
use mh_store::StoreError;
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;

use crate::{SwitchEngine, SwitchError};

#[derive(Clone, Debug, Serialize)]
pub struct SessionBaseStatus {
    pub session_id: String,
    pub base_branch: String,
    pub baseline_sha: String,
    pub base_head_sha: String,
    pub behind: u32,
    pub ahead: u32,
    pub can_fast_forward: bool,
    pub commit_subjects: Vec<String>,
    pub blocked_reason: Option<String>,
    pub approved_update_waiting: bool,
}

fn conflict(message: impl Into<String>) -> SwitchError {
    StoreError::Conflict(message.into()).into()
}

fn session_refs(session: &Session) -> Result<(&str, &str, &str), SwitchError> {
    match (
        &session.base_branch,
        &session.base_commit_sha,
        &session.integration_branch,
    ) {
        (Some(base), Some(baseline), Some(integration))
            if session.isolation_mode == IsolationMode::WorktreePerMember
                && session.project_id.is_some()
                && session.side_chat_parent_id.is_none()
                && session.archived_at.is_none() =>
        {
            Ok((base, baseline, integration))
        }
        _ => Err(conflict(
            "Updating from base requires an open project chat with isolated Git worktrees and a base branch.",
        )),
    }
}

impl SwitchEngine {
    async fn read_session_base(&self, session: &Session) -> Result<BaseUpdateStatus, SwitchError> {
        let (base, baseline, integration) = session_refs(session)?;
        let root = self.resolve_session_repo_root(session)?;
        Ok(base_update_status(&root, base, baseline, integration).await?)
    }

    pub async fn session_base_status(&self, id: &str) -> Result<SessionBaseStatus, SwitchError> {
        let session = self.store.get_session(id)?;
        let (base, baseline, _) = session_refs(&session)?;
        let status = self.read_session_base(&session).await?;
        let busy = self
            .get_member_statuses(id)
            .await
            .values()
            .any(|(_, turn)| turn.is_some())
            || self
                .store
                .latest_plan(id)?
                .is_some_and(|plan| plan.status.is_open())
            || self.has_open_workspace_shell(id);
        Ok(SessionBaseStatus {
            session_id: id.into(),
            base_branch: base.into(),
            baseline_sha: baseline.into(),
            base_head_sha: status.base_head_sha,
            behind: status.behind,
            ahead: status.ahead,
            can_fast_forward: status.can_fast_forward,
            commit_subjects: status.commit_subjects,
            approved_update_waiting: self.store.has_waiting_base_update(id)?,
            blocked_reason: status.blocked_reason.or_else(|| {
                busy.then(|| {
                    "Wait for active turns or plan tasks to finish before updating.".into()
                })
            }),
        })
    }

    pub async fn update_session_from_base(
        self: &Arc<Self>,
        id: &str,
        expected_base_head: &str,
    ) -> Result<SessionBaseStatus, SwitchError> {
        self.update_session_base(id, Some(expected_base_head), || {
            if self.store.has_waiting_base_update(id)? {
                return Err(conflict("An approved base update is already waiting."));
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn update_session_base(
        self: &Arc<Self>,
        id: &str,
        expected_base_head: Option<&str>,
        claim: impl FnOnce() -> Result<(), SwitchError>,
    ) -> Result<SessionBaseStatus, SwitchError> {
        let runtime = self.runtime(id).await?;
        let _lifecycle = runtime.lifecycle_lock.lock().await;
        let session = self.store.get_session(id)?;
        let (base, _, integration) = session_refs(&session)?;
        if self
            .store
            .latest_plan(id)?
            .is_some_and(|plan| plan.status.is_open())
        {
            return Err(conflict(
                "Wait for the active Sketchboard plan to finish or cancel it.",
            ));
        }
        if self.has_open_workspace_shell(id) {
            return Err(conflict(
                "Close this chat's workspace shell before updating.",
            ));
        }
        let members = self.store.list_members(id)?;
        let checkout = runtime
            .wait_for_checkout_cleanup(
                members.iter().map(|member| member.handle.as_str()),
                tokio::time::Instant::now(),
            )
            .await
            .map_err(SwitchError::BaseCheckoutBusy)?;
        let _merge = runtime.git_merge_lock.lock().await;
        let status = self.read_session_base(&session).await?;
        if expected_base_head.is_some_and(|head| status.base_head_sha != head) {
            return Err(conflict(
                "The base branch changed. Review the new commits and try again.",
            ));
        }
        if let Some(reason) = &status.blocked_reason {
            return Err(conflict(reason));
        }
        let automatic = expected_base_head.is_none();
        if automatic
            && (!status.can_fast_forward
                || status.ahead > 0
                || !self
                    .store
                    .get_project(
                        session
                            .project_id
                            .as_deref()
                            .ok_or_else(|| conflict("Project unavailable."))?,
                    )?
                    .keep_idle_sessions_up_to_date)
        {
            return Err(conflict(
                "Automatic updates require an opted-in project and a fast-forward.",
            ));
        }
        claim()?;
        if status.behind > 0 {
            if automatic {
                for path in members
                    .iter()
                    .filter_map(|member| member.worktree_path.as_deref().map(Path::new))
                    .filter(|path| path.is_dir())
                {
                    if !clean_base_update_member(path, &status.integration_head_sha).await? {
                        return Err(conflict("An agent worktree still has changes."));
                    }
                }
            }
            let path = self.session_workspace(&session).await?;
            if !automatic {
                let _ = self.events_tx.send(WsEvent::SessionBaseUpdateProgress {
                    session_id: id.into(),
                    phase: BaseUpdatePhase::Integration,
                });
            }
            match apply_base_update(&path, integration, base, &status).await {
                Ok(_) => {}
                Err(mh_acp::AcpError::GitConflict {
                    conflicting_files, ..
                }) if !automatic && session.orchestrator_member.is_some() => {
                    let files = conflicting_files.join(", ");
                    drop(_merge);
                    drop(checkout);
                    self.schedule_base_conflict(
                        id,
                        base,
                        &status.base_head_sha,
                        &status.integration_head_sha,
                        conflicting_files,
                    )
                    .await;
                    return Err(conflict(format!(
                        "Git found conflicts in {files}. Check the chat for the orchestrator's resolution turn."
                    )));
                }
                Err(error) => return Err(conflict(error.to_string())),
            }
            let updated = self.store.update_session_git_state(
                id,
                Some(base),
                Some(&status.base_head_sha),
                Some(integration),
                session.integration_wt_path.as_deref(),
                session.isolation_mode,
            )?;
            let root = self.resolve_session_repo_root(&updated)?;
            if let Ok(diff) = get_session_diff_summary(
                &root,
                &path,
                Some(base),
                Some(&status.base_head_sha),
                integration,
            )
            .await
            {
                let _ = self.events_tx.send(WsEvent::GitBranchUpdated {
                    commit: None,
                    session_id: id.into(),
                    integration_branch: integration.into(),
                    ahead_commits: diff.ahead_commits,
                    diff_stat: diff.diff_stat,
                });
            }
            let _ = self
                .events_tx
                .send(WsEvent::SessionUpdated { session: updated });
            let _ = self.events_tx.send(WsEvent::SessionBaseStatus {
                session_id: id.into(),
                behind: 0,
            });
            if !automatic {
                let total = members
                    .iter()
                    .filter(|member| {
                        member
                            .worktree_path
                            .as_deref()
                            .map(Path::new)
                            .is_some_and(Path::is_dir)
                    })
                    .count();
                let _ = self.events_tx.send(WsEvent::SessionBaseUpdateProgress {
                    session_id: id.into(),
                    phase: BaseUpdatePhase::Agents { total },
                });
            }
            for member in members {
                if let Some(path) = member
                    .worktree_path
                    .as_deref()
                    .map(Path::new)
                    .filter(|path| path.is_dir())
                    && let Err(error) = sync_member_worktree(path, integration).await
                {
                    tracing::warn!(%error, session = id, member = %member.handle, "Member checkout will retry syncing at its next turn");
                }
            }
        }
        if !automatic {
            let _ = self.events_tx.send(WsEvent::SessionBaseUpdateProgress {
                session_id: id.into(),
                phase: BaseUpdatePhase::Done,
            });
        }
        drop(checkout);
        self.session_base_status(id).await
    }

    pub async fn poll_session_bases(self: &Arc<Self>) -> Result<(), SwitchError> {
        for project in self
            .store
            .list_projects()?
            .into_iter()
            .filter(|project| project.is_git_repo)
        {
            self.refresh_project_session_bases(&project.id).await?;
        }
        Ok(())
    }

    pub async fn refresh_project_session_bases(
        self: &Arc<Self>,
        project_id: &str,
    ) -> Result<Vec<SessionBaseStatus>, SwitchError> {
        let project = self.store.get_project(project_id)?;
        let mut pending = Vec::new();
        for session in self.store.list_sessions(Some(project_id), false)? {
            if session_refs(&session).is_err() {
                continue;
            }
            if let Ok(mut status) = self.session_base_status(&session.id).await {
                if project.keep_idle_sessions_up_to_date
                    && status.can_fast_forward
                    && status.behind > 0
                    && status.blocked_reason.is_none()
                    && !status.approved_update_waiting
                    && let Ok(updated) =
                        self.update_session_base(&session.id, None, || Ok(())).await
                {
                    status = updated;
                }
                let _ = self.events_tx.send(WsEvent::SessionBaseStatus {
                    session_id: session.id,
                    behind: status.behind,
                });
                pending.push(status);
            }
        }
        Ok(pending)
    }
}
