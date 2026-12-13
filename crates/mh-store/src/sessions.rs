use rusqlite::{OptionalExtension, params};

use mh_core::{
    AccessScopeSpec, GitCheckStatus, GuidanceMode, IsolationMode, MemberRole, PermissionPolicy,
    PermissionRule, Session, SessionMember, WorkspaceBackendKind,
};

use crate::{Store, StoreError, from_json_column, now_millis, read_access_scope};

#[derive(Debug, Clone)]
pub struct CreateSessionParams {
    pub id: Option<String>,
    pub project_id: Option<String>,
    pub title: String,
    pub base_branch: Option<String>,
    pub base_commit_sha: Option<String>,
    pub integration_branch: Option<String>,
    pub integration_wt_path: Option<String>,
    pub isolation_mode: IsolationMode,
    pub orchestrator_member: Option<String>,
    pub confirm_before_dispatch: bool,
    pub max_hops: u32,
    pub permission_policy: PermissionPolicy,
}

#[derive(Debug, Clone, Default)]
pub struct PatchSessionParams {
    pub title: Option<String>,
    pub orchestrator_member: Option<Option<String>>,
    pub confirm_before_dispatch: Option<bool>,
    pub auto_handoff_on_rate_limit: Option<bool>,
    pub max_hops: Option<u32>,
    pub permission_policy: Option<PermissionPolicy>,
    pub working_summary: Option<String>,
    pub archived_at: Option<Option<i64>>,
    pub pinned: Option<bool>,
    pub guidance_mode: Option<GuidanceMode>,
    pub check_command_override: Option<Option<String>>,
    pub workspace_backend_override: Option<Option<WorkspaceBackendKind>>,
    pub active_whiteboard_id: Option<Option<String>>,
}

#[derive(Debug, Clone)]
pub struct UpsertMemberParams {
    pub session_id: String,
    pub handle: String,
    pub adapter_id: String,
    pub display_name: String,
    pub role: MemberRole,
    pub persona_prompt: String,
    pub worktree_branch: Option<String>,
    pub worktree_path: Option<String>,
    pub access: AccessScopeSpec,
}

pub struct CreateSessionMember {
    pub handle: String,
    pub adapter_id: String,
    pub display_name: String,
    pub role: MemberRole,
    pub persona_prompt: String,
    pub active_model: Option<String>,
    pub active_effort: Option<String>,
    pub access: AccessScopeSpec,
}

impl Store {
    pub fn create_session(&self, params_in: CreateSessionParams) -> Result<Session, StoreError> {
        self.create_session_with_members(params_in, Vec::new())
            .map(|(session, _)| session)
    }

    pub fn create_session_with_members(
        &self,
        params_in: CreateSessionParams,
        initial_members: Vec<CreateSessionMember>,
    ) -> Result<(Session, Vec<SessionMember>), StoreError> {
        self.create_session_with_history(params_in, initial_members, None)
    }

    pub fn create_session_with_history(
        &self,
        params_in: CreateSessionParams,
        initial_members: Vec<CreateSessionMember>,
        import: Option<&crate::native_import::ImportHistory>,
    ) -> Result<(Session, Vec<SessionMember>), StoreError> {
        self.create_session_seeded(params_in, initial_members, import, None)
    }

    pub fn create_historical_session(
        &self,
        params: CreateSessionParams,
        members: Vec<CreateSessionMember>,
        provenance: &crate::NewMessageParams,
    ) -> Result<Session, StoreError> {
        self.create_session_seeded(params, members, None, Some(provenance))
            .map(|(session, _)| session)
    }

    fn create_session_seeded(
        &self,
        params_in: CreateSessionParams,
        initial_members: Vec<CreateSessionMember>,
        import: Option<&crate::native_import::ImportHistory>,
        provenance: Option<&crate::NewMessageParams>,
    ) -> Result<(Session, Vec<SessionMember>), StoreError> {
        let now = now_millis();
        let id = params_in
            .id
            .unwrap_or_else(|| format!("s_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]));
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO sessions (
                id, project_id, title, base_branch, base_commit_sha,
                integration_branch, integration_wt_path, isolation_mode,
                orchestrator_member, confirm_before_dispatch, max_hops,
                permission_policy, working_summary, archived_at, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, '', NULL, ?13, ?14)",
            params![
                id,
                params_in.project_id,
                params_in.title,
                params_in.base_branch,
                params_in.base_commit_sha,
                params_in.integration_branch,
                params_in.integration_wt_path,
                params_in.isolation_mode.as_str(),
                params_in.orchestrator_member,
                i32::from(params_in.confirm_before_dispatch),
                params_in.max_hops,
                params_in.permission_policy.as_str(),
                now,
                now,
            ],
        )?;
        let mut members = Vec::with_capacity(initial_members.len());
        for member in initial_members {
            let row = UpsertMemberParams {
                session_id: id.clone(),
                handle: member.handle,
                adapter_id: member.adapter_id,
                display_name: member.display_name,
                role: member.role,
                persona_prompt: member.persona_prompt,
                worktree_branch: None,
                worktree_path: None,
                access: member.access,
            };
            Self::write_member(&tx, &row)?;
            if member.active_model.is_some() || member.active_effort.is_some() {
                let selection = |value: Option<String>| {
                    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
                };
                tx.execute(
                    "UPDATE session_members SET active_model = ?1, active_effort = ?2
                     WHERE session_id = ?3 AND handle = ?4",
                    params![
                        selection(member.active_model),
                        selection(member.active_effort),
                        id,
                        row.handle
                    ],
                )?;
            }
            members.push(Self::read_member(&tx, &id, &row.handle)?);
        }
        if let Some(import) = import {
            import.write(&tx, &id)?;
            if let Some(source) = members
                .iter_mut()
                .find(|member| member.handle == import.adapter_id)
            {
                *source = Self::read_member(&tx, &id, &source.handle)?;
            }
        }
        if let Some(provenance) = provenance {
            tx.execute(
                "UPDATE sessions SET workspace_backend_override = 'native' WHERE id = ?1",
                [&id],
            )?;
            crate::messages::insert_message_record(
                &tx,
                &uuid::Uuid::new_v4().to_string(),
                provenance,
                "[]",
                &provenance.metadata.to_string(),
                now,
            )?;
        }
        let session = read_session(&tx, &id)?;
        tx.commit()?;
        Ok((session, members))
    }

    pub fn get_session(&self, id: &str) -> Result<Session, StoreError> {
        let conn = self.conn()?;
        read_session(&conn, id)
    }

    pub fn create_side_chat(
        &self,
        parent: &Session,
        member: &SessionMember,
        title: &str,
    ) -> Result<Session, StoreError> {
        self.create_side_chat_with_history(parent, member, title, true)
    }

    pub fn create_side_chat_with_history(
        &self,
        parent: &Session,
        member: &SessionMember,
        title: &str,
        include_parent_history: bool,
    ) -> Result<Session, StoreError> {
        let id = format!("s_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = now_millis();
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let created = tx.execute(
            "INSERT INTO sessions (id, project_id, title, isolation_mode, max_hops, permission_policy,
                                  created_at, updated_at, side_chat_parent_id, side_chat_anchor_seq, orchestrator_member)
             SELECT ?2, project_id, ?3, 'shared_cwd', 0, 'require_approval', ?4, ?4, id,
                    CASE WHEN ?6 THEN COALESCE((SELECT MAX(seq) FROM messages WHERE session_id = sessions.id), 0) END, ?5
             FROM sessions WHERE id = ?1 AND side_chat_parent_id IS NULL AND archived_at IS NULL",
            params![parent.id, id, title, now, member.handle, include_parent_history],
        )?;
        if created == 0 {
            return Err(StoreError::Validation(
                "Open an active group chat before starting a side chat.".into(),
            ));
        }
        Self::copy_side_chat_member(&tx, &id, member, None)?;
        let side_chat = read_session(&tx, &id)?;
        tx.commit()?;
        Ok(side_chat)
    }

    fn copy_side_chat_member(
        tx: &rusqlite::Transaction<'_>,
        id: &str,
        member: &SessionMember,
        previous: Option<&SessionMember>,
    ) -> Result<(), StoreError> {
        let mut access = member.access.clone();
        access.read_only = true;
        Self::write_member(
            tx,
            &UpsertMemberParams {
                session_id: id.to_owned(),
                handle: member.handle.clone(),
                adapter_id: member.adapter_id.clone(),
                display_name: member.display_name.clone(),
                role: MemberRole::Executor,
                persona_prompt: member.persona_prompt.clone(),
                worktree_branch: None,
                worktree_path: None,
                access,
            },
        )?;
        if previous.is_none_or(|saved| saved.adapter_id != member.adapter_id) {
            tx.execute(
                "UPDATE session_members SET acp_session_id = NULL, last_seen_msg_seq = 0,
                     active_model = ?2, active_effort = ?3 WHERE session_id = ?1 AND handle = ?4",
                params![id, member.active_model, member.active_effort, member.handle],
            )?;
        } else {
            tx.execute(
                "UPDATE session_members SET active_model = COALESCE(active_model, ?2),
                     active_effort = COALESCE(active_effort, ?3) WHERE session_id = ?1 AND handle = ?4",
                params![id, member.active_model, member.active_effort, member.handle],
            )?;
        }
        Ok(())
    }

    pub fn switch_side_chat_member(
        &self,
        id: &str,
        member: &SessionMember,
    ) -> Result<Session, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current = read_session(&tx, id)?;
        if current.side_chat_parent_id.as_deref() != Some(member.session_id.as_str())
            || current.archived_at.is_some()
            || read_session(&tx, &member.session_id)?.archived_at.is_some()
        {
            return Err(StoreError::Conflict(
                "Open an active side chat before switching agents.".into(),
            ));
        }
        let parent_member = Self::read_member(&tx, &member.session_id, &member.handle)?;
        if parent_member.adapter_id != member.adapter_id {
            return Err(StoreError::Conflict(
                "The selected agent changed. Choose it again.".into(),
            ));
        }
        let old_title = if let Some(handle) = current.orchestrator_member.as_deref() {
            Some(format!("Side chat with @{handle}"))
        } else {
            tx.query_row(
                "SELECT handle FROM session_members WHERE session_id = ?1 LIMIT 1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(|handle| format!("Side chat with @{handle}"))
        };
        let previous = match Self::read_member(&tx, id, &member.handle) {
            Ok(member) => Some(member),
            Err(StoreError::NotFound(_)) => None,
            Err(error) => return Err(error),
        };
        Self::copy_side_chat_member(&tx, id, &parent_member, previous.as_ref())?;
        let title = if old_title.as_deref() == Some(current.title.as_str()) {
            format!("Side chat with @{}", member.handle)
        } else {
            current.title
        };
        tx.execute(
            "UPDATE sessions SET orchestrator_member = ?2, title = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, member.handle, title, now_millis()],
        )?;
        let session = read_session(&tx, id)?;
        tx.commit()?;
        Ok(session)
    }

    pub fn list_side_chats(&self, parent_id: &str) -> Result<Vec<Session>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id FROM sessions WHERE side_chat_parent_id = ?1 ORDER BY updated_at DESC, id",
        )?;
        let ids = stmt.query_map([parent_id], |row| row.get::<_, String>(0))?;
        ids.map(|id| read_session(&conn, &id?)).collect()
    }

    pub fn list_sessions(
        &self,
        project_id: Option<&str>,
        include_archived: bool,
    ) -> Result<Vec<Session>, StoreError> {
        let conn = self.conn()?;
        let arch_filter = if include_archived {
            ""
        } else {
            " AND archived_at IS NULL"
        };
        if let Some(pid) = project_id {
            let sql = format!(
                "SELECT id, project_id, title, base_branch, base_commit_sha,
                        integration_branch, integration_wt_path, isolation_mode,
                        orchestrator_member, confirm_before_dispatch, max_hops,
                        permission_policy, working_summary, archived_at, created_at, updated_at,
                        pinned, guidance_mode, forked_from, check_command_override, last_check_status_json, workspace_backend_override, active_whiteboard_id, side_chat_parent_id, side_chat_anchor_seq, auto_handoff_on_rate_limit
                 FROM sessions WHERE project_id = ?1 AND side_chat_parent_id IS NULL{arch_filter} ORDER BY pinned DESC, updated_at DESC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![pid], map_session_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        } else {
            let sql = format!(
                "SELECT id, project_id, title, base_branch, base_commit_sha,
                        integration_branch, integration_wt_path, isolation_mode,
                        orchestrator_member, confirm_before_dispatch, max_hops,
                        permission_policy, working_summary, archived_at, created_at, updated_at,
                        pinned, guidance_mode, forked_from, check_command_override, last_check_status_json, workspace_backend_override, active_whiteboard_id, side_chat_parent_id, side_chat_anchor_seq, auto_handoff_on_rate_limit
                 FROM sessions WHERE project_id IS NULL AND side_chat_parent_id IS NULL{arch_filter} ORDER BY pinned DESC, updated_at DESC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map([], map_session_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        }
    }

    /// Minimal roster for disk accounting and orphan detection.
    pub fn session_archive_states(
        &self,
    ) -> Result<std::collections::HashMap<String, bool>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare("SELECT id, archived_at IS NOT NULL FROM sessions")?;
        let entries = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(entries.collect::<Result<_, _>>()?)
    }

    pub fn list_all_sessions(&self, include_archived: bool) -> Result<Vec<Session>, StoreError> {
        let conn = self.conn()?;
        let where_clause = if include_archived {
            ""
        } else {
            " WHERE archived_at IS NULL"
        };
        let sql = format!(
            "SELECT id, project_id, title, base_branch, base_commit_sha,
                    integration_branch, integration_wt_path, isolation_mode,
                    orchestrator_member, confirm_before_dispatch, max_hops,
                    permission_policy, working_summary, archived_at, created_at, updated_at,
                    pinned, guidance_mode, forked_from, check_command_override, last_check_status_json, workspace_backend_override, active_whiteboard_id, side_chat_parent_id, side_chat_anchor_seq, auto_handoff_on_rate_limit
             FROM sessions{where_clause} ORDER BY updated_at DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_session_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn patch_session(
        &self,
        id: &str,
        patch: PatchSessionParams,
    ) -> Result<Session, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut current = read_session(&tx, id)?;
        if let Some(t) = patch.title {
            current.title = t;
        }
        if let Some(orch) = patch.orchestrator_member {
            current.orchestrator_member = orch;
        }
        if let Some(c) = patch.confirm_before_dispatch {
            current.confirm_before_dispatch = c;
        }
        if let Some(value) = patch.auto_handoff_on_rate_limit {
            current.auto_handoff_on_rate_limit = value;
        }
        if let Some(m) = patch.max_hops {
            current.max_hops = m;
        }
        if let Some(p) = patch.permission_policy {
            current.permission_policy = p;
        }
        if let Some(ws) = patch.working_summary {
            current.working_summary = ws;
        }
        if let Some(arch) = patch.archived_at {
            current.archived_at = arch;
        }
        if let Some(pinned) = patch.pinned {
            current.pinned = pinned;
        }
        if let Some(mode) = patch.guidance_mode {
            current.guidance_mode = mode;
        }
        if let Some(command) = patch.check_command_override {
            current.check_command_override = command;
        }
        if let Some(backend) = patch.workspace_backend_override {
            current.workspace_backend_override = backend;
        }
        if let Some(wb) = patch.active_whiteboard_id {
            current.active_whiteboard_id = wb;
        }
        current.updated_at = now_millis();

        tx.execute(
            "UPDATE sessions
             SET title = ?1, orchestrator_member = ?2, confirm_before_dispatch = ?3,
                 max_hops = ?4, permission_policy = ?5, working_summary = ?6, archived_at = ?7,
                 updated_at = ?8, pinned = ?9, guidance_mode = ?10, check_command_override = ?11,
                 workspace_backend_override = ?12, active_whiteboard_id = ?13, auto_handoff_on_rate_limit = ?14
             WHERE id = ?15",
            params![
                current.title,
                current.orchestrator_member,
                i32::from(current.confirm_before_dispatch),
                current.max_hops,
                current.permission_policy.as_str(),
                current.working_summary,
                current.archived_at,
                current.updated_at,
                current.pinned,
                current.guidance_mode.as_str(),
                current.check_command_override,
                current
                    .workspace_backend_override
                    .map(WorkspaceBackendKind::as_str),
                current.active_whiteboard_id,
                current.auto_handoff_on_rate_limit,
                id,
            ],
        )?;
        tx.commit()?;
        Ok(current)
    }

    pub fn set_last_git_check(&self, id: &str, check: &GitCheckStatus) -> Result<(), StoreError> {
        let encoded = serde_json::to_string(check)?;
        let changed = self.conn()?.execute(
            "UPDATE sessions SET last_check_status_json = ?2 WHERE id = ?1 AND archived_at IS NULL",
            params![id, encoded],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!("active session {id}")));
        }
        Ok(())
    }

    pub fn save_session_fork(
        &self,
        source: &str,
        id: &str,
        integration_branch: &str,
        integration_path: &str,
        members: &[SessionMember],
        fresh_contexts: &[String],
    ) -> Result<Session, StoreError> {
        self.save_session_fork_at(
            source,
            id,
            integration_branch,
            integration_path,
            members,
            fresh_contexts,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_session_fork_at(
        &self,
        source: &str,
        id: &str,
        integration_branch: &str,
        integration_path: &str,
        members: &[SessionMember],
        fresh_contexts: &[String],
        through_seq: Option<i64>,
    ) -> Result<Session, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO sessions (
                id, project_id, title, base_branch, base_commit_sha, integration_branch,
                integration_wt_path, isolation_mode, orchestrator_member, confirm_before_dispatch,
                max_hops, permission_policy, working_summary, created_at, updated_at, guidance_mode, forked_from,
                check_command_override, workspace_backend_override, active_whiteboard_id
             )
             SELECT ?2, project_id, title || ' (fork)', base_branch, base_commit_sha, ?3, ?4,
                    isolation_mode, orchestrator_member, confirm_before_dispatch, max_hops,
                    permission_policy, CASE WHEN ?6 IS NULL THEN working_summary ELSE '' END,
                    ?5, ?5, guidance_mode, id, check_command_override, workspace_backend_override, active_whiteboard_id
             FROM sessions WHERE id = ?1",
            params![source, id, integration_branch, integration_path, now_millis(), through_seq],
        )?;
        tx.execute(
            "INSERT INTO turn_trajectories (
                turn_id, session_id, member_handle, adapter_id, model, effort, worktree_branch,
                head_commit_sha, status, summary, touched_files, diff_stat_json, started_at, finished_at
             )
             SELECT ?2 || '_' || turn_id, ?2, member_handle, adapter_id, model, effort, NULL,
                    head_commit_sha, status, summary, touched_files, diff_stat_json, started_at, finished_at
             FROM turn_trajectories WHERE session_id = ?1 AND (?3 IS NULL OR turn_id IN (
                 SELECT turn_id FROM messages WHERE session_id = ?1 AND seq <= ?3
             ))",
            params![source, id, through_seq],
        )?;
        tx.execute(
            "INSERT INTO trajectory_events (turn_id, event_kind, payload_json, created_at)
             SELECT ?2 || '_' || e.turn_id, e.event_kind, e.payload_json, e.created_at
             FROM turn_trajectories t JOIN trajectory_events e USING (turn_id)
             WHERE t.session_id = ?1 AND EXISTS (
                SELECT 1 FROM turn_trajectories copy WHERE copy.turn_id = ?2 || '_' || t.turn_id
             ) ORDER BY e.id",
            params![source, id],
        )?;
        // Allocate the chat rows and stream publications in their original
        // timeline order, including publication events without a chat row.
        tx.execute(
            "WITH timeline AS (
                 SELECT seq AS cursor FROM messages WHERE session_id = ?1 AND (?3 IS NULL OR seq <= ?3)
                 UNION ALL
                 SELECT context_seq FROM messages WHERE session_id = ?1 AND context_seq IS NOT NULL
                     AND (?3 IS NULL OR seq <= ?3)
             ), cursor_map AS MATERIALIZED (
                 SELECT cursor, COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'messages'), 0)
                     + ROW_NUMBER() OVER (ORDER BY cursor) AS fork_cursor
                 FROM timeline
             )
             INSERT INTO messages (
                seq, id, session_id, chain_id, parent_msg_id, sender_kind, sender_id, recipients_json,
                kind, content, turn_id, metadata_json, created_at, context_seq
             )
             SELECT chat.fork_cursor, ?2 || '_' || id, ?2, ?2 || '_' || chain_id, ?2 || '_' || parent_msg_id,
                    sender_kind, sender_id, recipients_json, kind, content, ?2 || '_' || turn_id,
                    json_set(metadata_json, '$.forked_history', json('true')), created_at, publication.fork_cursor
             FROM messages
             JOIN cursor_map chat ON chat.cursor = messages.seq
             LEFT JOIN cursor_map publication ON publication.cursor = messages.context_seq
             WHERE session_id = ?1 AND (?3 IS NULL OR messages.seq <= ?3) ORDER BY messages.seq",
            params![source, id, through_seq],
        )?;
        tx.execute(
            "UPDATE sqlite_sequence SET seq = MAX(seq, COALESCE(
                (SELECT MAX(context_seq) FROM messages WHERE session_id = ?1), 0))
             WHERE name = 'messages'",
            params![id],
        )?;
        // Message sequence numbers change when copying history. The resolution
        // marker and each member's read cursor must refer to the same timeline.
        tx.execute(
            "UPDATE messages AS question
             SET metadata_json = json_set(question.metadata_json, '$.resolved_after_seq',
                 CASE WHEN json_extract(question.metadata_json, '$.resolved_after_seq') = original.context_seq
                     THEN forked.context_seq ELSE forked.seq END)
             FROM messages original JOIN messages forked ON forked.id = ?2 || '_' || original.id
             WHERE question.session_id = ?2 AND question.kind = 'user_question'
               AND original.session_id = ?1 AND
                   json_extract(question.metadata_json, '$.resolved_after_seq') IN (original.seq, original.context_seq)",
            params![source, id],
        )?;
        tx.execute(
            "INSERT INTO message_images (message_id, image_index, mime_type, bytes)
             SELECT ?2 || '_' || i.message_id, i.image_index, i.mime_type, i.bytes
             FROM messages m JOIN message_images i ON m.id = i.message_id
             WHERE m.session_id = ?1 AND (?3 IS NULL OR m.seq <= ?3)",
            params![source, id, through_seq],
        )?;
        tx.execute(
            "INSERT INTO message_attachments (
                id, message_id, session_id, filename, mime_type, size_bytes, sha256,
                is_text, text_excerpt, content, created_at
             )
             SELECT ?2 || '_' || a.id, copied.id, ?2, a.filename, a.mime_type, a.size_bytes, a.sha256,
                    a.is_text, a.text_excerpt, a.content, a.created_at
             FROM message_attachments a JOIN messages copied ON copied.id = ?2 || '_' || a.message_id
             WHERE a.session_id = ?1 AND copied.session_id = ?2",
            params![source, id],
        )?;
        tx.execute(
            "UPDATE messages SET metadata_json = json_set(metadata_json, '$.attachments', json((
                SELECT json_group_array(json_set(item.value, '$.id', ?1 || '_' || json_extract(item.value, '$.id')))
                FROM json_each(messages.metadata_json, '$.attachments') item
             ))) WHERE session_id = ?1 AND json_type(metadata_json, '$.attachments') = 'array'",
            [id],
        )?;
        for member in members {
            tx.execute(
                "INSERT INTO session_members (
                    session_id, handle, adapter_id, display_name, role, persona_prompt, worktree_branch,
                    worktree_path, acp_session_id, active_model, active_effort, last_seen_msg_seq,
                    read_only, writable_paths_json, read_only_paths_json
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, COALESCE(
                    (SELECT MAX(MAX(
                         CASE WHEN src.seq <= ?13 THEN dst.seq ELSE 0 END,
                         CASE WHEN src.context_seq <= ?13 THEN dst.context_seq ELSE 0 END))
                     FROM messages src JOIN messages dst ON dst.id = ?1 || '_' || src.id
                     WHERE src.session_id = ?12), 0),
                    ?14, ?15, ?16)",
                params![
                    id, member.handle, member.adapter_id, member.display_name, member.role.as_str(),
                    member.persona_prompt, member.worktree_branch, member.worktree_path,
                    member.acp_session_id, member.active_model, member.active_effort, source,
                    member.last_seen_msg_seq,
                    member.access.read_only, serde_json::to_string(&member.access.writable_paths)?,
                    serde_json::to_string(&member.access.read_only_paths)?,
                ],
            )?;
            if let Some(acp_id) = &member.acp_session_id {
                tx.execute(
                    "INSERT INTO session_harness_conversations VALUES (?1, ?2, ?3)",
                    params![id, member.adapter_id, acp_id],
                )?;
            }
        }
        if !fresh_contexts.is_empty() {
            let content = format!(
                "This fork includes the chat and worktrees. {} will start a fresh harness conversation using the copied chat because their harness does not support native forking.",
                fresh_contexts.join(", ")
            );
            tx.execute(
                "INSERT INTO messages (id, session_id, chain_id, sender_kind, sender_id, recipients_json, kind, content, metadata_json, created_at)
                 VALUES (?1 || '_fork_context', ?1, ?1 || '_fork', 'system', 'switch', '[]', 'system_notice', ?2, '{}', ?3)",
                params![id, content, now_millis()],
            )?;
        }
        let session = read_session(&tx, id)?;
        tx.commit()?;
        Ok(session)
    }

    pub fn delete_archived_sessions(&self) -> Result<Vec<Session>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "DELETE FROM sessions WHERE archived_at IS NOT NULL
             RETURNING id, project_id, title, base_branch, base_commit_sha,
                       integration_branch, integration_wt_path, isolation_mode,
                       orchestrator_member, confirm_before_dispatch, max_hops,
                       permission_policy, working_summary, archived_at, created_at, updated_at,
                       pinned, guidance_mode, forked_from, check_command_override, last_check_status_json, workspace_backend_override, active_whiteboard_id, side_chat_parent_id, side_chat_anchor_seq, auto_handoff_on_rate_limit",
        )?;
        let archived: Vec<Session> = stmt
            .query_map([], map_session_row)?
            .collect::<Result<Vec<_>, _>>()?;
        if !archived.is_empty() {
            let deleted_ids: std::collections::HashSet<&str> =
                archived.iter().map(|s| s.id.as_str()).collect();
            self.trajectory_activity()
                .retain(|_, activity| !deleted_ids.contains(activity.session_id.as_str()));
        }
        Ok(archived)
    }

    pub fn clear_session_acp_ids(&self, session_id: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE session_members SET acp_session_id = NULL WHERE session_id = ?1",
            params![session_id],
        )?;
        Ok(())
    }

    pub fn list_harness_conversations(
        &self,
        session_id: &str,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT adapter_id, acp_session_id FROM session_harness_conversations
             WHERE session_id = ?1 ORDER BY adapter_id, acp_session_id",
        )?;
        let rows = stmt.query_map([session_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn link_harness_conversation(
        &self,
        session_id: &str,
        adapter_id: &str,
        acp_session_id: &str,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT OR IGNORE INTO session_harness_conversations
                 (session_id, adapter_id, acp_session_id) VALUES (?1, ?2, ?3)",
            params![session_id, adapter_id, acp_session_id],
        )?;
        Ok(())
    }

    pub fn vacuum(&self) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let free_pages: u64 = conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
        if free_pages > 0 {
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;")?;
        }
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    pub fn update_session_git_state(
        &self,
        id: &str,
        base_branch: Option<&str>,
        base_commit_sha: Option<&str>,
        integration_branch: Option<&str>,
        integration_wt_path: Option<&str>,
        isolation_mode: IsolationMode,
    ) -> Result<Session, StoreError> {
        let conn = self.conn()?;
        let changed = conn.execute(
            "UPDATE sessions
             SET base_branch = ?1, base_commit_sha = ?2, integration_branch = ?3,
                 integration_wt_path = ?4, isolation_mode = ?5, updated_at = ?6
             WHERE id = ?7",
            params![
                base_branch,
                base_commit_sha,
                integration_branch,
                integration_wt_path,
                isolation_mode.as_str(),
                now_millis(),
                id,
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!("session {id}")));
        }
        drop(conn);
        self.get_session(id)
    }

    pub fn delete_session(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let changed = conn.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!("session {id}")));
        }
        self.trajectory_activity()
            .retain(|_, activity| activity.session_id != id);
        Ok(())
    }

    pub fn upsert_member(&self, m: UpsertMemberParams) -> Result<SessionMember, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let duplicate = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_members
             WHERE session_id = ?1 AND handle = ?2 COLLATE NOCASE AND handle != ?2)",
            params![m.session_id, m.handle],
            |row| row.get::<_, bool>(0),
        )?;
        if duplicate {
            return Err(StoreError::Conflict(
                "Member handles must be unique.".into(),
            ));
        }
        Self::write_member(&tx, &m)?;
        let member = Self::read_member(&tx, &m.session_id, &m.handle)?;
        tx.commit()?;
        Ok(member)
    }

    /// Add a newly available harness without replacing an existing persona or
    /// undoing a user's explicit roster change.
    pub fn provision_default_member(
        &self,
        session_id: &str,
        adapter_id: &str,
        display_name: &str,
    ) -> Result<Option<SessionMember>, StoreError> {
        let conn = self.conn()?;
        conn.query_row(
            "INSERT INTO session_members (session_id, handle, adapter_id, display_name)
             SELECT id, ?2, ?2, ?3 FROM sessions
             WHERE id = ?1 AND forked_from IS NULL AND NOT EXISTS (
                 SELECT 1 FROM removed_session_members WHERE session_id = ?1 AND handle = ?2
             )
             AND NOT EXISTS (SELECT 1 FROM native_session_imports WHERE session_id = ?1)
             ON CONFLICT(session_id, handle) DO NOTHING
             RETURNING session_id, handle, adapter_id, display_name, role, persona_prompt,
                       worktree_branch, worktree_path, acp_session_id, active_model, active_effort,
                       last_seen_msg_seq, read_only, writable_paths_json, read_only_paths_json",
            params![session_id, adapter_id, display_name],
            map_member_row,
        )
        .optional()
        .map_err(Into::into)
    }

    fn write_member(conn: &rusqlite::Connection, m: &UpsertMemberParams) -> Result<(), StoreError> {
        conn.execute(
            "INSERT INTO session_members (
                session_id, handle, adapter_id, display_name, role,
                persona_prompt, worktree_branch, worktree_path, read_only, writable_paths_json, read_only_paths_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(session_id, handle) DO UPDATE SET
                direct_model = CASE WHEN adapter_id = excluded.adapter_id THEN direct_model END,
                direct_effort = CASE WHEN adapter_id = excluded.adapter_id THEN direct_effort END,
                model_settings_revision = model_settings_revision + (adapter_id <> excluded.adapter_id),
                adapter_id = excluded.adapter_id,
                display_name = excluded.display_name,
                role = excluded.role,
                persona_prompt = excluded.persona_prompt,
                worktree_branch = COALESCE(excluded.worktree_branch, session_members.worktree_branch),
                worktree_path = COALESCE(excluded.worktree_path, session_members.worktree_path),
                read_only = excluded.read_only, writable_paths_json = excluded.writable_paths_json,
                read_only_paths_json = excluded.read_only_paths_json",
            params![
                m.session_id,
                m.handle,
                m.adapter_id,
                m.display_name,
                m.role.as_str(),
                m.persona_prompt,
                m.worktree_branch,
                m.worktree_path,
                m.access.read_only,
                serde_json::to_string(&m.access.writable_paths)?,
                serde_json::to_string(&m.access.read_only_paths)?,
            ],
        )?;
        Ok(())
    }

    pub fn get_member(&self, session_id: &str, handle: &str) -> Result<SessionMember, StoreError> {
        self.get_member_with_model_settings_revision(session_id, handle)
            .map(|(member, _)| member)
    }

    pub fn get_member_with_model_settings_revision(
        &self,
        session_id: &str,
        handle: &str,
    ) -> Result<(SessionMember, i64), StoreError> {
        let conn = self.conn()?;
        Self::read_member_with_model_settings_revision(&conn, session_id, handle)
    }

    fn read_member(
        conn: &rusqlite::Connection,
        session_id: &str,
        handle: &str,
    ) -> Result<SessionMember, StoreError> {
        Self::read_member_with_model_settings_revision(conn, session_id, handle)
            .map(|(member, _)| member)
    }

    fn read_member_with_model_settings_revision(
        conn: &rusqlite::Connection,
        session_id: &str,
        handle: &str,
    ) -> Result<(SessionMember, i64), StoreError> {
        conn.query_row(
            "SELECT session_id, handle, adapter_id, display_name, role, persona_prompt,
                    worktree_branch, worktree_path, acp_session_id, active_model, active_effort,
                    last_seen_msg_seq, read_only, writable_paths_json, read_only_paths_json,
                    model_settings_revision
             FROM session_members WHERE session_id = ?1 AND handle = ?2",
            params![session_id, handle],
            |row| Ok((map_member_row(row)?, row.get("model_settings_revision")?)),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("member {session_id}/{handle}")))
    }

    pub fn list_members(&self, session_id: &str) -> Result<Vec<SessionMember>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT session_id, handle, adapter_id, display_name, role, persona_prompt,
                    worktree_branch, worktree_path, acp_session_id, active_model, active_effort,
                    last_seen_msg_seq, read_only, writable_paths_json, read_only_paths_json
             FROM session_members WHERE session_id = ?1 ORDER BY handle ASC",
        )?;
        let rows = stmt.query_map(params![session_id], map_member_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn update_member_identity(
        &self,
        session_id: &str,
        handle: &str,
        display_name: Option<&str>,
        persona_prompt: Option<&str>,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let updated = conn.execute(
            "UPDATE session_members SET display_name = COALESCE(?3, display_name),
             persona_prompt = COALESCE(?4, persona_prompt)
             WHERE session_id = ?1 AND handle = ?2",
            params![session_id, handle, display_name, persona_prompt],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound(format!("member @{handle}")));
        }
        Ok(())
    }

    pub fn update_member_access(
        &self,
        session_id: &str,
        handle: &str,
        access: &AccessScopeSpec,
    ) -> Result<(), StoreError> {
        let rows = self.conn()?.execute(
            "UPDATE session_members SET read_only = ?3, writable_paths_json = ?4, read_only_paths_json = ?5
             WHERE session_id = ?1 AND handle = ?2",
            params![session_id, handle, access.read_only,
                serde_json::to_string(&access.writable_paths)?, serde_json::to_string(&access.read_only_paths)?],
        )?;
        if rows == 0 {
            return Err(StoreError::NotFound(format!(
                "member {session_id}/{handle}"
            )));
        }
        Ok(())
    }

    pub fn delete_member(&self, session_id: &str, handle: &str) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let (adapter, reference): (String, Option<String>) = tx
            .query_row(
                "DELETE FROM session_members WHERE session_id = ?1 AND handle = ?2
             RETURNING adapter_id, acp_session_id",
                params![session_id, handle],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("member {session_id}/{handle}")))?;
        if let Some(reference) = reference {
            let removed = tx.execute(
                "DELETE FROM session_harness_conversations
                 WHERE session_id = ?1 AND adapter_id = ?2 AND acp_session_id = ?3
                   AND NOT EXISTS (SELECT 1 FROM session_members m
                       WHERE m.session_id = ?1 AND m.adapter_id = ?2 AND m.acp_session_id = ?3)",
                params![session_id, adapter, reference],
            )?;
            if removed > 0 {
                crate::conversation_cleanup::record_orphan(
                    &tx,
                    &adapter,
                    &reference,
                    now_millis(),
                )?;
            }
        }
        tx.execute(
            "INSERT INTO removed_session_members (session_id, handle) VALUES (?1, ?2)",
            params![session_id, handle],
        )?;
        tx.execute(
            "UPDATE sessions SET orchestrator_member = NULL WHERE id = ?1 AND orchestrator_member = ?2",
            params![session_id, handle],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn update_member_runtime(
        &self,
        session_id: &str,
        handle: &str,
        acp_session_id: Option<&str>,
        worktree_branch: Option<&str>,
        worktree_path: Option<&str>,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE session_members
             SET acp_session_id = COALESCE(?1, acp_session_id),
                 worktree_branch = COALESCE(?2, worktree_branch),
                 worktree_path = COALESCE(?3, worktree_path)
             WHERE session_id = ?4 AND handle = ?5",
            params![
                acp_session_id,
                worktree_branch,
                worktree_path,
                session_id,
                handle,
            ],
        )?;
        Ok(())
    }

    pub fn update_member_model_effort(
        &self,
        session_id: &str,
        handle: &str,
        active_model: Option<Option<&str>>,
        active_effort: Option<Option<&str>>,
    ) -> Result<SessionMember, StoreError> {
        let normalize = |value: Option<Option<&str>>| {
            value.map(|inner| {
                inner
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
        };
        let model_patch = normalize(active_model);
        let effort_patch = normalize(active_effort);
        let conn = self.conn()?;
        conn.query_row(
            "UPDATE session_members
             SET active_model = CASE WHEN ?1 THEN ?2 ELSE active_model END,
                 active_effort = CASE WHEN ?3 THEN ?4 ELSE active_effort END,
                 direct_model = CASE WHEN NOT (?1 OR ?3) THEN direct_model END,
                 direct_effort = CASE WHEN NOT (?1 OR ?3) THEN direct_effort END,
                 model_settings_revision = model_settings_revision + (?1 OR ?3)
             WHERE session_id = ?5 AND handle = ?6
             RETURNING session_id, handle, adapter_id, display_name, role, persona_prompt,
                       worktree_branch, worktree_path, acp_session_id, active_model, active_effort,
                       last_seen_msg_seq, read_only, writable_paths_json, read_only_paths_json",
            params![
                model_patch.is_some(),
                model_patch.flatten(),
                effort_patch.is_some(),
                effort_patch.flatten(),
                session_id,
                handle
            ],
            map_member_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("member {session_id}/{handle}")))
    }

    pub fn advance_member_last_seen(
        &self,
        session_id: &str,
        handle: &str,
        seq: i64,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE session_members
             SET last_seen_msg_seq = MAX(last_seen_msg_seq, ?1)
             WHERE session_id = ?2 AND handle = ?3",
            params![seq, session_id, handle],
        )?;
        Ok(())
    }

    pub fn add_permission_rule(
        &self,
        session_id: &str,
        tool_kind: &str,
        pattern: &str,
        decision: &str,
    ) -> Result<PermissionRule, StoreError> {
        let id = format!("perm_{}", uuid::Uuid::new_v4().simple());
        let created_at = now_millis();
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO session_permission_rules (id, session_id, tool_kind, pattern, decision, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, session_id, tool_kind, pattern, decision, created_at],
        )?;
        Ok(PermissionRule {
            id,
            session_id: session_id.to_string(),
            tool_kind: tool_kind.to_string(),
            pattern: pattern.to_string(),
            decision: decision.to_string(),
            created_at,
        })
    }

    pub fn list_permission_rules(
        &self,
        session_id: &str,
    ) -> Result<Vec<PermissionRule>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, tool_kind, pattern, decision, created_at
             FROM session_permission_rules WHERE session_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |row| {
            Ok(PermissionRule {
                id: row.get(0)?,
                session_id: row.get(1)?,
                tool_kind: row.get(2)?,
                pattern: row.get(3)?,
                decision: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn delete_permission_rule(&self, session_id: &str, id: &str) -> Result<bool, StoreError> {
        let conn = self.conn()?;
        let removed = conn.execute(
            "DELETE FROM session_permission_rules WHERE id = ?1 AND session_id = ?2",
            params![id, session_id],
        )?;
        Ok(removed != 0)
    }
}

fn read_session(conn: &rusqlite::Connection, id: &str) -> Result<Session, StoreError> {
    conn.query_row(
        "SELECT id, project_id, title, base_branch, base_commit_sha,
                integration_branch, integration_wt_path, isolation_mode,
                orchestrator_member, confirm_before_dispatch, max_hops,
                permission_policy, working_summary, archived_at, created_at, updated_at,
                pinned, guidance_mode, forked_from, check_command_override, last_check_status_json, workspace_backend_override, active_whiteboard_id, side_chat_parent_id, side_chat_anchor_seq, auto_handoff_on_rate_limit
         FROM sessions WHERE id = ?1",
        [id],
        map_session_row,
    )
    .optional()?
    .ok_or_else(|| StoreError::NotFound(format!("session {id}")))
}

fn map_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: row.get(0)?,
        project_id: row.get(1)?,
        title: row.get(2)?,
        base_branch: row.get(3)?,
        base_commit_sha: row.get(4)?,
        integration_branch: row.get(5)?,
        integration_wt_path: row.get(6)?,
        isolation_mode: IsolationMode::parse(&row.get::<_, String>(7)?),
        orchestrator_member: row.get(8)?,
        confirm_before_dispatch: row.get::<_, i32>(9)? != 0,
        max_hops: row.get(10)?,
        permission_policy: PermissionPolicy::parse(&row.get::<_, String>(11)?),
        working_summary: row.get(12)?,
        archived_at: row.get(13)?,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
        pinned: row.get(16)?,
        guidance_mode: GuidanceMode::parse(&row.get::<_, String>(17)?),
        forked_from: row.get(18)?,
        check_command_override: row.get(19)?,
        last_check_status: row
            .get::<_, Option<String>>(20)?
            .as_deref()
            .map(|value| from_json_column(value, 20))
            .transpose()?,
        workspace_backend_override: row
            .get::<_, Option<String>>(21)?
            .as_deref()
            .map(WorkspaceBackendKind::parse),
        active_whiteboard_id: row.get(22)?,
        side_chat_parent_id: row.get(23)?,
        side_chat_anchor_seq: row.get(24)?,
        auto_handoff_on_rate_limit: row.get(25)?,
    })
}

fn map_member_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionMember> {
    Ok(SessionMember {
        session_id: row.get(0)?,
        handle: row.get(1)?,
        adapter_id: row.get(2)?,
        display_name: row.get(3)?,
        role: MemberRole::parse(&row.get::<_, String>(4)?),
        persona_prompt: row.get(5)?,
        worktree_branch: row.get(6)?,
        worktree_path: row.get(7)?,
        acp_session_id: row.get(8)?,
        active_model: row.get(9)?,
        active_effort: row.get(10)?,
        last_seen_msg_seq: row.get(11)?,
        access: read_access_scope(row, 12)?,
    })
}
