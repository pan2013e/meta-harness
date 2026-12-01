use crate::{Store, StoreError};

impl Store {
    pub fn passkeys(&self, origin: &str) -> Result<Vec<String>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare("SELECT credential FROM passkeys WHERE origin = ?")?;
        Ok(query
            .query_map([origin], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    pub fn register_passkey(
        &self,
        origin: &str,
        id: &[u8],
        credential: &str,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO passkeys VALUES (?1, ?2, ?3)",
            rusqlite::params![origin, id, credential],
        )?;
        Ok(())
    }

    pub fn update_passkey(
        &self,
        origin: &str,
        id: &[u8],
        previous: &str,
        credential: &str,
    ) -> Result<bool, StoreError> {
        Ok(self.conn()?.execute("UPDATE passkeys SET credential = ?4 WHERE origin = ?1 AND credential_id = ?2 AND credential = ?3",
            rusqlite::params![origin, id, previous, credential])? == 1)
    }
}
