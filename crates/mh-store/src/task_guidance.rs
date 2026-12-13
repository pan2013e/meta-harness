use mh_core::task::{GuidanceInput, GuidanceScope, TaskGuidance, TaskSettings};
use rusqlite::{OptionalExtension, params};

use crate::{Store, StoreError};

impl Store {
    pub fn chain_task_settings(
        &self,
        session: &str,
        chain: &str,
    ) -> Result<TaskSettings, StoreError> {
        let raw: Option<String> = self
            .conn()?
            .query_row(
                "SELECT CASE WHEN json_valid(metadata_json) THEN CASE WHEN json_type(metadata_json) = 'object' THEN metadata_json ELSE '{}' END ELSE '{}' END FROM messages
             WHERE session_id = ?1 AND chain_id = ?2 AND sender_kind = 'user'
             ORDER BY seq LIMIT 1",
                params![session, chain],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(|raw| serde_json::from_str(&raw).map_err(StoreError::from))
            .transpose()
            .map(|settings| settings.unwrap_or_default())
    }

    pub fn list_task_guidance(&self, session: &str) -> Result<Vec<TaskGuidance>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, revision, input_json FROM task_guidance WHERE session_id = ?1
             OR project_id = (SELECT project_id FROM sessions WHERE id = ?1)
             ORDER BY (session_id IS NOT NULL), rowid",
        )?;
        let rows = stmt.query_map([session], |row| {
            let raw: String = row.get(2)?;
            Ok(TaskGuidance {
                id: row.get(0)?,
                revision: row.get(1)?,
                input: crate::from_json_column(&raw, 2)?,
            })
        })?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn save_task_guidance(
        &self,
        session: &mh_core::Session,
        mut input: GuidanceInput,
        expected: Option<(&str, i64)>,
    ) -> Result<TaskGuidance, StoreError> {
        input.text = input.text.trim().to_owned();
        input.topic = input.topic.trim().to_owned();
        if input.topic.is_empty()
            || input.topic.chars().count() > 80
            || input.text.is_empty()
            || input.text.chars().count() > 2_000
            || input.topic.chars().any(char::is_control)
            || input.text.contains('\0')
        {
            return Err(StoreError::Conflict(
                "Enter a topic of up to 80 characters and guidance of up to 2,000 characters."
                    .into(),
            ));
        }
        let (session_scope, project_scope) = match input.scope {
            GuidanceScope::Chat => (Some(session.id.as_str()), None),
            GuidanceScope::Project => (
                None,
                Some(session.project_id.as_deref().ok_or_else(|| {
                    StoreError::Conflict("Choose Chat guidance for a Quick Session.".into())
                })?),
            ),
        };
        let encoded = serde_json::to_string(&input)?;
        let topic = input.topic.to_lowercase();
        let conn = self.conn()?;
        let (id, revision) = if let Some((id, revision)) = expected {
            let updated = conn.execute(
                "UPDATE task_guidance SET revision = revision + 1, topic = ?4, required = ?5, input_json = ?6
                 WHERE id = ?1 AND revision = ?2 AND (session_id IS ?3 AND project_id IS ?7)",
                params![id, revision, session_scope, topic, input.required, encoded, project_scope],
            )?;
            if updated != 1 {
                return Err(StoreError::Conflict(
                    "This guidance changed. Reload it before editing.".into(),
                ));
            }
            (id.to_owned(), revision + 1)
        } else {
            let id = uuid::Uuid::new_v4().to_string();
            conn.execute(
                "INSERT INTO task_guidance(id, session_id, project_id, topic, required, input_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    id,
                    session_scope,
                    project_scope,
                    topic,
                    input.required,
                    encoded
                ],
            )?;
            (id, 1)
        };
        Ok(TaskGuidance {
            id,
            revision,
            input,
        })
    }

    pub fn delete_task_guidance(
        &self,
        session: &str,
        id: &str,
        revision: i64,
    ) -> Result<(), StoreError> {
        let deleted = self.conn()?.execute(
            "DELETE FROM task_guidance WHERE id = ?2 AND revision = ?3
             AND (session_id = ?1 OR project_id = (SELECT project_id FROM sessions WHERE id = ?1))",
            params![session, id, revision],
        )?;
        if deleted != 1 {
            return Err(StoreError::Conflict(
                "This guidance changed. Reload it before removing it.".into(),
            ));
        }
        Ok(())
    }
}
