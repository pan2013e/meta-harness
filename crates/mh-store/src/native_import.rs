use mh_core::native_import::{NativeContent, NativeEntry, NativeTranscript};
use rusqlite::{Connection, params};

use crate::{Store, StoreError, now_millis};

pub struct ImportHistory {
    pub adapter_id: String,
    pub source_reference: String,
    pub fork_reference: Option<String>,
    pub transcript: NativeTranscript,
}

impl ImportHistory {
    pub(crate) fn write(&self, tx: &Connection, session: &str) -> Result<(), StoreError> {
        if self.fork_reference.as_ref() == Some(&self.source_reference) {
            return Err(StoreError::Conflict(
                "The harness returned the source conversation.".into(),
            ));
        }
        tx.execute(
            "INSERT INTO native_session_imports VALUES (?1, ?2, ?3)",
            params![session, self.adapter_id, self.source_reference],
        )?;

        let entries = &self.transcript.entries;
        let mut cursor = 0;
        while cursor < entries.len() {
            let start = cursor;
            cursor += 1;
            while cursor < entries.len()
                && !matches!(entries[cursor].content, NativeContent::User(_))
            {
                cursor += 1;
            }
            self.write_turn(tx, session, &entries[start..cursor])?;
        }
        if let Some(fork) = &self.fork_reference {
            tx.execute(
                "UPDATE session_members SET acp_session_id = ?1,
                    last_seen_msg_seq = (SELECT COALESCE(MAX(seq), 0) FROM messages WHERE session_id = ?2)
                 WHERE session_id = ?2 AND handle = ?3",
                params![fork, session, self.adapter_id],
            )?;
        } else {
            insert_message(
                tx,
                session,
                &id("chain"),
                "system",
                "system",
                "system_notice",
                if self.source_reference.starts_with("mh-upload:") {
                    "The source member will start a fresh conversation with the uploaded transcript."
                } else {
                    "The harness could not fork the native conversation. The source member will start a fresh conversation with the imported transcript."
                },
                None,
                now_millis(),
            )?;
        }
        Ok(())
    }

    fn write_turn(
        &self,
        tx: &Connection,
        session: &str,
        entries: &[NativeEntry],
    ) -> Result<(), StoreError> {
        let chain = id("chain");
        let turn = entries
            .iter()
            .any(|entry| matches!(entry.content, NativeContent::Step(..)))
            .then(|| id("turn"));
        if let Some(turn) = &turn {
            tx.execute(
                "INSERT INTO turn_trajectories
                    (turn_id, session_id, member_handle, adapter_id, status, started_at, finished_at)
                 VALUES (?1, ?2, ?3, ?3, 'completed', ?4, ?5)",
                params![turn, session, self.adapter_id, entries[0].created_at, entries[entries.len() - 1].created_at],
            )?;
        }
        let mut assistant = false;
        for entry in entries {
            match &entry.content {
                NativeContent::User(text) => insert_message(
                    tx,
                    session,
                    &chain,
                    "user",
                    "user",
                    "text",
                    text,
                    None,
                    entry.created_at,
                )?,
                NativeContent::Assistant(text) => {
                    assistant = true;
                    insert_message(
                        tx,
                        session,
                        &chain,
                        "member",
                        &self.adapter_id,
                        "text",
                        text,
                        turn.as_deref(),
                        entry.created_at,
                    )?;
                }
                NativeContent::Step(kind, payload) => {
                    tx.execute(
                        "INSERT INTO trajectory_events (turn_id, event_kind, payload_json, created_at)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![turn, kind.as_str(), serde_json::to_string(payload)?, entry.created_at],
                    )?;
                }
            }
        }
        if let Some(turn) = &turn
            && !assistant
        {
            insert_message(
                tx,
                session,
                &chain,
                "member",
                &self.adapter_id,
                "text",
                "",
                Some(turn),
                entries[entries.len() - 1].created_at,
            )?;
        }
        Ok(())
    }
}

impl Store {
    pub fn native_session_references(&self, adapter: &str) -> Result<Vec<String>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT acp_session_id FROM session_harness_conversations WHERE adapter_id = ?1
             UNION
             SELECT source_reference FROM native_session_imports WHERE adapter_id = ?1",
        )?;
        let rows = query.query_map([adapter], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

#[allow(clippy::too_many_arguments)]
fn insert_message(
    tx: &Connection,
    session: &str,
    chain: &str,
    sender_kind: &str,
    sender: &str,
    kind: &str,
    content: &str,
    turn: Option<&str>,
    at: i64,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO messages
            (id, session_id, chain_id, sender_kind, sender_id, kind, content, turn_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            id("msg"),
            session,
            chain,
            sender_kind,
            sender,
            kind,
            content,
            turn,
            at
        ],
    )?;
    Ok(())
}

fn id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}
