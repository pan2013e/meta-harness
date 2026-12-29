use crate::{Store, StoreError};
use rusqlite::{Connection, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestBudget {
    pub max_hops: u32,
    pub hops_used: u32,
    pub recovery_handoff_used: bool,
}

impl RequestBudget {
    pub fn new(max_hops: u32) -> Self {
        Self {
            max_hops,
            hops_used: 0,
            recovery_handoff_used: false,
        }
    }
}

/// A snapshot for the active queue. SQLite checks the previous budget and Stop
/// on every change, including the writes made inside plan and job transactions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub session_id: String,
    pub id: String,
    pub budget: RequestBudget,
    pub stopped: bool,
}

impl Request {
    fn change(&self, conn: &Connection, next: RequestBudget) -> Result<Self, StoreError> {
        let changed = conn.execute(
            "UPDATE requests SET max_hops=?3, hops_used=?4, recovery_handoff_used=?5
             WHERE session_id=?1 AND id=?2 AND stopped=0 AND max_hops=?6
               AND hops_used=?7 AND recovery_handoff_used=?8",
            params![
                self.session_id,
                self.id,
                next.max_hops,
                next.hops_used,
                next.recovery_handoff_used,
                self.budget.max_hops,
                self.budget.hops_used,
                self.budget.recovery_handoff_used
            ],
        )?;
        if changed != 1 {
            return Err(StoreError::Conflict(
                "The request changed or stopped.".into(),
            ));
        }
        Ok(Self {
            budget: next,
            ..self.clone()
        })
    }

    pub(crate) fn spend_hop(&self, conn: &Connection) -> Result<Self, StoreError> {
        let mut next = self.budget;
        if next.hops_used >= next.max_hops {
            return Err(StoreError::Conflict("The request has no hops left.".into()));
        }
        next.hops_used += 1;
        self.change(conn, next)
    }
}

pub struct StoppedRequests {
    pub cards: Vec<mh_core::ChatMessage>,
    /// Requests whose pending reports have been replaced by direct results.
    pub request_ids: Vec<String>,
}

impl Store {
    pub fn open_request(
        &self,
        session: &str,
        id: &str,
        initial: RequestBudget,
    ) -> Result<Request, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO requests(session_id,id,max_hops,hops_used,recovery_handoff_used)
             VALUES (?1,?2,?3,?4,?5) ON CONFLICT(session_id,id) DO NOTHING",
            params![
                session,
                id,
                initial.max_hops,
                initial.hops_used,
                initial.recovery_handoff_used
            ],
        )?;
        Ok(conn.query_row(
            "SELECT max_hops,hops_used,recovery_handoff_used,stopped FROM requests
             WHERE session_id=?1 AND id=?2",
            [session, id],
            |row| {
                Ok(Request {
                    session_id: session.into(),
                    id: id.into(),
                    budget: RequestBudget {
                        max_hops: row.get(0)?,
                        hops_used: row.get(1)?,
                        recovery_handoff_used: row.get(2)?,
                    },
                    stopped: row.get(3)?,
                })
            },
        )?)
    }

    pub fn spend_request_hop(&self, request: &Request) -> Result<Request, StoreError> {
        request.spend_hop(&*self.conn()?)
    }

    pub fn spend_recovery_hop(
        &self,
        request: &Request,
        previous: u32,
        limit: u32,
    ) -> Result<Request, StoreError> {
        let mut next = request.budget;
        next.hops_used = next.hops_used.max(previous);
        if next.recovery_handoff_used || next.hops_used >= next.max_hops.min(limit) {
            return Err(StoreError::Conflict(
                "The request cannot be handed off again.".into(),
            ));
        }
        next.hops_used += 1;
        next.recovery_handoff_used = true;
        request.change(&*self.conn()?, next)
    }

    pub fn extend_request(&self, request: &Request, extra: u32) -> Result<Request, StoreError> {
        let mut next = request.budget;
        next.max_hops = next.max_hops.saturating_add(extra.max(1));
        request.change(&*self.conn()?, next)
    }

    /// A stopped request has no reply notification. Older chats have no report queue.
    pub fn request_settled(&self, session: &str, id: &str) -> Result<Option<bool>, StoreError> {
        Ok(self.conn()?.query_row(
            "SELECT CASE WHEN EXISTS(SELECT 1 FROM requests WHERE session_id=?1 AND id=?2 AND stopped=1)
               THEN NULL ELSE NOT EXISTS(
                   SELECT 1 FROM request_turns t JOIN request_reports r ON r.caller_turn_id=t.turn_id
                   WHERE t.session_id=?1 AND t.request_id=?2 AND r.state IN ('waiting','ready','running')
               ) END",
            [session, id],
            |row| row.get(0),
        )?)
    }

    pub fn stop_requests(
        &self,
        session: &str,
        ids: &[&str],
    ) -> Result<StoppedRequests, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        // Confirmations and reports can survive the runtime that published them.
        let cards = Self::cancel_awaiting_dispatches(&tx, session)?;
        let reports = {
            let mut stmt = tx.prepare(
                "SELECT DISTINCT t.request_id FROM request_turns t
                 JOIN request_reports r ON r.caller_turn_id=t.turn_id
                 WHERE t.session_id=?1 AND r.state IN ('waiting','ready','running')",
            )?;
            let rows = stmt.query_map([session], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        for id in ids
            .iter()
            .copied()
            .chain(cards.iter().map(|card| card.chain_id.as_str()))
            .chain(reports.iter().map(String::as_str))
        {
            tx.execute(
                "UPDATE requests SET stopped=1 WHERE session_id=?1 AND id=?2",
                [session, id],
            )?;
            tx.execute(
                "UPDATE request_reports SET state='stopped'
                 WHERE state IN ('waiting','ready','running') AND caller_turn_id IN
                 (SELECT turn_id FROM request_turns WHERE session_id=?1 AND request_id=?2)",
                [session, id],
            )?;
            tx.execute(
                "UPDATE pending_handoffs SET failure='Stopped.' WHERE failure IS NULL AND caller_turn_id IN
                 (SELECT turn_id FROM request_turns WHERE session_id=?1 AND request_id=?2)",
                [session, id],
            )?;
        }
        tx.commit()?;
        Ok(StoppedRequests {
            cards,
            request_ids: reports,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_survives_reopen_and_rejects_stale_hops_and_late_work_after_stop() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("requests.sqlite");
        let store = Store::open(&path).unwrap();
        store.conn().unwrap().execute_batch(
            "INSERT INTO sessions (id,title,created_at,updated_at) VALUES ('a','First',1,2),('b','Second',1,2);"
        ).unwrap();
        let start = |session: &str| {
            store
                .open_request(session, "same", RequestBudget::new(1))
                .unwrap()
        };
        let first = start("a");
        let other = start("b");
        let used = store.spend_request_hop(&first).unwrap();
        assert!(store.spend_request_hop(&first).is_err());
        assert!(store.spend_request_hop(&used).is_err());
        let extended = store.extend_request(&used, 2).unwrap();
        assert_eq!(
            (extended.budget.hops_used, extended.budget.max_hops),
            (1, 3)
        );
        drop(store);

        let store = Store::open(&path).unwrap();
        let restored = store
            .open_request("a", "same", RequestBudget::new(10))
            .unwrap();
        assert_eq!(restored, extended);
        store.stop_requests("a", &["same"]).unwrap();
        assert!(store.spend_request_hop(&restored).is_err());
        assert!(store.extend_request(&restored, 1).is_err());
        assert!(
            store
                .open_request("a", "same", RequestBudget::new(1))
                .unwrap()
                .stopped
        );
        assert_eq!(store.spend_request_hop(&other).unwrap().budget.hops_used, 1);
        assert!(
            !store
                .open_request("a", "next", RequestBudget::new(1))
                .unwrap()
                .stopped
        );
    }

    #[test]
    fn user_message_and_request_are_saved_together() {
        let store = Store::open_in_memory().unwrap();
        store.conn().unwrap().execute(
            "INSERT INTO sessions (id,title,max_hops,created_at,updated_at) VALUES ('s','Chat',3,1,2)", []
        ).unwrap();
        let message = |id: &str| crate::NewMessageParams {
            id: Some("m".into()),
            session_id: "s".into(),
            chain_id: id.into(),
            parent_msg_id: None,
            sender_kind: mh_core::SenderKind::User,
            sender_id: "user".into(),
            recipients: vec![],
            kind: mh_core::MessageKind::Text,
            content: "Check".into(),
            turn_id: None,
            metadata: serde_json::json!({}),
        };
        store.append_message(message("first")).unwrap();
        assert!(store.append_message(message("duplicate")).is_err());
        let budget = |id| {
            store
                .open_request("s", id, RequestBudget::new(6))
                .unwrap()
                .budget
        };
        assert_eq!(budget("first"), RequestBudget::new(3));
        assert_eq!(budget("duplicate"), RequestBudget::new(6));
    }

    #[test]
    fn a_failed_dispatch_does_not_spend_a_hop() {
        let store = Store::open_in_memory().unwrap();
        store
            .conn()
            .unwrap()
            .execute_batch(
                "INSERT INTO sessions (id,title,created_at,updated_at) VALUES ('s','Chat',1,2);",
            )
            .unwrap();
        let before = store
            .open_request("s", "plan", RequestBudget::new(1))
            .unwrap();
        let failed = store.dispatch_plan_task(&before, |_| Ok(()));
        assert!(failed.is_err());
        assert_eq!(
            store.spend_request_hop(&before).unwrap().budget.hops_used,
            1
        );
    }
}
