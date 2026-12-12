use std::collections::{HashMap, HashSet};

use mh_core::ChatMessage;

use rusqlite::params;

use crate::{Store, StoreError, messages::map_message_row};

pub(crate) const RECOVERY_CANDIDATE: &str =
    "kind = 'text' AND CASE WHEN json_valid(metadata_json) THEN
    json_extract(metadata_json, '$.forked_history') IS NOT 1 AND (
        json_extract(metadata_json, '$.error_reason') IN ('merge_unresolved', 'worker_branch')
        OR (json_extract(metadata_json, '$.error_reason') = 'network'
            AND json_type(metadata_json, '$.resume_private_git') = 'object')
    ) END";

pub(crate) const AWAITING_DISPATCH: &str =
    "kind = 'dispatch_card' AND CASE WHEN json_valid(metadata_json) THEN
    json_extract(metadata_json, '$.forked_history') IS NOT 1
    AND json_extract(metadata_json, '$.status') = 'awaiting_confirmation' END";

pub enum InboxMark {
    Read,
    Snooze(Option<i64>),
}

impl Store {
    pub fn inbox_recoveries(&self) -> Result<HashMap<String, (String, i64)>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT candidate.session_id, candidate.id, candidate.seq FROM messages candidate
             WHERE {RECOVERY_CANDIDATE}
               AND NOT EXISTS (
                   SELECT 1 FROM messages later WHERE later.session_id = candidate.session_id AND later.seq > candidate.seq
                   AND (later.sender_kind = 'user' OR CASE WHEN json_valid(later.metadata_json) THEN
                       json_extract(later.metadata_json, '$.resumed_turn_id') = candidate.turn_id
                       OR (later.sender_id = candidate.sender_id AND json_extract(later.metadata_json, '$.turn_complete') = 1
                           AND json_extract(later.metadata_json, '$.error') IS NOT 1
                           AND json_extract(later.metadata_json, '$.cancelled') IS NOT 1) END)
               )
             ORDER BY candidate.session_id, candidate.seq DESC",
        ))?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
        let mut recoveries = HashMap::new();
        for row in rows {
            let (session_id, target) = row?;
            recoveries.entry(session_id).or_insert(target);
        }
        Ok(recoveries)
    }

    pub fn inbox_dispatch_sessions(&self) -> Result<HashSet<String>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT DISTINCT session_id FROM messages WHERE {AWAITING_DISPATCH}",
        ))?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn inbox_recent_results(&self, since: i64) -> Result<HashMap<String, i64>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT session_id, MAX(finished_at) FROM turn_trajectories
             WHERE status = 'completed' AND finished_at >= ?1 GROUP BY session_id",
        )?;
        let rows = stmt.query_map([since], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn inbox_cards(
        &self,
        session: &str,
        permission_ids: &[&str],
    ) -> Result<Vec<ChatMessage>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT seq, id, session_id, chain_id, parent_msg_id, sender_kind,
                    sender_id, recipients_json, kind, content, turn_id, metadata_json, created_at
             FROM messages WHERE session_id = ?1 AND kind IN ('permission_card', 'user_question', 'dispatch_card')
             AND CASE WHEN json_valid(metadata_json) THEN
                 json_extract(metadata_json, '$.forked_history') IS NOT 1 AND (
                     (kind = 'permission_card' AND json_extract(metadata_json, '$.request_id') IN (SELECT value FROM json_each(?2)))
                     OR (kind = 'user_question' AND json_extract(metadata_json, '$.question_state') = 'pending')
                     OR (kind = 'dispatch_card' AND json_extract(metadata_json, '$.status') = 'awaiting_confirmation')
                 ) END",
        )?;
        let permissions = serde_json::to_string(permission_ids)?;
        let rows = stmt.query_map(params![session, permissions], map_message_row)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn inbox_request_is_snoozed(
        &self,
        session: &str,
        request: &str,
        now: i64,
    ) -> Result<bool, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM inbox_marks
             WHERE session_id = ?1 AND request_id = ?2 AND snoozed_until > ?3)",
            params![session, request, now],
            |row| row.get(0),
        )?)
    }

    pub fn inbox_marks(
        &self,
        session: &str,
    ) -> Result<HashMap<String, (bool, Option<i64>)>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT request_id, read, snoozed_until FROM inbox_marks WHERE session_id = ?1",
        )?;
        let rows = stmt.query_map([session], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?)))
        })?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn mark_inbox_request(
        &self,
        session: &str,
        request: &str,
        update: InboxMark,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        match update {
            InboxMark::Read => conn.execute(
                "INSERT INTO inbox_marks (session_id, request_id, read) VALUES (?1, ?2, 1)
                 ON CONFLICT(session_id, request_id) DO UPDATE SET read = 1",
                params![session, request],
            )?,
            InboxMark::Snooze(until) => conn.execute(
                "INSERT INTO inbox_marks (session_id, request_id, snoozed_until) VALUES (?1, ?2, ?3)
                 ON CONFLICT(session_id, request_id) DO UPDATE SET snoozed_until = excluded.snoozed_until",
                params![session, request, until],
            )?,
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_filters_and_indexes_recovery_dispatches_and_recent_results() {
        let store = Store::open_in_memory().unwrap();
        store.conn().unwrap().execute_batch(
            "INSERT INTO sessions(id,title,created_at,updated_at) VALUES
                ('active','Active',1,2),('old','Old',1,2),('failed','Failed',1,2);
             INSERT INTO messages(id,session_id,chain_id,sender_kind,sender_id,kind,content,metadata_json,created_at) VALUES
                ('malformed','active','chain','member','codex','text','bad','{',1),
                ('resolved','active','chain','member','codex','text','bad','{\"error_reason\":\"merge_unresolved\"}',2),
                ('new-task','active','chain','user','user','text','new task','{}',3),
                ('latest','active','chain','member','codex','text','bad','{\"error_reason\":\"worker_branch\"}',4),
                ('pending','active','chain','member','codex','dispatch_card','approval','{\"status\":\"awaiting_confirmation\"}',5),
                ('forked','old','chain','member','codex','dispatch_card','approval','{\"status\":\"awaiting_confirmation\",\"forked_history\":true}',5);
             INSERT INTO turn_trajectories(turn_id,session_id,member_handle,adapter_id,status,started_at,finished_at) VALUES
                ('t1','active','codex','codex','completed',1,50),
                ('t2','active','codex','codex','completed',1,60),
                ('t3','old','codex','codex','completed',1,5),
                ('t4','failed','codex','codex','failed',1,70);",
        ).unwrap();
        assert_eq!(
            store.inbox_dispatch_sessions().unwrap(),
            HashSet::from(["active".into()])
        );
        let recoveries = store.inbox_recoveries().unwrap();
        assert_eq!(recoveries.len(), 1);
        assert_eq!(recoveries["active"].0, "latest");
        assert_eq!(
            store.inbox_recent_results(10).unwrap(),
            HashMap::from([("active".into(), 60)])
        );
        let query =
            format!("EXPLAIN QUERY PLAN SELECT id FROM messages WHERE {RECOVERY_CANDIDATE}");
        let conn = store.conn().unwrap();
        let plan: String = conn.query_row(&query, [], |row| row.get(3)).unwrap();
        assert!(plan.contains("idx_messages_inbox_recovery"), "{plan}");
    }
}
