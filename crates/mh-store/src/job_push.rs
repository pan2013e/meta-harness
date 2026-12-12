use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::{Store, StoreError};

pub struct JobPushDevice {
    pub login_id: String,
    pub authority: String,
    pub data: String,
}

impl Store {
    pub fn job_push_key(&self, generate: impl FnOnce() -> String) -> Result<String, StoreError> {
        let conn = self.conn()?;
        if let Some(key) = conn
            .query_row(
                "SELECT value FROM job_push_key WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .optional()?
        {
            return Ok(key);
        }
        let key = generate();
        conn.execute(
            "INSERT OR IGNORE INTO job_push_key (singleton, value) VALUES (1, ?1)",
            [&key],
        )?;
        Ok(conn.query_row(
            "SELECT value FROM job_push_key WHERE singleton = 1",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn save_job_push_device(
        &self,
        id: &str,
        authority: &str,
        expires: u64,
        data: &str,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO job_push_devices (login_id, authority, expires, settings_json) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(login_id) DO UPDATE SET authority = excluded.authority, expires = excluded.expires,
             settings_json = CASE WHEN json_type(excluded.settings_json, '$.chat') IS NULL
                 AND json_type(job_push_devices.settings_json, '$.chat') IS NOT NULL
                 THEN json_set(excluded.settings_json, '$.chat', json_extract(job_push_devices.settings_json, '$.chat'))
                 ELSE excluded.settings_json END", params![id, authority, expires, data])?;
        Ok(())
    }

    pub fn job_push_device(&self, id: &str, now: u64) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT settings_json FROM job_push_devices WHERE login_id = ?1 AND expires > ?2",
                params![id, now],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn job_push_devices(&self, now: u64) -> Result<Vec<JobPushDevice>, StoreError> {
        let conn = self.conn()?;
        let mut rows = conn.prepare(
            "SELECT login_id, authority, settings_json FROM job_push_devices WHERE expires > ?1 ORDER BY login_id")?;
        Ok(rows
            .query_map([now], |row| {
                Ok(JobPushDevice {
                    login_id: row.get(0)?,
                    authority: row.get(1)?,
                    data: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn delete_job_push_device(&self, id: &str) -> Result<(), StoreError> {
        self.conn()?
            .execute("DELETE FROM job_push_devices WHERE login_id = ?1", [id])?;
        Ok(())
    }

    pub fn delete_job_push_device_if_current(
        &self,
        id: &str,
        expected: &str,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "DELETE FROM job_push_devices WHERE login_id = ?1 AND settings_json = ?2",
            params![id, expected],
        )?;
        Ok(())
    }

    pub fn expire_job_push_devices(&self, now: u64) -> Result<(), StoreError> {
        self.conn()?
            .execute("DELETE FROM job_push_devices WHERE expires <= ?1", [now])?;
        Ok(())
    }
    pub fn snooze_job_push(
        &self,
        login: &str,
        due_at: u64,
        message: &str,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO job_push_snoozes (login_id, due_at, message_json) VALUES (?1, ?2, ?3)
             ON CONFLICT(login_id, message_json) DO UPDATE SET due_at = excluded.due_at",
            params![login, due_at, message],
        )?;
        Ok(())
    }

    pub fn due_job_push(&self, now: u64) -> Result<Vec<(String, String)>, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reminders = {
            let mut query = tx.prepare(
                "SELECT login_id, message_json FROM job_push_snoozes WHERE due_at <= ?1 LIMIT 100",
            )?;
            query
                .query_map([now], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<Vec<(String, String)>, _>>()?
        };
        for (login, message) in &reminders {
            tx.execute(
                "DELETE FROM job_push_snoozes WHERE login_id = ?1 AND message_json = ?2",
                params![login, message],
            )?;
        }
        tx.commit()?;
        Ok(reminders)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_and_revocation_also_discard_snoozed_notifications() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.job_push_key(|| "first".into()).unwrap(), "first");
        assert_eq!(
            store
                .job_push_key(|| panic!("the key should be persisted"))
                .unwrap(),
            "first"
        );
        store
            .save_job_push_device("login", "example.test", 500, "{}")
            .unwrap();
        store.snooze_job_push("login", 400, "held").unwrap();
        assert!(store.due_job_push(399).unwrap().is_empty());
        store.delete_job_push_device("login").unwrap();
        assert!(store.due_job_push(400).unwrap().is_empty());

        store
            .save_job_push_device("next", "example.test", 500, "{}")
            .unwrap();
        store.snooze_job_push("next", 501, "expired").unwrap();
        store.expire_job_push_devices(500).unwrap();
        assert!(store.due_job_push(501).unwrap().is_empty());
    }
}
