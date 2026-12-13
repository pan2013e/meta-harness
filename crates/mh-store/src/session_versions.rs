use rusqlite::{OptionalExtension, Row, params};

use crate::{Store, StoreError, now_millis};

const VERSION_COLUMNS: &str = "v.commit_sha, v.name, (SELECT SUBSTR(m.content, 1, 200) FROM messages m
    WHERE m.session_id = v.session_id AND m.chain_id = v.chain_id
        AND m.sender_kind = 'user' ORDER BY m.seq LIMIT 1), v.integrated_at IS NOT NULL, v.previous_head";

pub struct RecordedVersion {
    pub sha: String,
    pub name: Option<String>,
    pub task: Option<String>,
    pub integrated: bool,
    pub previous_head: Option<String>,
}

fn read_version(row: &Row<'_>) -> rusqlite::Result<RecordedVersion> {
    Ok(RecordedVersion {
        sha: row.get(0)?,
        name: row.get(1)?,
        task: row.get(2)?,
        integrated: row.get(3)?,
        previous_head: row.get(4)?,
    })
}

impl Store {
    pub fn record_session_version(
        &self,
        session: &str,
        sha: &str,
        previous_head: Option<&str>,
        chain_id: &str,
    ) -> Result<(), StoreError> {
        // A repeated tip with different starting revisions has no single
        // safe inverse. Keep the saved snapshot available for copying.
        self.conn()?.execute(
            "INSERT INTO session_versions(session_id, commit_sha, previous_head, chain_id, integrated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(session_id, commit_sha) DO UPDATE SET
                previous_head = CASE
                    WHEN session_versions.integrated_at IS NULL THEN excluded.previous_head
                    WHEN session_versions.previous_head = excluded.previous_head THEN excluded.previous_head
                END,
                chain_id = COALESCE(session_versions.chain_id, excluded.chain_id),
                integrated_at = COALESCE(session_versions.integrated_at, excluded.integrated_at)",
            params![session, sha, previous_head, chain_id, now_millis()],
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

    pub fn session_version(
        &self,
        session: &str,
        revision: &str,
    ) -> Result<Option<RecordedVersion>, StoreError> {
        Ok(self
            .conn()?
            .query_row(
                &format!(
                    "SELECT {VERSION_COLUMNS} FROM session_versions v
                      WHERE v.session_id = ?1 AND v.commit_sha = ?2"
                ),
                params![session, revision],
                read_version,
            )
            .optional()?)
    }

    pub fn session_versions(
        &self,
        session: &str,
        git_window: &[&str],
    ) -> Result<Vec<RecordedVersion>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "WITH recent AS (
                SELECT commit_sha FROM session_versions WHERE session_id = ?1
                    AND integrated_at IS NOT NULL ORDER BY integrated_at DESC, rowid DESC LIMIT 100
             ), visible AS (
                SELECT commit_sha FROM recent
                UNION SELECT commit_sha FROM session_versions WHERE session_id = ?1 AND name IS NOT NULL
                UNION SELECT value FROM json_each(?2)
             )
             SELECT {VERSION_COLUMNS} FROM visible
                 JOIN session_versions v ON v.session_id = ?1 AND v.commit_sha = visible.commit_sha"
        ))?;
        Ok(stmt
            .query_map(
                params![session, serde_json::to_string(git_window)?],
                read_version,
            )?
            .collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_bounds_records_but_keeps_named_versions_and_the_git_window() {
        let store = Store::open_in_memory().unwrap();
        store
            .conn()
            .unwrap()
            .execute_batch(
                "INSERT INTO sessions(id,title,created_at,updated_at) VALUES ('chat','Chat',1,2);",
            )
            .unwrap();
        for index in 1..=125 {
            store
                .record_session_version(
                    "chat",
                    &format!("{index:040x}"),
                    Some(&format!("{:040x}", index - 1)),
                    "task",
                )
                .unwrap();
        }
        let oldest = format!("{:040x}", 1);
        let named = format!("{:040x}", 2);
        let from_window = format!("{:040x}", 3);
        store
            .name_session_version("chat", &named, Some("Keep"))
            .unwrap();

        let visible = store.session_versions("chat", &[&from_window]).unwrap();
        assert_eq!(visible.len(), 102);
        assert!(
            visible
                .iter()
                .any(|version| version.sha == named && version.name.as_deref() == Some("Keep"))
        );
        assert!(visible.iter().any(|version| version.sha == from_window));
        assert!(!visible.iter().any(|version| version.sha == oldest));
        let direct = store.session_version("chat", &oldest).unwrap().unwrap();
        assert_eq!(direct.previous_head, Some(format!("{:040x}", 0)));
        assert!(
            store
                .session_version("another-chat", &oldest)
                .unwrap()
                .is_none()
        );
    }
}
