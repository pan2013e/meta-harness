use crate::{Store, StoreError};
use mh_core::TurnStatus;
use rusqlite::Transaction;

#[derive(Clone, Debug, Default)]
pub enum TurnSource {
    #[default]
    Independent,
    Unaddressed,
    PlanTask,
    Consult(String),
    Handoffs(Vec<String>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum TurnAudience {
    User,
    Agents(Vec<String>),
    Plan,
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
    pub fn turn_audience(&self, session: &str, turn: &str) -> Result<TurnAudience, StoreError> {
        let conn = self.conn()?;
        let audience: String = conn.query_row(
            "SELECT audience FROM request_turns WHERE session_id=?1 AND turn_id=?2",
            [session, turn],
            |row| row.get(0),
        )?;
        match audience.as_str() {
            "user" => Ok(TurnAudience::User),
            "plan" => Ok(TurnAudience::Plan),
            "agents" => {
                let mut query = conn.prepare(
                    "SELECT t.member_handle FROM handoffs h
                     JOIN turn_trajectories t ON t.turn_id=h.caller_turn_id
                     WHERE h.session_id=?1 AND h.helper_turn_id=?2
                     GROUP BY t.member_handle ORDER BY MIN(h.id)",
                )?;
                let rows = query.query_map([session, turn], |row| row.get(0))?;
                Ok(TurnAudience::Agents(rows.collect::<Result<_, _>>()?))
            }
            _ => Err(StoreError::Conflict("Unknown turn audience.".into())),
        }
    }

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
    let audience = match source {
        TurnSource::Independent | TurnSource::Unaddressed => "user",
        TurnSource::PlanTask => "plan",
        TurnSource::Consult(_) | TurnSource::Handoffs(_) => "agents",
    };
    let count = tx.execute(
        "INSERT INTO request_turns(session_id,request_id,turn_id,audience,unaddressed)
         SELECT session_id,id,?3,?4,?5 FROM requests WHERE session_id=?1 AND id=?2 AND stopped=0",
        rusqlite::params![
            session,
            request,
            turn,
            audience,
            matches!(source, TurnSource::Unaddressed)
        ],
    )?;
    if count != 1 {
        return Err(StoreError::Conflict(
            "The request is missing or stopped.".into(),
        ));
    }
    match source {
        TurnSource::Independent | TurnSource::Unaddressed | TurnSource::PlanTask => {}
        TurnSource::Consult(caller) => {
            tx.execute(
                "INSERT INTO handoffs(session_id,request_id,caller_turn_id,helper_turn_id,waits)
                 VALUES (?1,?2,?3,?4,1)",
                [session, request, caller, turn],
            )?;
        }
        TurnSource::Handoffs(messages) => {
            if messages.is_empty() {
                return Err(StoreError::Validation(
                    "A handoff needs a source message.".into(),
                ));
            }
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
            // Transfer responsibility only when all sources are single-target
            // delegations from the orchestrator handling an unaddressed request.
            tx.execute(
                "UPDATE request_turns SET audience='user' WHERE turn_id=?1
                 AND NOT EXISTS (
                     SELECT 1 FROM handoffs h
                     JOIN request_turns caller ON caller.turn_id=h.caller_turn_id
                     JOIN messages m ON m.id=h.source_message_id
                     WHERE h.helper_turn_id=?1
                       AND (caller.unaddressed=0 OR json_array_length(m.recipients_json)<>1)
                 )",
                [turn],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewMessageParams, RequestBudget, StartTrajectoryParams};
    use mh_core::{MessageKind, SenderKind};

    #[test]
    fn reporting_responsibility_belongs_to_a_turn_not_a_member() {
        let store = Store::open_in_memory().unwrap();
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO sessions(id,title,created_at,updated_at) VALUES ('s','Chat',1,1)",
                [],
            )
            .unwrap();
        let start = |request: &str, handle: &str, source| {
            store
                .open_request("s", request, RequestBudget::new(6))
                .unwrap();
            store
                .start_trajectory(StartTrajectoryParams {
                    turn_id: None,
                    session_id: "s".into(),
                    request_id: request.into(),
                    source,
                    member_handle: handle.into(),
                    adapter_id: handle.into(),
                    model: None,
                    effort: None,
                    worktree_branch: None,
                })
                .unwrap()
                .turn_id
        };
        let role = |turn: &str| store.turn_audience("s", turn).unwrap();
        for (request, source, targets, responsible) in [
            ("named", TurnSource::Independent, vec!["reader"], false),
            ("pass", TurnSource::Unaddressed, vec!["reader"], true),
            (
                "split",
                TurnSource::Unaddressed,
                vec!["reader", "writer"],
                false,
            ),
        ] {
            let parent = start(request, "lead", source);
            assert_eq!(role(&parent), TurnAudience::User);
            let message = store
                .append_message(NewMessageParams {
                    id: None,
                    session_id: "s".into(),
                    chain_id: request.into(),
                    parent_msg_id: None,
                    sender_kind: SenderKind::Orchestrator,
                    sender_id: "lead".into(),
                    recipients: targets.iter().map(|target| target.to_string()).collect(),
                    kind: MessageKind::DispatchCard,
                    content: "Review".into(),
                    turn_id: Some(parent.clone()),
                    metadata: serde_json::json!({}),
                })
                .unwrap();
            for target in targets {
                let child = start(
                    request,
                    target,
                    TurnSource::Handoffs(vec![message.id.clone()]),
                );
                assert_eq!(
                    role(&child),
                    if responsible {
                        TurnAudience::User
                    } else {
                        TurnAudience::Agents(vec!["lead".into()])
                    }
                );
                let nested = start(request, "lead", TurnSource::Consult(child));
                assert_eq!(role(&nested), TurnAudience::Agents(vec![target.into()]));
            }
            let consult = start(request, "reviewer", TurnSource::Consult(parent));
            assert_eq!(role(&consult), TurnAudience::Agents(vec!["lead".into()]));
        }
        for handle in ["reader", "writer"] {
            assert_eq!(
                role(&start("multi", handle, TurnSource::Independent)),
                TurnAudience::User
            );
        }
        assert_eq!(
            role(&start("plan", "reader", TurnSource::PlanTask)),
            TurnAudience::Plan
        );
    }
}
