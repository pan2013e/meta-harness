use rusqlite::{Connection, params};

use crate::{Store, StoreError};

const MAX_ATTEMPTS: u32 = 6;

pub(crate) fn record_orphan(
    conn: &Connection,
    adapter: &str,
    reference: &str,
    now: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO harness_conversation_cleanup(adapter_id, reference, kind, action, next_attempt_at, recorded_at)
         VALUES (?1, ?2, 'orphan', 'delete', ?3, ?3)
         ON CONFLICT(adapter_id, reference) DO UPDATE SET
            kind = 'orphan', action = 'delete', next_attempt_at = excluded.next_attempt_at,
            recorded_at = excluded.recorded_at, attempts = 0, last_error = NULL
         WHERE harness_conversation_cleanup.action <> 'delete'
           AND NOT EXISTS (SELECT 1 FROM session_harness_conversations c
               WHERE c.adapter_id = excluded.adapter_id AND c.acp_session_id = excluded.reference)",
        params![adapter, reference, now],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct CleanupEntry {
    pub adapter_id: String,
    pub reference: String,
    pub kind: String,
    pub action: String,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub next_attempt_at: i64,
}

#[derive(Debug, serde::Serialize)]
pub struct ConversationOwnership {
    pub reference: String,
    pub session_id: String,
    pub title: String,
    pub archived: bool,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationRetention {
    pub one_off: bool,
    #[serde(default)]
    pub orphaned: bool,
}

impl Default for ConversationRetention {
    fn default() -> Self {
        Self {
            one_off: true,
            orphaned: false,
        }
    }
}

impl Store {
    pub fn conversation_retention(
        &self,
        adapter: &str,
    ) -> Result<ConversationRetention, StoreError> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn()?
            .query_row(
                "SELECT one_off, orphaned FROM harness_conversation_retention WHERE adapter_id = ?1",
                [adapter],
                |row| {
                    Ok(ConversationRetention {
                        one_off: row.get(0)?,
                        orphaned: row.get(1)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn save_conversation_retention(
        &self,
        adapter: &str,
        retention: ConversationRetention,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO harness_conversation_retention(adapter_id, one_off, orphaned) VALUES (?1, ?2, ?3)
             ON CONFLICT(adapter_id) DO UPDATE SET one_off = excluded.one_off, orphaned = excluded.orphaned",
            params![adapter, retention.one_off, retention.orphaned],
        )?;
        Ok(())
    }

    pub fn cancel_conversation_cleanup(
        &self,
        adapter: &str,
        reference: &str,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "DELETE FROM harness_conversation_cleanup WHERE adapter_id = ?1 AND reference = ?2",
            params![adapter, reference],
        )?;
        Ok(())
    }

    pub fn conversation_links(
        &self,
        adapter: &str,
    ) -> Result<Vec<ConversationOwnership>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT h.acp_session_id, s.id, s.title, s.archived_at IS NOT NULL, s.updated_at
             FROM session_harness_conversations h JOIN sessions s ON s.id = h.session_id
             WHERE h.adapter_id = ?1 ORDER BY s.archived_at IS NOT NULL, s.updated_at DESC",
        )?;
        Ok(query
            .query_map([adapter], |row| {
                Ok(ConversationOwnership {
                    reference: row.get(0)?,
                    session_id: row.get(1)?,
                    title: row.get(2)?,
                    archived: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn conversation_cleanup_for_adapter(
        &self,
        adapter: &str,
    ) -> Result<Vec<CleanupEntry>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT adapter_id, reference, kind, action, attempts, last_error, next_attempt_at
             FROM harness_conversation_cleanup WHERE adapter_id = ?1 ORDER BY next_attempt_at LIMIT 1000",
        )?;
        Ok(query
            .query_map([adapter], |row| {
                Ok(CleanupEntry {
                    adapter_id: row.get(0)?,
                    reference: row.get(1)?,
                    kind: row.get(2)?,
                    action: row.get(3)?,
                    attempts: row.get(4)?,
                    last_error: row.get(5)?,
                    next_attempt_at: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn remove_one_off_conversation(
        &self,
        adapter: &str,
        reference: &str,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "DELETE FROM harness_conversation_cleanup WHERE adapter_id = ?1 AND reference = ?2 AND kind = 'ephemeral'",
            params![adapter, reference],
        )?;
        Ok(())
    }

    pub fn record_deleted_conversation(
        &self,
        adapter: &str,
        reference: &str,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute("UPDATE session_members SET acp_session_id = NULL WHERE adapter_id = ?1 AND acp_session_id = ?2", params![adapter, reference])?;
        tx.execute("DELETE FROM session_harness_conversations WHERE adapter_id = ?1 AND acp_session_id = ?2", params![adapter, reference])?;
        tx.execute(
            "DELETE FROM harness_conversation_cleanup WHERE adapter_id = ?1 AND reference = ?2",
            params![adapter, reference],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn enqueue_conversation_cleanup(
        &self,
        adapter: &str,
        reference: &str,
        kind: &str,
        action: &str,
        now: i64,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO harness_conversation_cleanup(adapter_id, reference, kind, action, next_attempt_at)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(adapter_id, reference) DO UPDATE SET
             kind = excluded.kind, action = excluded.action, attempts = 0, last_error = NULL, next_attempt_at = excluded.next_attempt_at, recorded_at = NULL",
            params![adapter, reference, kind, action, now],
        )?;
        Ok(())
    }

    #[cfg(test)]
    fn conversation_summary(&self, adapter: &str) -> Result<(usize, usize), StoreError> {
        let conn = self.conn()?;
        Ok(conn.query_row(
            "SELECT (SELECT COUNT(DISTINCT acp_session_id) FROM session_harness_conversations WHERE adapter_id = ?1),
                    (SELECT COUNT(*) FROM harness_conversation_cleanup r WHERE adapter_id = ?1
                     AND NOT EXISTS (SELECT 1 FROM session_harness_conversations c
                         WHERE c.adapter_id = r.adapter_id AND c.acp_session_id = r.reference))",
            [adapter], |row| Ok((row.get(0)?, row.get(1)?)))?)
    }

    pub fn next_conversation_cleanup(&self, now: i64) -> Result<Vec<CleanupEntry>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT adapter_id, reference, kind, action, attempts, last_error, next_attempt_at
             FROM harness_conversation_cleanup WHERE next_attempt_at <= ?1 AND attempts < ?2
             AND (kind <> 'ephemeral' OR COALESCE((SELECT one_off FROM harness_conversation_retention r
                 WHERE r.adapter_id = harness_conversation_cleanup.adapter_id), 1) = 1)
             AND (kind <> 'orphan' OR recorded_at IS NULL OR (
                 COALESCE((SELECT orphaned FROM harness_conversation_retention r
                       WHERE r.adapter_id = harness_conversation_cleanup.adapter_id), 0) = 1
                 AND recorded_at + 2592000000 <= ?1
                 AND NOT EXISTS (SELECT 1 FROM session_harness_conversations c
                       WHERE c.adapter_id = harness_conversation_cleanup.adapter_id
                       AND c.acp_session_id = harness_conversation_cleanup.reference)
             ))
             ORDER BY next_attempt_at LIMIT 32",
        )?;
        Ok(query
            .query_map(params![now, MAX_ATTEMPTS], |row| {
                Ok(CleanupEntry {
                    adapter_id: row.get(0)?,
                    reference: row.get(1)?,
                    kind: row.get(2)?,
                    action: row.get(3)?,
                    attempts: row.get(4)?,
                    last_error: row.get(5)?,
                    next_attempt_at: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn finish_conversation_cleanup(
        &self,
        entry: &CleanupEntry,
        now: i64,
        error: Option<&str>,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        if let Some(error) = error {
            let delay = 60_000i64 * 4i64.pow(entry.attempts.min(MAX_ATTEMPTS));
            conn.execute(
                "UPDATE harness_conversation_cleanup SET attempts = attempts + 1, last_error = ?6, next_attempt_at = ?7
                 WHERE adapter_id = ?1 AND reference = ?2 AND action = ?3 AND attempts = ?4 AND next_attempt_at = ?5",
                params![entry.adapter_id, entry.reference, entry.action, entry.attempts, entry.next_attempt_at, error, now.saturating_add(delay)],
            )?;
        } else {
            conn.execute(
                "DELETE FROM harness_conversation_cleanup WHERE adapter_id = ?1 AND reference = ?2 AND action = ?3 AND attempts = ?4 AND next_attempt_at = ?5",
                params![entry.adapter_id, entry.reference, entry.action, entry.attempts, entry.next_attempt_at],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_orphans_require_owner_opt_in_and_a_thirty_day_age() {
        let store = Store::open_in_memory().unwrap();
        let deadline = 100 + 2_592_000_000;
        store
            .conn()
            .and_then(|conn| record_orphan(&conn, "claude", "old", 100))
            .unwrap();
        assert_eq!(store.conversation_summary("claude").unwrap(), (0, 1));
        assert!(
            store
                .next_conversation_cleanup(deadline)
                .unwrap()
                .is_empty()
        );
        store
            .save_conversation_retention(
                "claude",
                ConversationRetention {
                    one_off: true,
                    orphaned: true,
                },
            )
            .unwrap();
        assert!(
            store
                .next_conversation_cleanup(deadline - 1)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store.next_conversation_cleanup(deadline).unwrap()[0].reference,
            "old"
        );
    }

    #[test]
    fn cleanup_retries_later_and_cannot_remove_a_superseding_request() {
        let store = Store::open_in_memory().unwrap();
        store
            .enqueue_conversation_cleanup("claude", "fixture", "chat", "archive", 100)
            .unwrap();
        let first = store.next_conversation_cleanup(100).unwrap().pop().unwrap();
        store
            .finish_conversation_cleanup(&first, 100, Some("Harness disconnected"))
            .unwrap();
        assert!(store.next_conversation_cleanup(60_099).unwrap().is_empty());
        let second = store
            .next_conversation_cleanup(60_100)
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(second.attempts, 1);
        store
            .enqueue_conversation_cleanup("claude", "fixture", "chat", "restore", 60_101)
            .unwrap();
        store
            .finish_conversation_cleanup(&second, 60_101, None)
            .unwrap();
        assert_eq!(
            store.next_conversation_cleanup(60_101).unwrap()[0].action,
            "restore"
        );
    }
}
