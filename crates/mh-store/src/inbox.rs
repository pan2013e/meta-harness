use std::collections::HashMap;

use rusqlite::params;

use crate::{Store, StoreError};

pub enum InboxMark {
    Read,
    Snooze(Option<i64>),
}

impl Store {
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
