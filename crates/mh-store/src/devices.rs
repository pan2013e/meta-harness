use crate::{Store, StoreError};
use rusqlite::params;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct DeviceLogin {
    pub id: String,
    #[serde(skip)]
    pub authority: String,
    pub browser: String,
    pub os: String,
    pub location: Option<String>,
    pub created_at: u64,
    pub last_seen_at: u64,
    pub expires_at: u64,
    pub remembered: bool,
}

impl Store {
    pub fn restore_device_logins(
        &self,
        scope: &str,
        now: u64,
    ) -> Result<Vec<(String, DeviceLogin)>, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "DELETE FROM remembered_devices WHERE expires_at <= ?1 OR pairing_scope != ?2",
            params![now, scope],
        )?;
        let mut stmt = conn.prepare("SELECT token_hash, device_id, authority, browser, os, location, created_at, last_seen_at, expires_at FROM remembered_devices")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                DeviceLogin {
                    id: row.get(1)?,
                    authority: row.get(2)?,
                    browser: row.get(3)?,
                    os: row.get(4)?,
                    location: row.get(5)?,
                    created_at: row.get(6)?,
                    last_seen_at: row.get(7)?,
                    expires_at: row.get(8)?,
                    remembered: true,
                },
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn remember_device(
        &self,
        token_hash: &str,
        scope: &str,
        login: &DeviceLogin,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "DELETE FROM remembered_devices WHERE expires_at <= ?1",
            [login.created_at],
        )?;
        conn.execute("INSERT INTO remembered_devices
            (token_hash, pairing_scope, device_id, authority, browser, os, location, created_at, last_seen_at, expires_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)", params![token_hash, scope, login.id, login.authority,
                login.browser, login.os, login.location, login.created_at, login.last_seen_at, login.expires_at])?;
        Ok(())
    }

    pub fn touch_device(&self, id: &str, now: u64) -> Result<(), StoreError> {
        self.conn()?.execute(
            "UPDATE remembered_devices SET last_seen_at = ?2 WHERE device_id = ?1",
            params![id, now],
        )?;
        Ok(())
    }

    pub fn forget_device(&self, id: &str) -> Result<(), StoreError> {
        self.conn()?
            .execute("DELETE FROM remembered_devices WHERE device_id = ?1", [id])?;
        Ok(())
    }
}
