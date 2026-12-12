use rusqlite::{OptionalExtension, params};

use crate::{Store, StoreError};

pub struct ChatPushNotice {
    pub id: String,
    pub login_id: String,
    pub data: String,
}

impl Store {
    pub fn update_chat_push_settings(
        &self,
        login: &str,
        now: u64,
        settings: &str,
    ) -> Result<bool, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let updated = tx.execute(
            "UPDATE job_push_devices SET settings_json = json_set(settings_json, '$.chat', json(?3))
             WHERE login_id = ?1 AND expires > ?2", params![login, now, settings],
        )? != 0;
        if updated && settings == "null" {
            tx.execute(
                "UPDATE chat_push_notices SET due_at = NULL WHERE login_id = ?1",
                [login],
            )?;
        }
        tx.commit()?;
        Ok(updated)
    }

    pub fn reserve_chat_push(
        &self,
        id: &str,
        login: &str,
        key: &str,
        data: &str,
        now: u64,
        deferred: bool,
    ) -> Result<bool, StoreError> {
        Ok(self.conn()?.execute(
            "INSERT OR IGNORE INTO chat_push_notices(id, login_id, event_key, target_json, created_at, due_at)
             SELECT ?1, login_id, ?3, ?4, ?5, ?6 FROM job_push_devices WHERE login_id = ?2 AND expires > ?5",
            params![id, login, key, data, now, deferred.then_some(now)],
        )? != 0)
    }

    pub fn chat_push_target(&self, id: &str, login: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT target_json FROM chat_push_notices WHERE id = ?1 AND login_id = ?2",
                params![id, login],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn due_chat_push(&self, login: &str, now: u64) -> Result<Vec<ChatPushNotice>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, login_id, target_json FROM chat_push_notices
             WHERE login_id = ?1 AND due_at <= ?2 ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![login, now], |row| {
            Ok(ChatPushNotice {
                id: row.get(0)?,
                login_id: row.get(1)?,
                data: row.get(2)?,
            })
        })?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn clear_due_chat_push(&self, login: &str, now: u64) -> Result<bool, StoreError> {
        Ok(self.conn()?.execute(
            "UPDATE chat_push_notices SET due_at = NULL WHERE login_id = ?1 AND due_at <= ?2",
            params![login, now],
        )? != 0)
    }

    pub fn snooze_chat_push(
        &self,
        id: &str,
        login: &str,
        session: &str,
        target: &str,
        until: u64,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        if tx.execute(
            "UPDATE chat_push_notices SET due_at = ?3 WHERE id = ?1 AND login_id = ?2",
            params![id, login, until],
        )? == 0
        {
            return Err(StoreError::NotFound("Mobile alert".into()));
        }
        tx.execute(
            "INSERT INTO inbox_marks (session_id, request_id, snoozed_until) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id, request_id) DO UPDATE SET snoozed_until = MAX(COALESCE(snoozed_until, 0), excluded.snoozed_until)",
            params![session, target, until.saturating_mul(1000)],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn prune_chat_push(&self, before: u64) -> Result<(), StoreError> {
        self.conn()?.execute(
            "DELETE FROM chat_push_notices WHERE created_at < ?1",
            [before],
        )?;
        Ok(())
    }

    pub fn is_scheduled_review_chat(&self, session: &str) -> Result<bool, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM scheduled_job_runs r JOIN scheduled_jobs j ON j.id = r.job_id
             WHERE r.session_id = ?1 AND CASE WHEN json_valid(COALESCE(r.manual_settings_json, j.settings_json))
             THEN json_extract(COALESCE(r.manual_settings_json, j.settings_json), '$.target.kind') IS NOT 'follow_up' END)",
            [session], |row| row.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn chat_delivery_deduplicates_per_device_and_keeps_job_preferences() {
        let store = Store::open_in_memory().unwrap();
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO sessions(id,title,created_at,updated_at) VALUES ('chat','Chat',1,2)",
                [],
            )
            .unwrap();
        let jobs = json!({"events":["needs_approval"],"subscription":{}});
        for login in ["phone", "tablet"] {
            store
                .save_job_push_device(login, "example.test", 10_000, &jobs.to_string())
                .unwrap();
        }
        let preferences = json!({"blockers":true,"failures":true,"reviews":false,"replies":false,"quiet_hours":null});
        assert!(
            store
                .update_chat_push_settings("phone", 100, &preferences.to_string())
                .unwrap()
        );
        store
            .save_job_push_device("phone", "example.test", 10_000, &jobs.to_string())
            .unwrap();
        let settings: Value =
            serde_json::from_str(&store.job_push_device("phone", 100).unwrap().unwrap()).unwrap();
        assert_eq!(settings["events"], jobs["events"]);
        assert_eq!(settings["chat"], preferences);

        assert!(
            store
                .reserve_chat_push("notice", "phone", "chat:request", "private", 100, true)
                .unwrap()
        );
        assert!(
            !store
                .reserve_chat_push("duplicate", "phone", "chat:request", "private", 101, false)
                .unwrap()
        );
        assert!(
            store
                .reserve_chat_push(
                    "tablet-notice",
                    "tablet",
                    "chat:request",
                    "private",
                    101,
                    true
                )
                .unwrap()
        );
        assert!(
            store
                .chat_push_target("notice", "tablet")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .chat_push_target("notice", "phone")
                .unwrap()
                .as_deref(),
            Some("private")
        );
        store
            .snooze_chat_push("tablet-notice", "tablet", "chat", "request", 400)
            .unwrap();
        assert!(
            store
                .inbox_request_is_snoozed("chat", "request", 399_999)
                .unwrap()
        );
        assert!(store.due_chat_push("tablet", 399).unwrap().is_empty());
        assert_eq!(store.due_chat_push("phone", 399).unwrap().len(), 1);
        store.clear_due_chat_push("phone", 399).unwrap();
        assert!(store.due_chat_push("phone", 400).unwrap().is_empty());
        store.delete_job_push_device("tablet").unwrap();
        assert!(
            store
                .chat_push_target("tablet-notice", "tablet")
                .unwrap()
                .is_none()
        );
    }
}
