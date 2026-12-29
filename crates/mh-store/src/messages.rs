use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use mh_core::{ChatImage, ChatMessage, DispatchTaskSpec, MessageKind, SenderKind};

use crate::{Store, StoreError, now_millis};

#[derive(Debug, Clone)]
pub struct NewMessageParams {
    pub id: Option<String>,
    pub session_id: String,
    pub chain_id: String,
    pub parent_msg_id: Option<String>,
    pub sender_kind: SenderKind,
    pub sender_id: String,
    pub recipients: Vec<String>,
    pub kind: MessageKind,
    pub content: String,
    pub turn_id: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, serde::Deserialize)]
pub struct PendingDispatchPayload {
    pub dispatch_id: String,
    pub dispatches: Vec<DispatchTaskSpec>,
}

pub(crate) fn reconcile_interrupted_messages(
    tx: &rusqlite::Transaction<'_>,
) -> Result<(usize, usize), StoreError> {
    // A queued approval never reached the Git mutation. Reopen it for a fresh decision.
    tx.execute(
        "UPDATE messages SET metadata_json = json_set(metadata_json,
             '$.proposal.decision', 'pending',
             '$.proposal.decision_label', 'Meta-Harness restarted before the update ran. Approve again.')
         WHERE kind = 'agent_action' AND CASE WHEN json_valid(metadata_json)
             THEN json_extract(metadata_json, '$.proposal.decision') = 'waiting'
              AND json_extract(metadata_json, '$.proposal.work.kind') = 'update_from_base'
              AND json_extract(metadata_json, '$.proposal.session_id') = session_id
              AND json_extract(metadata_json, '$.forked_history') IS NOT 1 END",
        [],
    )?;
    // Use CASE so malformed legacy metadata never reaches json_extract.
    tx.execute(
        "UPDATE messages SET metadata_json = json_set(metadata_json,
             '$.proposal.decision','failed',
             '$.proposal.decision_label','The app restarted while applying this request. Check its result before retrying.',
             '$.proposal.decided_at', ?1)
         WHERE kind = 'agent_action' AND CASE WHEN json_valid(metadata_json)
             THEN json_extract(metadata_json, '$.proposal.decision') = 'applying' END",
        [now_millis()],
    )?;
    let interrupted = tx.execute(
        "UPDATE messages
         SET metadata_json = json_set(metadata_json, '$.streaming', json('false'),
             '$.interrupted', json('true'), '$.error', json('true'), '$.turn_complete', json('true'),
             '$.error_stage', 'restart', '$.error_detail', 'Meta-Harness restarted before this turn finished.')
         WHERE CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.streaming') = 1 END",
        [],
    )?;
    let failed_dispatches = tx.execute(
        "UPDATE messages
         SET metadata_json = json_set(metadata_json, '$.status', 'failed')
         WHERE kind = 'dispatch_card' AND
             CASE WHEN json_valid(metadata_json) THEN
                 json_extract(metadata_json, '$.status') IN ('pending', 'paused')
                 AND json_extract(metadata_json, '$.forked_history') IS NOT 1
             END",
        [],
    )?;
    tx.execute(
        "UPDATE pending_handoffs SET failure='Interrupted by server restart.'
         WHERE failure IS NULL AND NOT EXISTS(
             SELECT 1 FROM messages m WHERE m.id=pending_handoffs.message_id
             AND m.kind='dispatch_card' AND CASE WHEN json_valid(m.metadata_json) THEN
             json_extract(m.metadata_json,'$.status')='awaiting_confirmation' END
         )",
        [],
    )?;
    Ok((interrupted, failed_dispatches))
}

impl Store {
    pub fn take_awaiting_dispatch(
        &self,
        session_id: &str,
        dispatch_id: &str,
        new_status: &str,
    ) -> Result<Option<(ChatMessage, PendingDispatchPayload)>, StoreError> {
        if !matches!(new_status, "pending" | "cancelled") {
            return Err(StoreError::Conflict("Invalid dispatch decision.".into()));
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let message = tx
            .query_row(
                "UPDATE messages SET metadata_json = json_set(metadata_json, '$.status', ?3)
                 WHERE id = (
                     SELECT id FROM messages WHERE session_id = ?1 AND kind = 'dispatch_card'
                     AND CASE WHEN json_valid(metadata_json) THEN
                         json_extract(metadata_json, '$.dispatch_id') = ?2
                         AND json_extract(metadata_json, '$.status') = 'awaiting_confirmation'
                         AND json_extract(metadata_json, '$.forked_history') IS NOT 1
                     END
                     ORDER BY seq DESC LIMIT 1
                 )
                 RETURNING seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                           sender_id, recipients_json, kind, content, turn_id, metadata_json, created_at",
                params![session_id, dispatch_id, new_status],
                map_message_row,
            )
            .optional()?;
        let decision = message
            .map(|message| {
                let payload =
                    serde_json::from_value::<PendingDispatchPayload>(message.metadata.clone())?;
                Ok::<_, StoreError>((message, payload))
            })
            .transpose()?;
        if new_status == "cancelled"
            && let Some((card, _)) = &decision
        {
            tx.execute("UPDATE pending_handoffs SET failure='Dispatch declined.' WHERE message_id=?1 AND failure IS NULL", [&card.id])?;
            crate::reports::settle(&tx, Some(session_id))?;
        }
        tx.commit()?;
        Ok(decision)
    }

    pub(crate) fn cancel_awaiting_dispatches(
        tx: &rusqlite::Transaction<'_>,
        session_id: &str,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        let mut stmt = tx.prepare(
            "UPDATE messages SET metadata_json = json_set(metadata_json, '$.status', 'cancelled')
             WHERE session_id = ?1 AND kind = 'dispatch_card' AND
                 CASE WHEN json_valid(metadata_json) THEN
                     json_extract(metadata_json, '$.status') = 'awaiting_confirmation'
                     AND json_extract(metadata_json, '$.forked_history') IS NOT 1
                 END
             RETURNING seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                       sender_id, recipients_json, kind, content, turn_id, metadata_json, created_at",
        )?;
        let rows = stmt.query_map([session_id], map_message_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn get_client_message(
        &self,
        session_id: &str,
        client_id: uuid::Uuid,
    ) -> Result<Option<ChatMessage>, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                    sender_id, recipients_json, kind, content, turn_id, metadata_json, created_at
             FROM messages WHERE session_id = ?1
             AND (CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.client_message_id') END) = ?2
             ORDER BY seq LIMIT 1",
            params![session_id, client_id.to_string()],
            map_message_row,
        ).optional()?)
    }

    pub fn append_message(&self, msg: NewMessageParams) -> Result<ChatMessage, StoreError> {
        self.append_message_with_images(msg, &[])
    }

    pub fn append_message_with_images(
        &self,
        msg: NewMessageParams,
        images: &[ChatImage],
    ) -> Result<ChatMessage, StoreError> {
        self.insert_message(msg, images, &[], None)
    }

    pub fn append_message_with_attachments(
        &self,
        msg: NewMessageParams,
        images: &[ChatImage],
        attachments: &[(mh_core::ChatAttachment, String)],
    ) -> Result<ChatMessage, StoreError> {
        self.insert_message(msg, images, attachments, None)
    }

    /// Publish an empty recovery anchor at the time its first text arrives.
    /// Keeping its ID preserves references, while a new sequence reaches peers
    /// that already advanced past the placeholder.
    pub fn materialize_recovery_anchor(
        &self,
        id: &str,
        mut msg: NewMessageParams,
    ) -> Result<ChatMessage, StoreError> {
        msg.id = Some(id.to_owned());
        self.insert_message(msg, &[], &[], Some(id))
    }

    fn insert_message(
        &self,
        mut msg: NewMessageParams,
        images: &[ChatImage],
        attachments: &[(mh_core::ChatAttachment, String)],
        recovery_anchor: Option<&str>,
    ) -> Result<ChatMessage, StoreError> {
        let id = msg
            .id
            .take()
            .unwrap_or_else(|| format!("msg_{}", uuid::Uuid::new_v4().simple()));
        let recipients_json = serde_json::to_string(&msg.recipients)?;
        if !images.is_empty() {
            msg.metadata["images"] = serde_json::json!(
                images
                    .iter()
                    .map(|image| &image.mime_type)
                    .collect::<Vec<_>>()
            );
        }
        if !attachments.is_empty() {
            msg.metadata["attachments"] = serde_json::json!(attachments.iter().map(|(item, _)| serde_json::json!({
                "id": item.id, "filename": item.filename, "mime_type": item.mime_type, "size_bytes": item.bytes.len(),
            })).collect::<Vec<_>>());
        }
        let metadata_json = serde_json::to_string(&msg.metadata)?;

        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        if msg.sender_kind == SenderKind::User && msg.kind == MessageKind::Text {
            tx.execute(
                "INSERT INTO requests(session_id,id,max_hops,hops_used,recovery_handoff_used)
                 SELECT id,?2,MAX(1,max_hops),0,0 FROM sessions WHERE id=?1
                 ON CONFLICT(session_id,id) DO NOTHING",
                params![msg.session_id, msg.chain_id],
            )?;
        }
        if let Some(anchor) = recovery_anchor {
            let removed = tx.execute(
                 "DELETE FROM messages WHERE id = ?1 AND session_id = ?2 AND turn_id = ?3
                 AND content = '' AND CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.streaming') = 1 END
                 AND NOT EXISTS (SELECT 1 FROM message_images WHERE message_id = ?1)",
                params![anchor, msg.session_id, msg.turn_id],
            )?;
            if removed != 1 {
                return Err(StoreError::Conflict(
                    "The recovery anchor is no longer pending.".into(),
                ));
            }
        }
        let created_at = now_millis();
        let seq =
            insert_message_record(&tx, &id, &msg, &recipients_json, &metadata_json, created_at)?;
        crate::handoffs::queue_recipients(&tx, &id, &msg)?;
        for (index, image) in images.iter().enumerate() {
            tx.execute("INSERT INTO message_images (message_id, image_index, mime_type, bytes) VALUES (?1, ?2, ?3, ?4)",
                params![id, index, image.mime_type, image.bytes])?;
        }
        for (item, sha256) in attachments {
            tx.execute("INSERT INTO message_attachments
                (id, message_id, session_id, filename, mime_type, size_bytes, sha256, is_text, text_excerpt, content, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![item.id, id, msg.session_id, item.filename, item.mime_type, item.bytes.len(),
                    sha256, item.text_excerpt.is_some(), item.text_excerpt, item.bytes, created_at])?;
        }
        tx.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![created_at, msg.session_id],
        )?;
        tx.commit()?;

        Ok(ChatMessage {
            seq,
            id,
            session_id: msg.session_id,
            chain_id: msg.chain_id,
            parent_msg_id: msg.parent_msg_id,
            sender_kind: msg.sender_kind,
            sender_id: msg.sender_id,
            recipients: msg.recipients,
            kind: msg.kind,
            content: msg.content,
            turn_id: msg.turn_id,
            metadata: msg.metadata,
            created_at,
        })
    }

    pub fn download_attachment(
        &self,
        session: &str,
        message: &str,
        id: &str,
    ) -> Result<Option<(String, Vec<u8>)>, StoreError> {
        let conn = self.conn()?;
        Ok(conn
            .query_row(
                "SELECT filename, content FROM message_attachments
            WHERE session_id = ?1 AND message_id = ?2 AND id = ?3",
                params![session, message, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn attachment_page(
        &self,
        session: &str,
        id: &str,
        offset: u32,
        limit: u32,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        let conn = self.conn()?;
        Ok(conn.query_row("SELECT filename, mime_type, size_bytes, sha256, substr(content, ?3, ?4)
            FROM message_attachments WHERE session_id = ?1 AND id = ?2",
            params![session, id, u64::from(offset) + 1, limit.clamp(1, 16 * 1024)], |row| {
                let bytes = row.get::<_, Vec<u8>>(4)?;
                let size = row.get::<_, u64>(2)?;
                let next = u64::from(offset) + bytes.len() as u64;
                Ok(serde_json::json!({
                    "filename": row.get::<_, String>(0)?, "mime_type": row.get::<_, String>(1)?,
                    "size_bytes": size, "sha256": row.get::<_, String>(3)?, "offset_bytes": offset,
                    "next_offset_bytes": (next < size).then_some(next), "data_base64": mh_core::ChatAttachment::encode_page(&bytes),
                }))
            }).optional()?)
    }

    pub fn get_message_image(
        &self,
        session_id: &str,
        message_id: &str,
        index: u32,
    ) -> Result<Option<ChatImage>, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT i.mime_type, i.bytes FROM message_images i JOIN messages m ON m.id = i.message_id
             WHERE m.session_id = ?1 AND m.id = ?2 AND i.image_index = ?3",
            params![session_id, message_id, index], map_image_row).optional()?)
    }

    pub fn list_chain_images(
        &self,
        session_id: &str,
        chain_id: &str,
    ) -> Result<Vec<ChatImage>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT i.mime_type, i.bytes FROM message_images i JOIN messages m ON m.id = i.message_id
             WHERE m.session_id = ?1 AND m.chain_id = ?2 AND m.sender_kind = 'user'
             ORDER BY i.image_index",
        )?;
        stmt.query_map(params![session_id, chain_id], map_image_row)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn chain_user_content(
        &self,
        session_id: &str,
        chain_id: &str,
    ) -> Result<Option<String>, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT content FROM messages WHERE session_id = ?1 AND chain_id = ?2 AND sender_kind = 'user'
             ORDER BY seq LIMIT 1",
            params![session_id, chain_id],
            |row| row.get(0),
        ).optional()?)
    }

    pub fn latest_message_seq(&self, session: &str) -> Result<i64, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM messages WHERE session_id = ?1",
            [session],
            |row| row.get(0),
        )?)
    }

    pub fn has_newer_user_message(&self, session_id: &str, seq: i64) -> Result<bool, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE session_id = ?1 AND seq > ?2 AND sender_kind = 'user')",
            params![session_id, seq],
            |row| row.get(0),
        )?)
    }

    /// Only interrupted turns still eligible for explicit Resume need their
    /// in-memory scoped baseline. Durable recovery metadata remains in chat.
    pub fn resumable_private_baselines(&self, session_id: &str) -> Result<Vec<String>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "WITH last_user(seq) AS (
                SELECT COALESCE(MAX(seq), 0) FROM messages WHERE session_id = ?1 AND sender_kind = 'user'
             )
             SELECT DISTINCT json_extract(m.metadata_json, '$.resume_private_git.baseline_id')
             FROM messages m JOIN turn_trajectories t ON m.turn_id = t.turn_id
             WHERE m.session_id = ?1 AND t.session_id = ?1 AND t.status IN ('failed', 'cancelled')
             AND CASE WHEN json_valid(m.metadata_json) THEN
                 json_type(m.metadata_json, '$.resume_private_git.baseline_id') = 'text'
                 AND json_extract(m.metadata_json, '$.forked_history') IS NOT 1
                 AND (json_extract(m.metadata_json, '$.error') = 1 OR json_extract(m.metadata_json, '$.cancelled') = 1)
                 AND COALESCE(json_extract(m.metadata_json, '$.resume_anchor_seq'), m.seq) >= (SELECT seq FROM last_user)
             END
             AND NOT EXISTS (
                 SELECT 1 FROM messages r WHERE r.session_id = ?1
                 AND CASE WHEN json_valid(r.metadata_json) THEN json_extract(r.metadata_json, '$.resumed_turn_id') = m.turn_id END
             )",
        )?;
        let rows = stmt.query_map([session_id], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn chain_client_time_zone(
        &self,
        session_id: &str,
        chain_id: &str,
    ) -> Result<Option<String>, StoreError> {
        self.conn()?.query_row(
            "SELECT CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.client_time_zone') END
             FROM messages WHERE session_id = ?1 AND chain_id = ?2 AND sender_kind = 'user'
             ORDER BY seq LIMIT 1",
            params![session_id, chain_id],
            |row| row.get(0),
        ).optional().map(Option::flatten).map_err(Into::into)
    }

    pub fn resume_notice(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Result<Option<ChatMessage>, StoreError> {
        Ok(self.conn()?.query_row(
             "SELECT seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                    sender_id, recipients_json, kind, content, turn_id, metadata_json, created_at
             FROM messages WHERE session_id = ?1
               AND CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.resumed_turn_id') = ?2 END
             LIMIT 1",
            params![session_id, turn_id], map_message_row,
        ).optional()?)
    }

    pub fn chain_has_turn_message(
        &self,
        session_id: &str,
        chain_id: &str,
    ) -> Result<bool, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE session_id = ?1 AND chain_id = ?2 AND turn_id IS NOT NULL)",
            params![session_id, chain_id], |row| row.get(0),
        )?)
    }

    pub fn search_messages(
        &self,
        query: &str,
        project: Option<&str>,
        session: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<serde_json::Value>, StoreError> {
        let Some(query) = crate::memory::build_safe_fts_query(query) else {
            return Ok(Vec::new());
        };
        let conn = self.conn()?;
        let mut statement = conn.prepare(
            "SELECT s.id, s.project_id, s.title, m.id, m.seq, m.sender_id, m.sender_kind,
                    snippet(messages_fts, 0, '', '', '…', 28), m.created_at, s.side_chat_parent_id
             FROM messages_fts JOIN messages m ON m.rowid = messages_fts.rowid
             JOIN sessions s ON s.id = m.session_id
             WHERE messages_fts MATCH ?1 AND (?2 IS NULL OR s.project_id = ?2)
               AND (?3 IS NULL OR s.id = ?3)
             ORDER BY rank, m.seq DESC LIMIT ?4 OFFSET ?5",
        )?;
        let rows = statement.query_map(
            params![query, project, session, limit.clamp(1, 100), offset],
            |row| {
                Ok(serde_json::json!({
                    "session_id": row.get::<_, String>(0)?,
                    "project_id": row.get::<_, Option<String>>(1)?,
                    "session_title": row.get::<_, String>(2)?,
                    "message_id": row.get::<_, String>(3)?,
                    "seq": row.get::<_, i64>(4)?,
                    "sender_id": row.get::<_, String>(5)?,
                    "sender_kind": row.get::<_, String>(6)?,
                    "snippet": row.get::<_, String>(7)?,
                    "created_at": row.get::<_, i64>(8)?,
                    "side_chat_parent_id": row.get::<_, Option<String>>(9)?,
                }))
            },
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn user_shared_session_id(&self, source: &str, target: &str) -> Result<bool, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT content FROM messages WHERE session_id = ?1 AND sender_kind = 'user'
             AND instr(content, ?2) > 0
             AND CASE WHEN json_valid(metadata_json)
                 THEN json_extract(metadata_json, '$.check_fix') IS NOT 1
                 ELSE 0 END",
        )?;
        let rows = stmt.query_map(params![source, target], |row| row.get::<_, String>(0))?;
        for content in rows {
            if content?
                .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '-')
                .any(|word| word == target)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn has_waiting_base_update(&self, session: &str) -> Result<bool, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM messages WHERE session_id = ?1 AND kind = 'agent_action'
                AND CASE WHEN json_valid(metadata_json)
                    THEN json_extract(metadata_json, '$.proposal.decision') = 'waiting'
                    AND json_extract(metadata_json, '$.proposal.work.kind') = 'update_from_base'
                    AND json_extract(metadata_json, '$.proposal.session_id') = ?1
                    AND json_extract(metadata_json, '$.forked_history') IS NOT 1 END)",
            [session],
            |row| row.get(0),
        )?)
    }

    pub fn update_agent_action(
        &self,
        session: &str,
        id: &str,
        expected: &str,
        data: Value,
    ) -> Result<Option<ChatMessage>, StoreError> {
        let conn = self.conn()?;
        let changed = conn.execute(
            "UPDATE messages SET metadata_json = ?4 WHERE session_id = ?1 AND id = ?2
             AND kind = 'agent_action' AND json_extract(metadata_json, '$.proposal.decision') = ?3
             AND json_extract(metadata_json, '$.proposal.session_id') = ?1
             AND json_extract(metadata_json, '$.forked_history') IS NOT 1",
            params![session, id, expected, serde_json::to_string(&data)?],
        )?;
        drop(conn);
        if changed == 1 {
            self.get_message(id).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn update_message(
        &self,
        id: &str,
        content: &str,
        metadata: Option<Value>,
    ) -> Result<ChatMessage, StoreError> {
        let conn = self.conn()?;
        if let Some(meta) = metadata {
            let meta_json = serde_json::to_string(&meta)?;
            conn.execute(
                "UPDATE messages SET content = ?1, metadata_json = ?2 WHERE id = ?3",
                params![content, meta_json, id],
            )?;
        } else {
            conn.execute(
                "UPDATE messages SET content = ?1 WHERE id = ?2",
                params![content, id],
            )?;
        }
        drop(conn);
        self.get_message(id)
    }

    /// Publish a completed stream to agent context without moving the chat row.
    /// Reserve a cursor in the same sequence space as new messages, atomically
    /// with closing the segment, so concurrent snapshots see either state.
    pub fn complete_stream_message(
        &self,
        id: &str,
        content: &str,
        metadata: &Value,
    ) -> Result<ChatMessage, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let context_seq: i64 = tx.query_row(
            "UPDATE sqlite_sequence SET seq = seq + 1 WHERE name = 'messages' RETURNING seq",
            [],
            |row| row.get(0),
        )?;
        let message = tx.query_row(
            "UPDATE messages SET content = ?2, metadata_json = ?3, context_seq = ?4
             WHERE id = ?1 AND CASE WHEN json_valid(metadata_json)
                 THEN json_extract(metadata_json, '$.streaming') = 1 END
             RETURNING seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                       sender_id, recipients_json, kind, content, turn_id, metadata_json, created_at",
            params![id, content, serde_json::to_string(metadata)?, context_seq],
            map_message_row,
        )?;
        tx.commit()?;
        Ok(message)
    }

    /// Keep the question at its original chat position while making its answer
    /// available to peers that already read past that position.
    pub fn resolve_question(&self, id: &str, metadata: &Value) -> Result<ChatMessage, StoreError> {
        self.conn()?.query_row(
             "UPDATE messages SET metadata_json = json_set(?2, '$.resolved_after_seq',
                MAX(
                    (SELECT MAX(peer.seq) FROM messages peer WHERE peer.session_id = messages.session_id),
                    COALESCE((SELECT MAX(peer.context_seq) FROM messages peer
                        WHERE peer.session_id = messages.session_id), 0)))
             WHERE id = ?1 AND kind = 'user_question'
               AND CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.question_state') = 'pending' END
             RETURNING seq, id, session_id, chain_id, parent_msg_id, sender_kind, sender_id,
                       recipients_json, kind, content, turn_id, metadata_json, created_at",
            params![id, serde_json::to_string(metadata)?], map_message_row,
        ).optional()?.ok_or_else(|| StoreError::NotFound("This question is no longer open.".into()))
    }

    /// Persists a coalesced streaming update and returns its revision for replay and reconnect.
    pub fn append_message_delta(
        &self,
        id: &str,
        delta: &str,
        replace: bool,
    ) -> Result<u64, StoreError> {
        self.conn()?
            .query_row(
                "UPDATE messages
             SET content = CASE WHEN ?2 THEN ?3 ELSE content || ?3 END,
                 metadata_json = json_set(metadata_json, '$.stream_revision',
                     COALESCE(json_extract(metadata_json, '$.stream_revision'), 0) + 1)
             WHERE id = ?1 AND CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.streaming') = 1 END
             RETURNING json_extract(metadata_json, '$.stream_revision')",
                params![id, replace, delta],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("streaming message {id}")))
    }

    pub fn get_message(&self, id: &str) -> Result<ChatMessage, StoreError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                    sender_id, recipients_json, kind, content, turn_id,
                    metadata_json, created_at
             FROM messages WHERE id = ?1",
            params![id],
            map_message_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("message {id}")))
    }

    pub fn turn_reply_pointer(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Result<Option<(String, i64)>, StoreError> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT id, seq FROM messages
             WHERE session_id = ?1 AND turn_id = ?2 AND sender_kind IN ('member', 'orchestrator')
               AND kind = 'text'
             ORDER BY seq DESC LIMIT 1",
                params![session_id, turn_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn list_resolved_turn_questions(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
             "SELECT seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                    sender_id, recipients_json, kind, content, turn_id, metadata_json, created_at
             FROM messages WHERE session_id = ?1 AND turn_id = ?2 AND kind = 'user_question'
               AND CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.question_state') IN ('accept', 'decline', 'cancel') END
             ORDER BY seq",
        )?;
        stmt.query_map(params![session_id, turn_id], map_message_row)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn list_messages(
        &self,
        session_id: &str,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        let conn = self.conn()?;
        let limit_i = i64::from(limit.clamp(1, 500));
        let mut rows_vec = if let Some(before) = before_seq {
            let mut stmt = conn.prepare(
                "SELECT seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                        sender_id, recipients_json, kind, content, turn_id,
                        metadata_json, created_at
                 FROM messages
                 WHERE session_id = ?1 AND seq < ?2
                 ORDER BY seq DESC
                 LIMIT ?3",
            )?;
            let mapped = stmt.query_map(params![session_id, before, limit_i], map_message_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        } else {
            let mut stmt = conn.prepare(
                "SELECT seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                        sender_id, recipients_json, kind, content, turn_id,
                        metadata_json, created_at
                 FROM messages
                 WHERE session_id = ?1
                 ORDER BY seq DESC
                 LIMIT ?2",
            )?;
            let mapped = stmt.query_map(params![session_id, limit_i], map_message_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };
        rows_vec.reverse();
        Ok(rows_vec)
    }

    pub fn list_unseen_deltas(
        &self,
        session_id: &str,
        since_seq: i64,
        limit: u32,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        self.list_prompt_messages(session_id, Some(since_seq), limit)
            .map(|(messages, _)| messages)
    }

    /// Prompt snapshots use publication order for the cursor and chat order for
    /// presentation. A fresh native conversation receives the newest window.
    pub fn list_prompt_messages(
        &self,
        session_id: &str,
        since_seq: Option<i64>,
        limit: u32,
    ) -> Result<(Vec<ChatMessage>, i64), StoreError> {
        self.list_member_prompt_messages(session_id, since_seq, limit, None)
    }

    pub fn list_member_prompt_messages(
        &self,
        session_id: &str,
        since_seq: Option<i64>,
        limit: u32,
        handle: Option<&str>,
    ) -> Result<(Vec<ChatMessage>, i64), StoreError> {
        let conn = self.conn()?;
        let limit = i64::from(limit.clamp(1, 200));
        let mut stmt = conn.prepare(
            "WITH visible AS (
                 SELECT seq, seq AS cursor FROM messages
                 WHERE session_id = ?1 AND seq > COALESCE(?2, 0) AND context_seq IS NULL
                     AND (kind IN ('text', 'consult_thread', 'merge_notice', 'dispatch_card', 'user_question')
                         OR CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.compacted_context') = 1 END)
                     AND (kind != 'text' OR (
                         (TRIM(content, char(9, 10, 13, 32)) != '' OR
                          CASE WHEN json_valid(metadata_json) THEN
                              json_type(metadata_json, '$.images') = 'array'
                              OR json_type(metadata_json, '$.attachments') = 'array' END)
                         AND CASE WHEN json_valid(metadata_json)
                             THEN json_extract(metadata_json, '$.streaming') IS NOT 1 ELSE 1 END
                     ))
                 UNION ALL
                 SELECT seq, context_seq FROM messages
                 WHERE session_id = ?1 AND context_seq > COALESCE(?2, 0)
                     AND TRIM(content, char(9, 10, 13, 32)) != ''
             ), recent AS (
                 SELECT visible.seq, visible.cursor FROM visible
                 JOIN messages own ON own.seq = visible.seq
                 WHERE (?2 IS NULL OR ?4 IS NULL OR own.kind != 'text' OR own.sender_kind NOT IN ('member', 'orchestrator') OR own.sender_id != ?4)
                   AND (?4 IS NULL OR own.sender_id = ?4 OR NOT EXISTS (
                       SELECT 1 FROM request_turns rt
                       WHERE rt.turn_id = own.turn_id AND rt.session_id = ?1 AND rt.audience = 'agents'
                         AND CASE WHEN json_valid(own.metadata_json) THEN
                             (own.kind = 'text' AND json_extract(own.metadata_json, '$.via') IS NOT 'mcp_chat_send_message')
                             OR (own.kind = 'consult_thread' AND json_extract(own.metadata_json, '$.consult_role') = 'answer')
                             ELSE own.kind IN ('text','consult_thread') END
                         AND NOT EXISTS (
                             SELECT 1 FROM handoffs h JOIN turn_trajectories caller ON caller.turn_id=h.caller_turn_id
                             WHERE h.helper_turn_id=COALESCE(rt.report_for,rt.turn_id) AND caller.member_handle=?4
                         )
                   ))
                 ORDER BY
                     CASE WHEN ?2 IS NULL THEN cursor END DESC, cursor ASC LIMIT ?3
             ), updates AS (
                 SELECT seq, cursor FROM recent
                 UNION ALL
                 SELECT seq, 0 FROM messages WHERE session_id = ?1 AND seq <= ?2 AND kind = 'user_question'
                     AND CASE WHEN json_valid(metadata_json) THEN json_extract(metadata_json, '$.resolved_after_seq') >= ?2 END
             )
             SELECT m.seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                    sender_id, recipients_json, kind, content, turn_id, metadata_json, created_at, updates.cursor
             FROM updates JOIN messages m ON m.seq = updates.seq ORDER BY m.seq",
        )?;
        let rows = stmt.query_map(params![session_id, since_seq, limit, handle], |row| {
            Ok((map_message_row(row)?, row.get::<_, i64>(13)?))
        })?;
        let mut messages = Vec::new();
        let mut cursor = since_seq.unwrap_or_default();
        for row in rows {
            let (message, seen) = row?;
            cursor = cursor.max(seen);
            messages.push(message);
        }
        Ok((messages, cursor))
    }
}

fn map_image_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChatImage> {
    Ok(ChatImage {
        mime_type: row.get(0)?,
        bytes: row.get(1)?,
    })
}

pub(crate) fn insert_message_record(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    msg: &NewMessageParams,
    recipients_json: &str,
    metadata_json: &str,
    created_at: i64,
) -> Result<i64, StoreError> {
    tx.execute(
        "INSERT INTO messages (
            id, session_id, chain_id, parent_msg_id, sender_kind, sender_id, recipients_json,
            kind, content, turn_id, metadata_json, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            id,
            msg.session_id,
            msg.chain_id,
            msg.parent_msg_id,
            msg.sender_kind.as_str(),
            msg.sender_id,
            recipients_json,
            msg.kind.as_str(),
            msg.content,
            msg.turn_id,
            metadata_json,
            created_at
        ],
    )?;
    Ok(tx.last_insert_rowid())
}

pub(crate) fn map_message_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChatMessage> {
    let recipients_str: String = row.get(7)?;
    let metadata_str: String = row.get(11)?;
    let recipients: Vec<String> = serde_json::from_str(&recipients_str).unwrap_or_default();
    let metadata: Value =
        serde_json::from_str(&metadata_str).unwrap_or_else(|_| Value::Object(Default::default()));

    Ok(ChatMessage {
        seq: row.get(0)?,
        id: row.get(1)?,
        session_id: row.get(2)?,
        chain_id: row.get(3)?,
        parent_msg_id: row.get(4)?,
        sender_kind: SenderKind::parse(&row.get::<_, String>(5)?),
        sender_id: row.get(6)?,
        recipients,
        kind: MessageKind::parse(&row.get::<_, String>(8)?),
        content: row.get(9)?,
        turn_id: row.get(10)?,
        metadata,
        created_at: row.get(12)?,
    })
}
