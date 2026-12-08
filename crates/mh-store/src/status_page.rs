use mh_core::status_page::{MonitorConfig, StatusRevision};
use rusqlite::{OptionalExtension, params};

use crate::{Store, StoreError, now_millis};

impl Store {
    pub fn monitor_config(&self, id: &str) -> Result<Option<MonitorConfig>, StoreError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT config FROM session_monitors WHERE session_id = ?1",
            [id],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .map(|config| serde_json::from_str(&config).map_err(StoreError::from))
        .transpose()
    }

    pub fn set_monitor_config(&self, id: &str, config: &MonitorConfig) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO session_monitors (session_id, enabled, config) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET enabled = excluded.enabled, config = excluded.config",
            params![id, config.enabled, serde_json::to_string(config)?],
        )?;
        Ok(())
    }

    pub fn enabled_monitors(&self) -> Result<Vec<(String, MonitorConfig)>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT session_monitors.session_id, config FROM session_monitors
             JOIN sessions ON sessions.id = session_monitors.session_id
             WHERE enabled AND archived_at IS NULL AND side_chat_parent_id IS NULL",
        )?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?;
        rows.map(|row| {
            let (id, config) = row?;
            Ok((id, serde_json::from_str(&config)?))
        })
        .collect()
    }

    pub fn status_revisions(&self, id: &str) -> Result<Vec<StatusRevision>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare("SELECT manifest FROM status_page_revisions WHERE session_id = ?1 ORDER BY revision DESC")?;
        let rows = query.query_map([id], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    pub fn status_revision(
        &self,
        id: &str,
        number: Option<u64>,
    ) -> Result<Option<StatusRevision>, StoreError> {
        let conn = self.conn()?;
        let row = conn.query_row(
            "SELECT manifest FROM status_page_revisions WHERE session_id = ?1 AND (?2 IS NULL OR revision = ?2)
             ORDER BY revision DESC LIMIT 1",
            params![id, number],
            |row| row.get::<_, String>(0),
        ).optional()?;
        row.map(|manifest| Ok(serde_json::from_str(&manifest)?))
            .transpose()
    }

    pub fn append_status_revision(
        &self,
        id: &str,
        revision: &StatusRevision,
    ) -> Result<Vec<u64>, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO status_page_revisions VALUES (?1, ?2, ?3, ?4)",
            params![
                id,
                revision.revision,
                revision.bytes,
                serde_json::to_string(revision)?
            ],
        )?;
        let expired = {
            let mut query = tx.prepare(
                "DELETE FROM status_page_revisions WHERE session_id = ?1 AND revision <= ?2 RETURNING revision",
            )?;
            let rows = query
                .query_map(params![id, revision.revision.saturating_sub(50)], |row| {
                    row.get(0)
                })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        tx.commit()?;
        Ok(expired)
    }

    pub fn status_page_bytes(&self) -> Result<u64, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT COALESCE(SUM(bytes), 0) FROM status_page_revisions",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn register_status_alert(&self, id: &str, key: &str) -> Result<bool, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO status_page_alert_keys VALUES (?1, ?2, ?3)",
            params![id, key, now_millis()],
        )? > 0;
        tx.execute(
            "DELETE FROM status_page_alert_keys WHERE session_id = ?1 AND rowid IN (
                SELECT rowid FROM status_page_alert_keys WHERE session_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT -1 OFFSET 512
             )", [id],
        )?;
        tx.commit()?;
        Ok(inserted)
    }
}
