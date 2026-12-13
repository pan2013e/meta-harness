use std::collections::{HashMap, HashSet};

use mh_core::ChatMessage;

use rusqlite::params;

use crate::{Store, StoreError, messages::map_message_row};

// Migration 47 embeds these predicates in partial indexes. Predicate changes
// require a new migration that rebuilds the corresponding index.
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
    pub fn inbox_recent_review_sessions(&self, since: i64) -> Result<HashSet<String>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT session_id FROM turn_trajectories WHERE status = 'completed' AND finished_at >= ?1",
        )?;
        let rows = stmt.query_map([since], |row| row.get(0))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }
    pub fn inbox_message_positions(&self, session: &str) -> Result<(i64, i64), StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT COALESCE(MAX(seq), 0), COALESCE((SELECT seen_seq FROM inbox_progress WHERE session_id = ?1), 0)
             FROM messages WHERE session_id = ?1",
            [session], |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    pub fn inbox_recoveries(&self) -> Result<HashMap<String, (String, i64)>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT candidate.session_id, candidate.id, candidate.seq FROM messages candidate
             WHERE {RECOVERY_CANDIDATE}
               AND NOT EXISTS (SELECT 1 FROM inbox_dismissed_follow_ups dismissed
                   WHERE dismissed.session_id = candidate.session_id AND dismissed.follow_up = candidate.id)
               AND NOT EXISTS (
                   SELECT 1 FROM messages later WHERE later.session_id = candidate.session_id AND later.seq > candidate.seq
                   AND later.sender_id = 'git-broker' AND later.kind = 'merge_notice'
                   AND CASE WHEN json_valid(later.metadata_json) THEN
                       json_extract(later.metadata_json, '$.resolved_recovery_turn') = candidate.turn_id
                       OR (json_extract(later.metadata_json, '$.resumed_turn_id') = candidate.turn_id
                           AND json_type(later.metadata_json, '$.recovered_git_commit') = 'text')
                       OR json_extract(later.metadata_json, '$.integrated_source_commit') = COALESCE(
                           json_extract(candidate.metadata_json, '$.executor_conflict_resolution.member_commit'),
                           json_extract(candidate.metadata_json, '$.conflict_resolution.member_commit')) END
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
            "SELECT turn.session_id, MAX(turn.finished_at) FROM turn_trajectories turn
             LEFT JOIN inbox_progress progress ON progress.session_id = turn.session_id
             WHERE turn.status = 'completed' AND turn.finished_at >= ?1
               AND (progress.seen_seq IS NULL OR EXISTS (
                   SELECT 1 FROM messages message
                   WHERE message.session_id = turn.session_id AND message.seq > progress.seen_seq
                     AND message.turn_id = turn.turn_id AND message.kind = 'text'
                     AND CASE WHEN json_valid(message.metadata_json) THEN
                         json_extract(message.metadata_json, '$.turn_complete') = 1 END
               )) GROUP BY turn.session_id",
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
    fn read_position_stops_before_an_unfinished_reply() {
        let store = Store::open_in_memory().unwrap();
        store.conn().unwrap().execute_batch(
            "INSERT INTO sessions(id,title,created_at,updated_at) VALUES ('chat','Chat',1,2);
             INSERT INTO turn_trajectories(turn_id,session_id,member_handle,adapter_id,status,started_at)
                 VALUES ('turn','chat','codex','codex','running',1);
             INSERT INTO messages(seq,id,session_id,chain_id,sender_kind,sender_id,kind,content,turn_id,metadata_json,created_at) VALUES
                 (5,'partial','chat','chain','member','codex','text','working','turn','{\"streaming\":true}',2),
                 (6,'later','chat','chain','user','user','text','next',NULL,'{}',3);",
        ).unwrap();
        assert_eq!(store.mark_inbox_seen("chat", 6).unwrap(), 4);
        assert_eq!(store.inbox_message_positions("chat").unwrap(), (6, 4));
        store.conn().unwrap().execute_batch(
            "UPDATE turn_trajectories SET status = 'completed' WHERE turn_id = 'turn';
             UPDATE messages SET metadata_json = '{\"turn_complete\":true}', content = 'completed' WHERE id = 'partial';",
        ).unwrap();
        let recap = store.inbox_recap_messages("chat", 4, None).unwrap();
        assert_eq!(recap[0].content, "completed");
        assert_eq!(store.mark_inbox_seen("chat", 6).unwrap(), 6);
    }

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
        assert_eq!(
            store.inbox_recent_review_sessions(10).unwrap(),
            HashSet::from(["active".into()])
        );
        let query =
            format!("EXPLAIN QUERY PLAN SELECT id FROM messages WHERE {RECOVERY_CANDIDATE}");
        let conn = store.conn().unwrap();
        let plan: String = conn.query_row(&query, [], |row| row.get(3)).unwrap();
        assert!(plan.contains("idx_messages_inbox_recovery"), "{plan}");
    }
}

#[derive(Debug, Default, Clone)]
pub struct InboxProgress {
    pub seen_seq: i64,
    pub reviewed_base: Option<String>,
    pub reviewed_head: Option<String>,
    pub applied_as_patch: bool,
}

impl Store {
    pub fn inbox_progress(&self, session: &str) -> Result<InboxProgress, StoreError> {
        use rusqlite::OptionalExtension;
        Ok(self.conn()?.query_row(
            "SELECT seen_seq, reviewed_base, reviewed_head, applied_as_patch FROM inbox_progress WHERE session_id = ?1",
            [session],
            |row| Ok(InboxProgress { seen_seq: row.get(0)?, reviewed_base: row.get(1)?, reviewed_head: row.get(2)?, applied_as_patch: row.get(3)? }),
        ).optional()?.unwrap_or_default())
    }

    pub fn mark_inbox_seen(&self, session: &str, seq: i64) -> Result<i64, StoreError> {
        // Streaming rows keep their chat sequence when finalized. Hold the cursor
        // below any unfinished reply so its eventual outcome can appear in a recap.
        Ok(self.conn()?.query_row(
            "INSERT INTO inbox_progress(session_id, seen_seq)
             VALUES (?1, MIN(MAX(?2, 0), (SELECT COALESCE(MAX(seq), 0) FROM messages WHERE session_id = ?1),
                 COALESCE((SELECT MIN(message.seq) - 1 FROM turn_trajectories turn
                     JOIN messages message ON message.session_id = turn.session_id AND message.turn_id = turn.turn_id
                     WHERE turn.session_id = ?1 AND turn.status = 'running'
                       AND CASE WHEN json_valid(message.metadata_json) THEN
                           json_extract(message.metadata_json, '$.streaming') = 1 END), ?2)))
             ON CONFLICT(session_id) DO UPDATE SET seen_seq = MAX(seen_seq, excluded.seen_seq)
             RETURNING seen_seq",
            params![session, seq], |row| row.get(0),
        )?)
    }

    pub fn record_inbox_review(
        &self,
        session: &str,
        base: &str,
        head: &str,
        applied_as_patch: bool,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO inbox_progress(session_id, reviewed_base, reviewed_head, applied_as_patch) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(session_id) DO UPDATE SET reviewed_base = excluded.reviewed_base, reviewed_head = excluded.reviewed_head,
                 applied_as_patch = excluded.applied_as_patch",
            params![session, base, head, applied_as_patch],
        )?;
        Ok(())
    }

    pub fn inbox_recap_messages(
        &self,
        session: &str,
        since: i64,
        before: Option<i64>,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT seq, id, session_id, chain_id, parent_msg_id, sender_kind, sender_id,
                    recipients_json, kind, content, turn_id, metadata_json, created_at
             FROM messages WHERE session_id = ?1 AND seq > ?2 AND seq < ?3
             AND (kind = 'merge_notice' OR (kind = 'text' AND sender_kind IN ('member', 'orchestrator')
                 AND content <> '' AND CASE WHEN json_valid(metadata_json)
                     THEN json_extract(metadata_json, '$.turn_complete') = 1 END))
             ORDER BY seq DESC LIMIT 25",
        )?;
        let rows = stmt.query_map(
            params![session, since, before.unwrap_or(i64::MAX)],
            map_message_row,
        )?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn dismiss_inbox_follow_up(&self, session: &str, key: &str) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT OR IGNORE INTO inbox_dismissed_follow_ups(session_id, follow_up) VALUES (?1, ?2)",
            params![session, key],
        )?;
        Ok(())
    }

    pub fn inbox_follow_up_dismissed(&self, session: &str, key: &str) -> Result<bool, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM inbox_dismissed_follow_ups WHERE session_id = ?1 AND follow_up = ?2)",
            params![session, key], |row| row.get(0))?)
    }
}
