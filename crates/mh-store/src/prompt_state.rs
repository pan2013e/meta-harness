use std::collections::HashMap;

use mh_core::TurnModelSelection;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{Store, StoreError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberPromptState {
    pub session: String,
    pub catalog: Option<u64>,
    pub last_prompt_at: i64,
    pub usage: Option<(u64, u64, Option<String>)>,
}

impl Store {
    /// Keep the user's last executor configuration separate from persona defaults
    /// and from the transient settings used for utility and orchestrator turns.
    pub fn remember_direct_settings(
        &self,
        session_id: &str,
        handle: &str,
        model_settings_revision: i64,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "UPDATE session_members SET direct_model = ?4, direct_effort = ?5
             WHERE session_id = ?1 AND handle = ?2 AND model_settings_revision = ?3",
            params![session_id, handle, model_settings_revision, model, effort],
        )?;
        Ok(())
    }

    pub fn direct_settings(
        &self,
        session_id: &str,
    ) -> Result<HashMap<String, TurnModelSelection>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT handle, direct_model, direct_effort FROM session_members
             WHERE session_id = ?1 AND (direct_model IS NOT NULL OR direct_effort IS NOT NULL)",
        )?;
        let rows = stmt.query_map([session_id], |row| {
            Ok((
                row.get(0)?,
                TurnModelSelection {
                    model: row.get(1)?,
                    effort: row.get(2)?,
                },
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn member_prompt_state(
        &self,
        session_id: &str,
        handle: &str,
        acp_session: Option<&str>,
    ) -> Result<Option<MemberPromptState>, StoreError> {
        let Some(acp_session) = acp_session else {
            return Ok(None);
        };
        let json: Option<String> = self.conn()?.query_row(
            "SELECT prompt_state_json FROM session_members
             WHERE session_id = ?1 AND handle = ?2 AND acp_session_id = ?3 AND prompt_state_json IS NOT NULL",
            params![session_id, handle, acp_session],
            |row| row.get(0),
        ).optional()?;
        let state: Option<MemberPromptState> =
            json.as_deref().map(serde_json::from_str).transpose()?;
        Ok(state.filter(|state| state.session == acp_session))
    }

    pub fn set_member_prompt_state(
        &self,
        session_id: &str,
        handle: &str,
        state: &MemberPromptState,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "UPDATE session_members SET prompt_state_json = ?4
             WHERE session_id = ?1 AND handle = ?2 AND acp_session_id = ?3",
            params![
                session_id,
                handle,
                state.session,
                serde_json::to_string(state)?
            ],
        )?;
        Ok(())
    }
}
