use rusqlite::params;

use crate::{Store, StoreError};

pub struct RecordedVersion {
    pub sha: String,
    pub name: Option<String>,
    pub task: Option<String>,
    pub integrated: bool,
}

impl Store {
    pub fn record_session_version(
        &self,
        session: &str,
        sha: &str,
        chain_id: &str,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO session_versions(session_id, commit_sha, chain_id) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id, commit_sha) DO UPDATE SET
                 chain_id = COALESCE(session_versions.chain_id, excluded.chain_id)",
            params![session, sha, chain_id],
        )?;
        Ok(())
    }

    pub fn name_session_version(
        &self,
        session: &str,
        sha: &str,
        name: Option<&str>,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO session_versions(session_id, commit_sha, name) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id, commit_sha) DO UPDATE SET name = excluded.name",
            params![session, sha, name],
        )?;
        Ok(())
    }

    pub fn session_versions(&self, session: &str) -> Result<Vec<RecordedVersion>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT commit_sha, name, (SELECT SUBSTR(m.content, 1, 200) FROM messages m
                 WHERE m.session_id = v.session_id AND m.chain_id = v.chain_id
                       AND m.sender_kind = 'user' ORDER BY m.seq LIMIT 1), chain_id IS NOT NULL
             FROM session_versions v WHERE session_id = ?1",
        )?;
        Ok(stmt
            .query_map([session], |row| {
                Ok(RecordedVersion {
                    sha: row.get(0)?,
                    name: row.get(1)?,
                    task: row.get(2)?,
                    integrated: row.get(3)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }
}
