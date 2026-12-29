use crate::{Store, StoreError};
use mh_core::TurnStatus;
use rusqlite::Transaction;

#[derive(Debug, PartialEq, Eq)]
pub struct PendingHandoff {
    pub message_id: String,
    pub target: String,
    pub failure: Option<String>,
}

pub(crate) fn queue_recipients(
    tx: &Transaction<'_>,
    id: &str,
    msg: &crate::NewMessageParams,
) -> Result<(), StoreError> {
    let Some(turn) = msg.turn_id.as_ref() else {
        return Ok(());
    };
    if msg.kind != mh_core::MessageKind::DispatchCard
        && !(msg.kind == mh_core::MessageKind::Text
            && msg.metadata["via"] == "mcp_chat_send_message")
    {
        return Ok(());
    }
    for target in &msg.recipients {
        tx.execute(
            "INSERT INTO pending_handoffs(caller_turn_id,message_id,target)
             SELECT turn_id,?4,?5 FROM request_turns WHERE session_id=?1 AND request_id=?2 AND turn_id=?3",
            rusqlite::params![msg.session_id,msg.chain_id,turn,id,target],
        )?;
    }
    tx.execute(
        "INSERT INTO request_reports(caller_turn_id,state)
         SELECT DISTINCT caller_turn_id,'waiting' FROM pending_handoffs WHERE message_id=?1
         ON CONFLICT(caller_turn_id) DO NOTHING",
        [id],
    )?;
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub enum TurnSource {
    #[default]
    Independent,
    Unaddressed,
    PlanTask,
    Report(String),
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
    pub result_turn_id: String,
    pub waits: bool,
    pub status: TurnStatus,
    pub result: Option<String>,
}

impl Store {
    pub fn fail_pending_handoffs(
        &self,
        session: &str,
        message: &str,
        target: Option<&str>,
        reason: &str,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE pending_handoffs SET failure=?3
             WHERE message_id=?2 AND failure IS NULL
               AND (?4 IS NULL OR id=(
                   SELECT id FROM pending_handoffs WHERE message_id=?2 AND target=?4
                     AND failure IS NULL ORDER BY id LIMIT 1))
               AND EXISTS (SELECT 1 FROM messages WHERE id=?2 AND session_id=?1)",
            rusqlite::params![session, message, reason, target],
        )?;
        crate::reports::settle(&tx, Some(session))?;
        tx.commit()?;
        Ok(())
    }

    pub fn pending_handoffs(
        &self,
        session: &str,
        caller: &str,
    ) -> Result<Vec<PendingHandoff>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT p.message_id,p.target,p.failure FROM pending_handoffs p
             JOIN request_turns t ON t.turn_id=p.caller_turn_id
             WHERE t.session_id=?1 AND p.caller_turn_id=?2 ORDER BY p.id",
        )?;
        let rows = stmt.query_map([session, caller], |row| {
            Ok(PendingHandoff {
                message_id: row.get(0)?,
                target: row.get(1)?,
                failure: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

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
                     WHERE h.session_id=?1 AND h.helper_turn_id=COALESCE(
                         (SELECT report_for FROM request_turns WHERE turn_id=?2),?2)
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
            "SELECT h.caller_turn_id, h.helper_turn_id, h.waits, t.status, h.result, h.source_message_id,
                COALESCE((
                    SELECT rt.turn_id FROM request_turns rt
                    JOIN request_reports r ON r.report_turn_id=rt.turn_id
                    JOIN turn_trajectories a ON a.turn_id=rt.turn_id
                    WHERE rt.session_id=h.session_id AND rt.request_id=h.request_id
                      AND rt.report_for=h.helper_turn_id AND a.status<>'running' AND r.state<>'stopped'
                    ORDER BY rt.rowid DESC LIMIT 1
                ),h.helper_turn_id)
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
                result_turn_id: row.get(6)?,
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
        TurnSource::Independent | TurnSource::Unaddressed | TurnSource::Report(_) => "user",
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
        TurnSource::Report(caller) => {
            if tx.execute(
                "UPDATE request_reports SET report_turn_id=?4
                 WHERE caller_turn_id=?3 AND state='running' AND report_turn_id IS NULL
                   AND EXISTS (SELECT 1 FROM request_turns t
                     JOIN turn_trajectories parent ON parent.turn_id=t.turn_id
                     JOIN turn_trajectories report ON report.turn_id=?4
                     WHERE t.session_id=?1 AND t.request_id=?2 AND t.turn_id=?3
                       AND parent.member_handle=report.member_handle AND parent.adapter_id=report.adapter_id)",
                [session,request,caller,turn],
            )? != 1 {
                return Err(StoreError::Conflict("The report is no longer available to this turn.".into()));
            }
            tx.execute(
                "UPDATE request_turns SET (audience,report_for)=(
                    SELECT audience,COALESCE(report_for,turn_id) FROM request_turns WHERE turn_id=?1)
                 WHERE turn_id=?2",[caller,turn]
            )?;
        }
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
                let claimed = tx.execute(
                    "DELETE FROM pending_handoffs WHERE id=(
                         SELECT id FROM pending_handoffs WHERE message_id=?1 AND failure IS NULL
                           AND target=(SELECT member_handle FROM turn_trajectories WHERE turn_id=?2)
                         ORDER BY id LIMIT 1
                     )",
                    [message, turn],
                )?;
                if claimed != 1 {
                    return Err(StoreError::Conflict(
                        "The handoff is no longer pending.".into(),
                    ));
                }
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
