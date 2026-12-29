use crate::{Store, StoreError};
use mh_core::TurnStatus;
use rusqlite::Transaction;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handoff {
    pub caller_turn_id: String,
    pub helper_turn_id: String,
    pub waits: bool,
    pub status: TurnStatus,
    pub result: Option<String>,
}

impl Store {
    pub fn request_handoffs(
        &self,
        session: &str,
        request: &str,
    ) -> Result<Vec<Handoff>, StoreError> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT h.caller_turn_id, h.helper_turn_id, h.waits, t.status, h.result
             FROM handoffs h JOIN turn_trajectories t ON t.turn_id=h.helper_turn_id
             WHERE h.session_id=?1 AND h.request_id=?2 ORDER BY h.id",
        )?;
        let rows = query.query_map([session, request], |row| {
            Ok(Handoff {
                caller_turn_id: row.get(0)?,
                helper_turn_id: row.get(1)?,
                waits: row.get(2)?,
                status: TurnStatus::parse(&row.get::<_, String>(3)?),
                result: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

pub(crate) fn record_turn(
    tx: &Transaction<'_>,
    session: &str,
    request: &str,
    turn: &str,
    consult_caller: Option<&str>,
) -> Result<(), StoreError> {
    let count = tx.execute(
        "INSERT INTO request_turns(session_id,request_id,turn_id)
         SELECT session_id, id, ?3 FROM requests WHERE session_id=?1 AND id=?2 AND stopped=0",
        [session, request, turn],
    )?;
    if count != 1 {
        return Err(StoreError::Conflict(
            "The request is missing or stopped.".into(),
        ));
    }
    if let Some(caller) = consult_caller {
        tx.execute(
            "INSERT INTO handoffs(session_id,request_id,caller_turn_id,helper_turn_id,waits)
             VALUES (?1,?2,?3,?4,1)",
            [session, request, caller, turn],
        )?;
    }
    Ok(())
}
