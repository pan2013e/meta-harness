use std::collections::HashMap;

use crate::{Store, StoreError};

// Changing this predicate requires a migration that rebuilds the partial index.
pub(crate) const OPEN_RECOVERY: &str = "CASE WHEN json_valid(metadata_json) THEN
    json_extract(metadata_json, '$.forked_history') IS NOT 1 AND
    json_extract(metadata_json, '$.turn_recovery.state') IN ('paused','waiting','confirm','expired','handing_off') END";

impl Store {
    pub fn pending_turn_recovery(&self) -> Result<HashMap<String, (String, i64)>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT m.session_id, m.id, m.seq FROM messages m
             JOIN sessions s ON s.id = m.session_id
             WHERE {OPEN_RECOVERY} AND s.archived_at IS NULL
             ORDER BY m.session_id, m.seq"
        ))?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn due_turn_recovery(&self) -> Result<Vec<(String, String)>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT m.session_id, m.id FROM messages m
             JOIN sessions s ON s.id = m.session_id
             WHERE {OPEN_RECOVERY} AND s.archived_at IS NULL
             AND CASE WHEN json_valid(metadata_json) THEN
                 json_extract(metadata_json, '$.turn_recovery.state') IN ('waiting','handing_off')
                 OR json_extract(metadata_json, '$.turn_recovery.auto_handoff') = 1 END
             ORDER BY m.seq"
        ))?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }
}
