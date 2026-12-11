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
