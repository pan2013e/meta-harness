use super::*;
use mh_acp::supervisor::McpRole;

impl ActiveMemberTurn {
    pub(crate) async fn ended(&self) {
        let mut cancellation = self.cancellation.clone();
        let mut finished = self.finished.clone();
        tokio::select! {
            _ = cancellation.changed() => {},
            _ = finished.changed() => {},
        }
    }
}

impl TurnPurpose {
    pub(super) fn mcp_role(&self) -> McpRole {
        if matches!(self, Self::PeerConsult { .. }) {
            McpRole::Consult
        } else if self.is_orchestrator_turn() {
            McpRole::Orchestrator
        } else {
            McpRole::Executor
        }
    }
}

pub(super) struct TurnRoleGuard<'a> {
    runtime: &'a SessionRuntime,
    handle: &'a str,
}

impl Drop for TurnRoleGuard<'_> {
    fn drop(&mut self) {
        self.runtime
            .turn_roles
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(self.handle);
    }
}

impl SessionRuntime {
    pub(super) fn enter_turn_role<'a>(
        &'a self,
        handle: &'a str,
        purpose: &TurnPurpose,
    ) -> TurnRoleGuard<'a> {
        self.turn_roles
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(handle.to_owned(), purpose.mcp_role());
        TurnRoleGuard {
            runtime: self,
            handle,
        }
    }

    pub(super) fn tool_scope(&self, session: &Session, caller: &str) -> SwitchToolScope {
        let role = self
            .turn_roles
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(caller)
            .copied();
        let is_orchestrator = session.orchestrator_member.as_deref() == Some(caller)
            && role.is_none_or(|role| role == McpRole::Orchestrator);
        SwitchToolScope {
            is_orchestrator,
            workspace_read: if session.side_chat_parent_id.is_some() {
                role == Some(McpRole::Executor) && session.side_chat_anchor_seq.is_some()
            } else {
                role == Some(McpRole::Consult)
            },
            isolation_mode: session.isolation_mode,
            has_project_memory: session.project_id.is_some(),
            is_side_chat: session.side_chat_parent_id.is_some(),
            can_publish_pr: false,
            task_read_only: false,
        }
    }
}

impl SwitchEngine {
    pub async fn tool_scope_for_member(
        &self,
        session_id: &str,
        caller: &str,
    ) -> Result<SwitchToolScope, SwitchError> {
        let session = self.store.get_session(session_id)?;
        if session.archived_at.is_some() {
            return Err(SwitchError::Cancelled);
        }
        self.store.get_member(session_id, caller)?;
        Ok(self.tool_scope(&session, caller).await)
    }

    pub(crate) async fn tool_scope(&self, session: &Session, caller: &str) -> SwitchToolScope {
        let runtime = self.get_runtime(&session.id).await;
        let mut scope = runtime.as_ref().map_or_else(
            || SwitchToolScope {
                workspace_read: false,
                is_orchestrator: session.orchestrator_member.as_deref() == Some(caller),
                isolation_mode: session.isolation_mode,
                has_project_memory: session.project_id.is_some(),
                is_side_chat: session.side_chat_parent_id.is_some(),
                can_publish_pr: false,
                task_read_only: false,
            },
            |runtime| runtime.tool_scope(session, caller),
        );
        let active = runtime.as_ref().and_then(|runtime| {
            runtime
                .active_turn_tokens
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .get(caller)
                .map(|turn| (turn.pr_publication.is_some(), turn.task_read_only))
        });
        scope.task_read_only = active.is_some_and(|(_, read_only)| read_only);
        scope.can_publish_pr = self.remote_project_root.is_some()
            && self.supervisor.agent_github_generation().is_some()
            && active.map(|(publish, _)| publish).unwrap_or_else(|| {
                self.store
                    .get_member(&session.id, caller)
                    .is_ok_and(|member| {
                        !member.access.read_only
                            && member.access.writable_paths.is_empty()
                            && member.access.read_only_paths.is_empty()
                    })
            });
        scope
    }
}
