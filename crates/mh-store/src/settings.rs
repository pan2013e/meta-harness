use mh_core::{
    AdapterModelPref, BackgroundTaskSettings, GlobalPersona, NotificationPreferences, SessionMember,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{AdapterQuotaPref, Store, StoreError, memory};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct AppPreferences {
    pub global_personas: Vec<GlobalPersona>,
    pub adapter_defaults: Vec<AdapterModelPref>,
    pub quota_preferences: Vec<AdapterQuotaPref>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications: Option<NotificationPreferences>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_tasks: Option<BackgroundTaskSettings>,
}

impl Store {
    pub fn default_session_hops(&self) -> Result<Option<u32>, StoreError> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT value FROM default_session_hops WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_default_session_hops(&self, value: u32) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO default_session_hops VALUES (1, ?1)
             ON CONFLICT(singleton) DO UPDATE SET value = excluded.value",
            [value],
        )?;
        Ok(())
    }

    pub fn background_task_settings(&self) -> Result<Option<BackgroundTaskSettings>, StoreError> {
        let conn = self.conn()?;
        read_background_tasks(&conn)
    }

    pub fn set_background_task_settings(
        &self,
        settings: &BackgroundTaskSettings,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        write_background_tasks(&conn, settings)
    }
    pub fn notification_preferences(&self) -> Result<NotificationPreferences, StoreError> {
        let conn = self.conn()?;
        Ok(read_notifications(&conn)?.unwrap_or_default())
    }

    pub fn set_notification_preferences(
        &self,
        prefs: NotificationPreferences,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        write_notifications(&conn, prefs)
    }

    pub fn list_global_personas(&self) -> Result<Vec<GlobalPersona>, StoreError> {
        let conn = self.conn()?;
        list_personas(&conn)
    }

    pub fn save_global_persona(&self, persona: &GlobalPersona) -> Result<(), StoreError> {
        let conn = self.conn()?;
        write_persona(&conn, persona)
    }

    pub fn delete_global_persona(&self, handle: &str) -> Result<(), StoreError> {
        self.conn()?
            .execute("DELETE FROM global_personas WHERE handle = ?1", [handle])?;
        Ok(())
    }

    pub fn add_global_persona_to_session(
        &self,
        session_id: &str,
        handle: &str,
        adapter_id: &str,
    ) -> Result<SessionMember, StoreError> {
        let changed = self.conn()?.execute(
            "INSERT INTO session_members (session_id, handle, adapter_id, display_name, role,
                                          persona_prompt, active_model, active_effort, read_only,
                                          writable_paths_json, read_only_paths_json)
             SELECT s.id, p.handle, p.adapter_id, p.display_name, 'executor',
                    p.persona_prompt, p.active_model, p.active_effort, p.read_only,
                    p.writable_paths_json, p.read_only_paths_json
             FROM global_personas p CROSS JOIN sessions s
             WHERE p.handle = ?1 AND s.id = ?2 AND p.adapter_id = ?3 AND s.archived_at IS NULL
               AND s.side_chat_parent_id IS NULL
               AND NOT EXISTS (SELECT 1 FROM session_members
                   WHERE session_id = s.id AND handle = p.handle COLLATE NOCASE)",
            params![handle, session_id, adapter_id],
        )?;
        if changed == 0 {
            return Err(StoreError::Conflict(
                "The persona is already in this session, or the persona or session is unavailable."
                    .into(),
            ));
        }
        self.get_member(session_id, handle)
    }

    pub fn export_preferences(&self) -> Result<AppPreferences, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let prefs = AppPreferences {
            global_personas: list_personas(&tx)?,
            adapter_defaults: memory::list_model_prefs(&tx)?,
            quota_preferences: memory::list_quota_prefs(&tx)?,
            notifications: read_notifications(&tx)?,
            background_tasks: read_background_tasks(&tx)?,
        };
        tx.commit()?;
        Ok(prefs)
    }

    pub fn import_preferences(&self, prefs: &AppPreferences) -> Result<(), StoreError> {
        self.import_preferences_and_mark_configs(Some(prefs), &[])
    }

    pub fn harness_config_edited(&self, id: &str, path: &str) -> Result<bool, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM edited_harness_configs WHERE adapter_id = ?1 AND path = ?2)",
            params![id, path], |row| row.get(0),
        )?)
    }

    pub fn import_preferences_and_mark_configs(
        &self,
        prefs: Option<&AppPreferences>,
        files: &[(String, String)],
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        if let Some(prefs) = prefs {
            for persona in &prefs.global_personas {
                write_persona(&tx, persona)?;
            }
            for pref in &prefs.adapter_defaults {
                memory::write_model_pref(&tx, pref)?;
            }
            for pref in &prefs.quota_preferences {
                memory::write_quota_pref(&tx, pref)?;
            }
            if let Some(notifications) = prefs.notifications {
                write_notifications(&tx, notifications)?;
            }
            if let Some(settings) = &prefs.background_tasks {
                write_background_tasks(&tx, settings)?;
            }
        }
        for (id, path) in files {
            tx.execute(
                "INSERT OR IGNORE INTO edited_harness_configs VALUES (?1, ?2)",
                params![id, path],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn read_background_tasks(conn: &Connection) -> Result<Option<BackgroundTaskSettings>, StoreError> {
    let value: Option<String> = conn
        .query_row(
            "SELECT settings_json FROM background_task_settings WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.as_deref().map(serde_json::from_str).transpose()?)
}

fn write_background_tasks(
    conn: &Connection,
    settings: &BackgroundTaskSettings,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO background_task_settings VALUES (1, ?1)
        ON CONFLICT(singleton) DO UPDATE SET settings_json = excluded.settings_json",
        [serde_json::to_string(settings)?],
    )?;
    Ok(())
}

fn read_notifications(conn: &Connection) -> Result<Option<NotificationPreferences>, StoreError> {
    Ok(conn.query_row(
        "SELECT approval_requests, turn_completions, enabled FROM notification_preferences WHERE singleton = 1",
        [], |row| Ok(NotificationPreferences { approval_requests: row.get(0)?, turn_completions: row.get(1)?, enabled: row.get(2)? }),
    ).optional()?)
}

fn write_notifications(
    conn: &Connection,
    prefs: NotificationPreferences,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO notification_preferences (singleton, approval_requests, turn_completions, enabled) VALUES (1, ?1, ?2, ?3)
         ON CONFLICT(singleton) DO UPDATE SET approval_requests = excluded.approval_requests,
            turn_completions = excluded.turn_completions, enabled = excluded.enabled",
        params![prefs.approval_requests, prefs.turn_completions, prefs.enabled],
    )?;
    Ok(())
}

fn list_personas(conn: &Connection) -> Result<Vec<GlobalPersona>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT handle, adapter_id, display_name, persona_prompt, active_model, active_effort,
                read_only, writable_paths_json, read_only_paths_json
         FROM global_personas ORDER BY handle",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(GlobalPersona {
            handle: row.get(0)?,
            adapter_id: row.get(1)?,
            display_name: row.get(2)?,
            persona_prompt: row.get(3)?,
            active_model: row.get(4)?,
            active_effort: row.get(5)?,
            access: crate::read_access_scope(row, 6)?,
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

fn write_persona(conn: &Connection, persona: &GlobalPersona) -> Result<(), StoreError> {
    let access = persona
        .access
        .clone()
        .validate()
        .map_err(|error| StoreError::Conflict(error.to_string()))?;
    conn.execute(
        "INSERT INTO global_personas (handle, adapter_id, display_name, persona_prompt, active_model, active_effort,
                                      read_only, writable_paths_json, read_only_paths_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(handle) DO UPDATE SET adapter_id = excluded.adapter_id,
             display_name = excluded.display_name, persona_prompt = excluded.persona_prompt,
             active_model = excluded.active_model, active_effort = excluded.active_effort,
             read_only = excluded.read_only, writable_paths_json = excluded.writable_paths_json,
             read_only_paths_json = excluded.read_only_paths_json",
        params![persona.handle, persona.adapter_id, persona.display_name,
            persona.persona_prompt, persona.active_model, persona.active_effort, access.read_only,
            serde_json::to_string(&access.writable_paths)?, serde_json::to_string(&access.read_only_paths)?],
    )?;
    Ok(())
}

#[cfg(test)]
mod notification_tests {
    use super::*;

    #[test]
    fn older_notification_preferences_restore_with_saved_events_enabled() {
        let old: NotificationPreferences =
            serde_json::from_str(r#"{"approval_requests":true,"turn_completions":false}"#).unwrap();
        assert!(old.enabled);
        let store = Store::open_in_memory().unwrap();
        assert!(!store.notification_preferences().unwrap().enabled);
        store
            .set_notification_preferences(NotificationPreferences {
                enabled: false,
                ..old
            })
            .unwrap();
        let restored = store.notification_preferences().unwrap();
        assert!(!restored.enabled);
        assert!(restored.approval_requests);
        assert!(!restored.turn_completions);
    }
}
