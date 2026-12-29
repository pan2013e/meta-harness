use crate::{Store, StoreError};
use rusqlite::{OptionalExtension, Transaction};

#[derive(Debug)]
pub struct ReportTarget {
    pub session_id: String,
    pub request_id: String,
    pub handle: String,
    pub adapter: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub orchestrator: bool,
    pub access: Option<Vec<mh_core::AccessScopeSpec>>,
}

impl Store {
    pub fn record_read_results(
        &self,
        session: &str,
        caller: &str,
        results: &[(&str, &str)],
    ) -> Result<(), StoreError> {
        if results.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        for &(helper, text) in results {
            tx.execute(
                "UPDATE handoffs SET received=1 WHERE session_id=?1 AND caller_turn_id=?2
                 AND helper_turn_id=COALESCE((SELECT report_for FROM request_turns WHERE turn_id=?3),?3)
                 AND result=?4 AND waits=0 AND received=0
                 AND EXISTS (SELECT 1 FROM turn_trajectories WHERE turn_id=?2 AND status='running')
                 AND NOT EXISTS (SELECT 1 FROM request_reports WHERE caller_turn_id=handoffs.helper_turn_id
                                 AND state IN ('waiting','ready','running'))",
                [session,caller,helper,text],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn report_target(&self, caller: &str) -> Result<Option<ReportTarget>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT t.session_id,t.request_id,a.member_handle,a.adapter_id,a.model,a.effort,
                    t.report_orchestrator,t.report_access
             FROM request_reports r JOIN request_turns t ON t.turn_id=r.caller_turn_id
             JOIN turn_trajectories a ON a.turn_id=t.turn_id
             WHERE r.state='ready' AND r.caller_turn_id=?1",
        )?;
        let mut rows = stmt.query([caller])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let access: Option<String> = row.get(7)?;
        Ok(Some(ReportTarget {
            session_id: row.get(0)?,
            request_id: row.get(1)?,
            handle: row.get(2)?,
            adapter: row.get(3)?,
            model: row.get(4)?,
            effort: row.get(5)?,
            orchestrator: row.get(6)?,
            access: access.as_deref().map(serde_json::from_str).transpose()?,
        }))
    }

    pub fn report_launch_failed(&self, caller: &str) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE request_reports SET state='direct' WHERE caller_turn_id=?1
                    AND state='running' AND report_turn_id IS NULL",
            [caller],
        )?;
        settle(&tx, None)?;
        tx.commit()?;
        Ok(())
    }

    pub fn report_state(&self, caller: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT state FROM request_reports WHERE caller_turn_id=?1",
                [caller],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn claim_report(
        &self,
        caller: &str,
        request: &crate::Request,
        available: bool,
    ) -> Result<Option<crate::Request>, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let launch = available && request.budget.hops_used < request.budget.max_hops;
        let claimed = tx.execute(
            "UPDATE request_reports SET state=?4 WHERE caller_turn_id=?1 AND state='ready'
             AND EXISTS (SELECT 1 FROM request_turns t JOIN requests q ON
                  q.id=t.request_id AND q.session_id=t.session_id
                  WHERE t.turn_id=?1 AND t.session_id=?2 AND t.request_id=?3 AND q.stopped=0)",
            [
                caller,
                &request.session_id,
                &request.id,
                if launch { "running" } else { "direct" },
            ],
        )?;
        if claimed == 0 {
            return Ok(None);
        }
        let next = if launch {
            Some(request.spend_hop(&tx)?)
        } else {
            settle(&tx, Some(&request.session_id))?;
            None
        };
        tx.commit()?;
        Ok(next)
    }

    pub fn ready_reports(&self) -> Result<Vec<String>, StoreError> {
        let conn = self.conn()?;
        let mut stmt=conn.prepare(
            "SELECT caller_turn_id FROM request_reports WHERE state='ready' ORDER BY caller_turn_id"
        )?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

pub(crate) fn finish_report(
    tx: &Transaction<'_>,
    turn: &str,
    result: &str,
) -> Result<(), StoreError> {
    // A reporting turn may itself ask another helper. Keep its parent waiting
    // until the last report in that sequence has ended.
    tx.execute(
        "UPDATE handoffs SET result=?2 WHERE helper_turn_id=(
            SELECT t.report_for FROM request_turns t JOIN request_reports r ON r.report_turn_id=t.turn_id
            WHERE t.turn_id=?1 AND r.state='running'
         )",
        [turn, result],
    )?;
    Ok(())
}

/// Update only waiting callers. Completing a child can release several levels
/// of failed parents. Each transition removes a row from the waiting set.
pub(crate) fn settle(tx: &Transaction<'_>, session: Option<&str>) -> Result<(), StoreError> {
    let mut update=tx.prepare(
        "UPDATE request_reports AS r
         SET state=CASE
           WHEN EXISTS(SELECT 1 FROM request_turns caller JOIN requests q
                       ON q.session_id=caller.session_id AND q.id=caller.request_id
                       WHERE caller.turn_id=r.caller_turn_id AND q.stopped=1) THEN 'stopped'
           WHEN (SELECT status FROM turn_trajectories WHERE turn_id=r.caller_turn_id) <> 'completed'
                THEN 'direct'
           WHEN EXISTS(SELECT 1 FROM pending_handoffs p WHERE p.caller_turn_id=r.caller_turn_id)
             OR EXISTS(SELECT 1 FROM handoffs h JOIN request_turns child ON child.turn_id=h.helper_turn_id
                       WHERE h.caller_turn_id=r.caller_turn_id AND h.waits=0 AND h.received=0 AND child.audience='agents')
                THEN 'ready'
           ELSE 'direct' END
         WHERE r.state='waiting'
           AND EXISTS(SELECT 1 FROM turn_trajectories t WHERE t.turn_id=r.caller_turn_id
                      AND (?1 IS NULL OR t.session_id=?1) AND t.status<>'running')
           AND NOT EXISTS(SELECT 1 FROM pending_handoffs p
                          WHERE p.caller_turn_id=r.caller_turn_id AND p.failure IS NULL)
           AND NOT EXISTS(
             SELECT 1 FROM handoffs h
             JOIN request_turns child ON child.turn_id=h.helper_turn_id
             LEFT JOIN request_reports nested ON nested.caller_turn_id=child.turn_id
             WHERE h.caller_turn_id=r.caller_turn_id AND h.waits=0 AND child.audience='agents'
               AND (h.result IS NULL OR nested.state IN ('waiting','ready','running'))
           )"
    )?;
    loop {
        let finished=tx.execute(
            "UPDATE request_reports AS r SET state=CASE
                 WHEN (SELECT status FROM turn_trajectories WHERE turn_id=r.report_turn_id)='completed'
                 THEN 'done' ELSE 'direct' END
             WHERE r.state='running'
               AND EXISTS (SELECT 1 FROM turn_trajectories t WHERE t.turn_id=r.report_turn_id
                           AND (?1 IS NULL OR t.session_id=?1) AND t.status<>'running')
               AND NOT EXISTS (SELECT 1 FROM request_reports n WHERE n.caller_turn_id=r.report_turn_id
                               AND n.state IN ('waiting','ready','running'))", [session]
        )?;
        if update.execute([session])? + finished == 0 {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{NewMessageParams, RequestBudget, StartTrajectoryParams, Store, TurnSource};
    use mh_core::{DiffStat, MessageKind, SenderKind, TurnStatus};

    fn start(store: &Store, id: &str, caller: Option<&str>) {
        let source = match caller {
            Some(caller) => {
                let msg = store
                    .append_message(NewMessageParams {
                        id: None,
                        session_id: "s".into(),
                        chain_id: "req".into(),
                        turn_id: Some(caller.into()),
                        sender_kind: SenderKind::Member,
                        sender_id: caller.into(),
                        kind: MessageKind::Text,
                        recipients: vec![id.into()],
                        content: "Check".into(),
                        parent_msg_id: None,
                        metadata: serde_json::json!({"via":"mcp_chat_send_message"}),
                    })
                    .unwrap();
                TurnSource::Handoffs(vec![msg.id])
            }
            None => TurnSource::Independent,
        };
        store
            .start_trajectory(StartTrajectoryParams {
                session_id: "s".into(),
                request_id: "req".into(),
                source,
                turn_id: Some(id.into()),
                member_handle: id.into(),
                adapter_id: "codex".into(),
                worktree_branch: None,
                model: None,
                effort: None,
            })
            .unwrap();
    }

    fn setup(store: &Store) {
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO sessions(id,title,created_at,updated_at) VALUES ('s','Chat',1,2)",
                [],
            )
            .unwrap();
        store
            .open_request("s", "req", RequestBudget::new(6))
            .unwrap();
        start(store, "lead", None);
        start(store, "first", Some("lead"));
        start(store, "second", Some("lead"));
    }

    fn finish(store: &Store, id: &str, status: TurnStatus) -> Result<(), crate::StoreError> {
        store.finish_trajectory(
            id,
            status,
            &format!("Result of {id}"),
            &[],
            &DiffStat::default(),
            None,
        )?;
        Ok(())
    }

    #[test]
    fn chat_turns_only_expose_the_requested_graph_and_reveal_fallbacks() {
        let store = Store::open_in_memory().unwrap();
        setup(&store);
        let view = || store.chat_turns("s", &["req"]).unwrap();
        assert!(store.chat_turns("other", &["req"]).unwrap().is_empty());
        assert!(store.chat_turns("s", &["other"]).unwrap().is_empty());
        let running = view();
        assert_eq!(running.len(), 3);
        assert!(!running["lead"].helper);
        assert!(running["first"].helper);
        assert_eq!(running["first"].callers[0].handle, "lead");
        assert_eq!(running["first"].callers[0].turn_id, "lead");
        assert_eq!(running["first"].status, TurnStatus::Running);
        assert!(!running["first"].reveal);
        finish(&store, "first", TurnStatus::Completed).unwrap();
        finish(&store, "second", TurnStatus::Failed).unwrap();
        finish(&store, "lead", TurnStatus::Completed).unwrap();
        assert!(view()["second"].reveal);
        assert!(!view()["first"].reveal);
        let request = store
            .open_request("s", "req", RequestBudget::new(6))
            .unwrap();
        store.claim_report("lead", &request, false).unwrap();
        assert!(view()["first"].reveal);
        let encoded = serde_json::to_string(&view()).unwrap();
        assert!(!encoded.contains("Result of"));
        assert!(!encoded.contains("report_access"));
    }

    #[test]
    fn the_last_helper_and_its_report_commit_together() {
        let store = Store::open_in_memory().unwrap();
        setup(&store);
        finish(&store, "lead", TurnStatus::Completed).unwrap();
        finish(&store, "first", TurnStatus::Failed).unwrap();
        assert!(store.ready_reports().unwrap().is_empty());
        store.conn().unwrap().execute_batch(
            "CREATE TRIGGER reject_report BEFORE UPDATE OF state ON request_reports WHEN NEW.state='ready'
             BEGIN SELECT RAISE(ABORT,'test rollback'); END;"
        ).unwrap();
        assert!(finish(&store, "second", TurnStatus::Completed).is_err());
        assert_eq!(
            store.get_trajectory("second").unwrap().status,
            TurnStatus::Running
        );
        assert!(
            store.request_handoffs("s", "req").unwrap()[1]
                .result
                .is_none()
        );
        store
            .conn()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_report")
            .unwrap();
        finish(&store, "second", TurnStatus::Completed).unwrap();
        assert_eq!(store.ready_reports().unwrap(), ["lead"]);
        assert_eq!(store.request_settled("s", "req").unwrap(), Some(false));
    }

    #[test]
    fn concurrent_completion_and_restarts_leave_one_report_and_stop_withdraws_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("requests.sqlite");
        let store = Store::open(&path).unwrap();
        setup(&store);
        finish(&store, "lead", TurnStatus::Completed).unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for id in ["first", "second"] {
                let barrier = &barrier;
                let store = &store;
                scope.spawn(move || {
                    barrier.wait();
                    finish(store, id, TurnStatus::Completed).unwrap();
                });
            }
        });
        drop(store);
        let store = Store::open(&path).unwrap();
        store.reconcile_startup_state().unwrap();
        store.reconcile_startup_state().unwrap();
        assert_eq!(store.ready_reports().unwrap(), ["lead"]);
        store.stop_requests("s", &["req"]).unwrap();
        assert!(store.ready_reports().unwrap().is_empty());
        assert_eq!(store.request_settled("s", "req").unwrap(), None);
        assert_eq!(store.request_handoffs("s", "req").unwrap().len(), 2);
    }

    #[test]
    fn stop_finds_a_queued_report_without_an_in_memory_turn() {
        let store = Store::open_in_memory().unwrap();
        setup(&store);
        for id in ["lead", "first", "second"] {
            finish(&store, id, TurnStatus::Completed).unwrap();
        }
        assert_eq!(store.ready_reports().unwrap(), ["lead"]);
        let stopped = store.stop_requests("s", &[]).unwrap();
        assert_eq!(stopped.request_ids, ["req"]);
        assert!(store.chat_turns("s", &["req"]).unwrap()["first"].reveal);
        assert!(
            store
                .stop_requests("s", &[])
                .unwrap()
                .request_ids
                .is_empty()
        );
        assert!(store.ready_reports().unwrap().is_empty());
        assert_eq!(store.request_settled("s", "req").unwrap(), None);
    }

    #[test]
    fn only_complete_results_received_by_the_live_caller_suppress_a_report() {
        for all_read in [false, true] {
            let store = Store::open_in_memory().unwrap();
            setup(&store);
            finish(&store, "first", TurnStatus::Completed).unwrap();
            finish(&store, "second", TurnStatus::Completed).unwrap();
            store
                .record_read_results(
                    "s",
                    "lead",
                    &[("first", "Result of first"), ("second", "Result of ...")],
                )
                .unwrap();
            if all_read {
                store
                    .record_read_results("s", "lead", &[("second", "Result of second")])
                    .unwrap();
            }
            finish(&store, "lead", TurnStatus::Completed).unwrap();
            store
                .record_read_results("s", "lead", &[("second", "Result of second")])
                .unwrap();
            assert_eq!(store.ready_reports().unwrap().is_empty(), all_read);
        }
    }

    #[test]
    fn report_context_keeps_the_callers_limits_and_model_after_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("context.sqlite");
        let store = Store::open(&path).unwrap();
        setup(&store);
        let limits = vec![mh_core::AccessScopeSpec {
            read_only: true,
            ..Default::default()
        }];
        store
            .set_trajectory_settings("lead", Some("model"), Some("medium"), &limits, true)
            .unwrap();
        for id in ["lead", "first", "second"] {
            finish(&store, id, TurnStatus::Completed).unwrap();
        }
        drop(store);
        let store = Store::open(&path).unwrap();
        let target = store.report_target("lead").unwrap().unwrap();
        assert_eq!(target.session_id, "s");
        assert_eq!(target.request_id, "req");
        assert_eq!(target.handle, "lead");
        assert_eq!(target.adapter, "codex");
        assert_eq!(target.model.as_deref(), Some("model"));
        assert_eq!(target.effort.as_deref(), Some("medium"));
        assert!(target.orchestrator);
        assert_eq!(target.access.as_deref(), Some(limits.as_slice()));
        store.stop_requests("s", &["req"]).unwrap();
        assert!(store.report_target("lead").unwrap().is_none());
    }

    #[test]
    fn claiming_a_report_spends_one_hop_and_never_replays_an_interrupted_launch() {
        let store = Store::open_in_memory().unwrap();
        setup(&store);
        for id in ["first", "lead", "second"] {
            finish(&store, id, TurnStatus::Completed).unwrap();
        }
        let read = || {
            store
                .open_request("s", "req", RequestBudget::new(6))
                .unwrap()
        };
        let request = read();
        assert!(
            store
                .claim_report("lead", &request, true)
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .claim_report("lead", &request, true)
                .unwrap()
                .is_none()
        );
        assert_eq!(read().budget.hops_used, 1);
        store.reconcile_startup_state().unwrap();
        assert!(store.ready_reports().unwrap().is_empty());
        assert_eq!(
            store.report_state("lead").unwrap().as_deref(),
            Some("direct")
        );
    }

    #[test]
    fn unavailable_or_exhausted_reporters_leave_results_visible() {
        for available in [false, true] {
            let store = Store::open_in_memory().unwrap();
            setup(&store);
            let mut request = store
                .open_request("s", "req", RequestBudget::new(6))
                .unwrap();
            if available {
                for _ in 0..6 {
                    request = store.spend_request_hop(&request).unwrap();
                }
            }
            for id in ["second", "first", "lead"] {
                finish(&store, id, TurnStatus::Completed).unwrap();
            }
            assert!(
                store
                    .claim_report("lead", &request, available)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                store.report_state("lead").unwrap().as_deref(),
                Some("direct")
            );
            assert!(store.ready_reports().unwrap().is_empty());
            assert_eq!(store.request_settled("s", "req").unwrap(), Some(true));
            assert_eq!(
                store
                    .open_request("s", "req", RequestBudget::new(1))
                    .unwrap()
                    .budget,
                request.budget
            );
            assert!(
                store
                    .request_handoffs("s", "req")
                    .unwrap()
                    .iter()
                    .all(|h| h.result.is_some())
            );
        }
    }

    #[test]
    fn another_report_for_the_same_helper_keeps_the_original_audience() {
        let store = Store::open_in_memory().unwrap();
        setup(&store);
        for (caller, id) in [("first", "reply"), ("reply", "final")] {
            store
                .conn()
                .unwrap()
                .execute(
                    "INSERT INTO request_reports(caller_turn_id,state) VALUES (?1,'running')",
                    [caller],
                )
                .unwrap();
            store
                .start_trajectory(StartTrajectoryParams {
                    turn_id: Some(id.into()),
                    session_id: "s".into(),
                    request_id: "req".into(),
                    source: TurnSource::Report(caller.into()),
                    member_handle: "first".into(),
                    adapter_id: "codex".into(),
                    worktree_branch: None,
                    model: None,
                    effort: None,
                })
                .unwrap();
            assert_eq!(
                store.turn_audience("s", id).unwrap(),
                crate::TurnAudience::Agents(vec!["lead".into()])
            );
        }
    }

    #[test]
    fn nested_helpers_must_finish_reporting_before_their_parent() {
        let store = Store::open_in_memory().unwrap();
        setup(&store);
        start(&store, "nested", Some("first"));
        finish(&store, "first", TurnStatus::Completed).unwrap();
        finish(&store, "second", TurnStatus::Cancelled).unwrap();
        finish(&store, "lead", TurnStatus::Completed).unwrap();
        assert!(store.ready_reports().unwrap().is_empty());
        finish(&store, "nested", TurnStatus::Completed).unwrap();
        assert_eq!(store.ready_reports().unwrap(), ["first"]);
        let request = store
            .open_request("s", "req", RequestBudget::new(6))
            .unwrap();
        assert!(
            store
                .claim_report("first", &request, true)
                .unwrap()
                .is_some()
        );
        store
            .start_trajectory(StartTrajectoryParams {
                session_id: "s".into(),
                request_id: "req".into(),
                turn_id: Some("report".into()),
                source: TurnSource::Report("first".into()),
                member_handle: "first".into(),
                adapter_id: "codex".into(),
                worktree_branch: None,
                model: None,
                effort: None,
            })
            .unwrap();
        assert_eq!(
            store.turn_audience("s", "report").unwrap(),
            crate::TurnAudience::Agents(vec!["lead".into()])
        );
        assert!(store.ready_reports().unwrap().is_empty());
        finish(&store, "report", TurnStatus::Completed).unwrap();
        assert_eq!(store.ready_reports().unwrap(), ["lead"]);
        let links = store.request_handoffs("s", "req").unwrap();
        let first = links.iter().find(|h| h.helper_turn_id == "first").unwrap();
        assert_eq!(first.result_turn_id, "report");
        let second = links.iter().find(|h| h.helper_turn_id == "second").unwrap();
        assert_eq!(second.result_turn_id, "second");
        assert_eq!(
            links
                .iter()
                .find(|h| h.helper_turn_id == "first")
                .unwrap()
                .result
                .as_deref(),
            Some("Result of report")
        );
    }
}
