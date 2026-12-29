use crate::{Store, StoreError};
use mh_core::{RequestCaller, RequestTurnView, RequestTurns, TurnStatus};

impl Store {
    pub fn chat_turns(&self, session: &str, requests: &[&str]) -> Result<RequestTurns, StoreError> {
        let mut turns = RequestTurns::new();
        if requests.is_empty() {
            return Ok(turns);
        }
        let conn = self.conn()?;
        let mut stmt=conn.prepare(
            "SELECT t.turn_id,t.request_id,worker.member_handle,worker.status,t.audience,t.report_for,
                    q.stopped,caller.turn_id,caller.member_handle,r.state,h.received
             FROM request_turns t
             JOIN requests q ON q.session_id=t.session_id AND q.id=t.request_id
             JOIN turn_trajectories worker ON worker.turn_id=t.turn_id
             LEFT JOIN handoffs h ON h.helper_turn_id=COALESCE(t.report_for,t.turn_id)
             LEFT JOIN turn_trajectories caller ON caller.turn_id=h.caller_turn_id
             LEFT JOIN request_reports r ON r.caller_turn_id=h.caller_turn_id
             WHERE t.session_id=?1 AND t.request_id IN (SELECT value FROM json_each(?2))
             ORDER BY h.id"
        )?;
        let ids = serde_json::to_string(requests)?;
        let mut rows = stmt.query([session, &ids])?;
        while let Some(row) = rows.next()? {
            let status = TurnStatus::parse(&row.get::<_, String>(3)?);
            let turn = turns.entry(row.get(0)?).or_insert(RequestTurnView {
                request_id: row.get(1)?,
                handle: row.get(2)?,
                status,
                helper: row.get::<_, String>(4)? != "user",
                report_for: row.get(5)?,
                callers: Vec::new(),
                reveal: row.get::<_, bool>(6)?
                    || matches!(status, TurnStatus::Failed | TurnStatus::Cancelled),
            });
            if let Some(turn_id) = row.get::<_, Option<String>>(7)? {
                let caller = RequestCaller {
                    turn_id,
                    handle: row.get(8)?,
                };
                if !turn.callers.contains(&caller) {
                    turn.callers.push(caller);
                }
                let report: Option<String> = row.get(9)?;
                turn.reveal |= matches!(report.as_deref(), Some("direct" | "stopped"))
                    && !row.get::<_, bool>(10)?;
            }
        }
        Ok(turns)
    }
}
