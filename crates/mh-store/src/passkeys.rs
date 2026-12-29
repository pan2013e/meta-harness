use crate::{Store, StoreError};
use serde::Serialize;

#[derive(Serialize)]
pub struct PasskeySummary {
    id: String,
    label: Option<String>,
    created_at: Option<i64>,
    last_used_at: Option<i64>,
}

impl Store {
    pub fn passkeys(&self, origin: &str) -> Result<Vec<String>, StoreError> {
        let conn = self.conn()?;
        let mut query =
            conn.prepare("SELECT credential FROM passkeys WHERE origin = ? AND inactive=0")?;
        Ok(query
            .query_map([origin], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    pub fn passkey_summaries(&self, origin: &str) -> Result<Vec<PasskeySummary>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT lower(hex(p.credential_id)), m.label, m.created_at, m.last_used_at
            FROM passkeys p LEFT JOIN passkey_metadata m USING (origin, credential_id)
            WHERE p.origin = ? AND p.inactive=0 ORDER BY m.created_at DESC, p.credential_id",
        )?;
        Ok(query
            .query_map([origin], |row| {
                Ok(PasskeySummary {
                    id: row.get(0)?,
                    label: row.get(1)?,
                    created_at: row.get(2)?,
                    last_used_at: row.get(3)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn remove_passkey(&self, origin: &str, id: &[u8]) -> Result<bool, StoreError> {
        Ok(self.conn()?.execute(
            "DELETE FROM passkeys WHERE origin = ? AND credential_id = ? AND inactive=0",
            rusqlite::params![origin, id],
        )? == 1)
    }

    pub fn register_passkey(
        &self,
        origin: &str,
        id: &[u8],
        credential: &str,
        label: Option<&str>,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        Self::insert_passkey(&tx, origin, id, credential, label)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn insert_passkey(
        tx: &rusqlite::Transaction<'_>,
        origin: &str,
        id: &[u8],
        credential: &str,
        label: Option<&str>,
    ) -> Result<(), StoreError> {
        let inserted = tx.execute(
            "INSERT INTO passkeys (origin, credential_id, credential)
             SELECT ?1, ?2, ?3 WHERE (SELECT count(*) FROM passkeys WHERE origin = ?1 AND inactive=0) < 32",
            rusqlite::params![origin, id, credential],
        )?;
        if inserted == 0 {
            return Err(StoreError::Conflict("Passkey limit reached".into()));
        }
        tx.execute("INSERT INTO passkey_metadata(origin, credential_id, label, created_at) VALUES(?1, ?2, ?3, unixepoch())",
            rusqlite::params![origin, id, label])?;
        Ok(())
    }

    pub fn update_passkey(
        &self,
        origin: &str,
        id: &[u8],
        previous: &str,
        credential: &str,
    ) -> Result<bool, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let matched = tx.execute("UPDATE passkeys SET credential = ?4 WHERE origin = ?1 AND credential_id = ?2 AND credential = ?3 AND inactive=0",
            rusqlite::params![origin, id, previous, credential])? == 1;
        if matched {
            tx.execute("INSERT INTO passkey_metadata(origin, credential_id, last_used_at) VALUES(?1, ?2, unixepoch())
                ON CONFLICT(origin, credential_id) DO UPDATE SET last_used_at = excluded.last_used_at", rusqlite::params![origin, id])?;
        }
        tx.commit()?;
        Ok(matched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_credentials_remain_visible_and_removable_only_at_their_origin() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("fixture.sqlite");
        let conn = rusqlite::Connection::open(&file).unwrap();
        crate::migrations::apply_migrations_through(&conn, 12).unwrap();
        conn.execute_batch(
            "INSERT INTO passkeys VALUES('https://one.example',x'0102','legacy');
            INSERT INTO passkeys VALUES('https://two.example',x'0102','another');",
        )
        .unwrap();
        drop(conn);
        let store = Store::open(&file).unwrap();
        let keys = store.passkey_summaries("https://one.example").unwrap();
        assert_eq!(keys[0].id, "0102");
        assert!(keys[0].label.is_none() && keys[0].created_at.is_none());
        assert!(
            store
                .remove_passkey("https://one.example", &[1, 2])
                .unwrap()
        );
        assert_eq!(
            store.passkeys("https://two.example").unwrap(),
            vec!["another"]
        );
        assert!(
            !store
                .update_passkey("https://one.example", &[1, 2], "legacy", "updated")
                .unwrap()
        );
    }
}
