use crate::{Store, StoreError};
use mh_core::TurnStatus;
use rusqlite::Transaction;

#[derive(Clone, Debug, Default)]
pub enum TurnSource {
    #[default]
    Independent,
    Consult(String),
    PeerMessages(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handoff {
    pub source_message_id: Option<String>,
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
            "SELECT h.caller_turn_id, h.helper_turn_id, h.waits, t.status, h.result, h.source_message_id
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
                source_message_id: row.get(5)?,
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
    source: &TurnSource,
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
    match source {
        TurnSource::Independent => {}
        TurnSource::Consult(caller) => {
            tx.execute(
                "INSERT INTO handoffs(session_id,request_id,caller_turn_id,helper_turn_id,waits)
                 VALUES (?1,?2,?3,?4,1)",
                [session, request, caller, turn],
            )?;
        }
        TurnSource::PeerMessages(messages) => {
            let mut insert = tx.prepare(
                "INSERT INTO handoffs(session_id,request_id,caller_turn_id,helper_turn_id,waits,source_message_id)
                 SELECT m.session_id,m.chain_id,m.turn_id,helper.turn_id,0,m.id
                 FROM messages m
                 JOIN turn_trajectories caller ON caller.turn_id=m.turn_id AND caller.member_handle=m.sender_id
                 JOIN turn_trajectories helper ON helper.turn_id=?3
                 WHERE m.session_id=?1 AND m.chain_id=?2 AND m.id=?4
                   AND EXISTS (SELECT 1 FROM json_each(m.recipients_json) WHERE value=helper.member_handle)"
            )?;
            for message in messages {
                if insert.execute([session, request, turn, message])? != 1 {
                    return Err(StoreError::Conflict(
                        "The handoff does not belong to this turn.".into(),
                    ));
                }
            }
        }
    }
    Ok(())
}
