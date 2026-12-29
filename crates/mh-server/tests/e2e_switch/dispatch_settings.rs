use super::*;

#[tokio::test]
async fn stop_all_cancels_active_dispatch_and_drops_the_rest_of_the_batch() {
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created = successful_ssh_json(
        http.post(format!("{base}/api/sessions"))
            .json(&json!({"title":"Stop dispatch","orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let mut events = engine.events_tx.subscribe();
    let mut first = task_for(
        "claude",
        r#"[MOCK:PROGRESS text="Dispatch waiting"] [MOCK:SLEEP ms="60000"]"#,
    );
    let mut second = task_for("antigravity", "Must never start");
    first.mode = "sequential".into();
    second.mode = "sequential".into();
    engine
        .submit_orchestrator_dispatch(sid, "codex", "Prepare".into(), vec![first, second])
        .await
        .unwrap();
    let runtime = engine.runtime(sid).await.unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let mh_core::WsEvent::TrajectoryEvent { event, .. } = events.recv().await.unwrap()
                && event.payload["text"] == "Continuing work"
            {
                break;
            }
        }
        http.post(format!("{base}/api/sessions/{sid}/cancel"))
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        while runtime
            .chains
            .lock()
            .await
            .values()
            .any(|chain| chain.has_pending_turns())
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let turns = engine.store.list_trajectories(sid, None, 10).unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].member_handle, "claude");
    assert_eq!(turns[0].status, mh_core::TurnStatus::Cancelled);
    engine.supervisor.shutdown_all().await;
    server.abort();
}

async fn wait_for_reply(engine: &SwitchEngine, sid: &str, chain: &str) -> mh_core::ChatMessage {
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let Some(reply) = engine
                .store
                .list_messages(sid, None, 30)
                .unwrap()
                .into_iter()
                .find(|m| {
                    m.chain_id == chain
                        && m.sender_id == "claude"
                        && m.sender_kind == mh_core::SenderKind::Member
                        && m.kind == MessageKind::Text
                        && m.metadata["turn_complete"] == true
                })
            {
                return reply;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn dispatch_preserves_the_latest_direct_model_and_effort_for_each_member() {
    let (base, engine, server, _temp, paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created = successful_ssh_json(
        http.post(format!("{base}/api/sessions"))
            .json(&json!({
                "title": "Dispatch settings",
                "orchestrator_member": "codex",
                "confirm_before_dispatch": true
            }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let direct = successful_ssh_json(
        http.post(format!("{base}/api/sessions/{sid}/messages"))
            .json(
                &json!({"content":"@claude Inspect the project", "recipient_overrides":{
                    "claude":{"model":"mock-pro","effort":"high"},
                    "antigravity":{"model":"mock-pro","effort":"high"}
                }}),
            )
            .send()
            .await
            .unwrap(),
    )
    .await;
    let first = wait_for_reply(
        &engine,
        sid,
        direct["message"]["chain_id"].as_str().unwrap(),
    )
    .await;
    assert!(first.content.contains("mock-pro:high"));
    let propose = |target: &str| DispatchTaskSpec {
        target: target.into(),
        model: Some("mock-fast".into()),
        effort: Some("medium".into()),
        task_brief: "Review the project".into(),
        mode: "parallel".into(),
        access: Default::default(),
    };
    let id = engine
        .submit_orchestrator_dispatch(
            sid,
            "codex",
            "Review".into(),
            vec![propose("@claude"), propose("antigravity")],
        )
        .await
        .unwrap();
    let card = engine
        .store
        .list_messages(sid, None, 20)
        .unwrap()
        .into_iter()
        .find(|m| m.metadata["dispatch_id"] == id)
        .unwrap();
    assert_eq!(card.metadata["status"], "awaiting_confirmation");
    let tasks = &card.metadata["dispatches"];
    assert_eq!(tasks[0]["model"], "mock-pro");
    assert_eq!(tasks[0]["effort"], "high");
    assert_eq!(tasks[1]["model"], "mock-fast");
    assert_eq!(tasks[1]["effort"], "medium");
    engine.confirm_dispatch(sid, &id).await.unwrap();
    let reply = wait_for_reply(&engine, sid, &card.chain_id).await;
    assert!(reply.content.contains("mock-pro:high"), "{reply:?}");
    let handoff = engine.handle_user_message(sid,
        r#"@orchestrator [MOCK:MCP tool="chat_send_message" args={"to":["claude"],"content":"Follow up on the review"}]"#.into(),
    ).await.unwrap();
    let reply = wait_for_reply(&engine, sid, &handoff.chain_id).await;
    assert!(reply.content.contains("mock-pro:high"), "{reply:?}");
    let next = engine
        .handle_user_message(sid, "@claude[mock-fast:low] Review again".into())
        .await
        .unwrap();
    wait_for_reply(&engine, sid, &next.chain_id).await;
    let id = engine
        .submit_orchestrator_dispatch(sid, "codex", "Check".into(), vec![propose("claude")])
        .await
        .unwrap();
    let card = engine
        .store
        .list_messages(sid, None, 20)
        .unwrap()
        .into_iter()
        .find(|m| m.metadata["dispatch_id"] == id)
        .unwrap();
    assert_eq!(card.metadata["dispatches"][0]["model"], "mock-fast");
    assert_eq!(card.metadata["dispatches"][0]["effort"], "low");
    let (member, revision) = engine
        .store
        .get_member_with_model_settings_revision(sid, "claude")
        .unwrap();
    assert_eq!((member.active_model, member.active_effort), (None, None));
    engine
        .store
        .update_member_model_effort(sid, "claude", None, Some(Some("medium")))
        .unwrap();
    engine
        .store
        .remember_direct_settings(sid, "claude", revision, Some("mock-fast"), Some("low"))
        .unwrap();
    assert!(
        !engine
            .store
            .direct_settings(sid)
            .unwrap()
            .contains_key("claude")
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
    let _ = server.await;
    drop(engine);

    // An already-published card must survive both the edit and the restart.
    let store = Store::open(&paths.db_path()).unwrap();
    store.reconcile_startup_state().unwrap();
    let (_, restored, server) = serve_test_store(paths, store).await;
    assert_eq!(restored.supervisor.active_process_count().await, 0);
    restored.confirm_dispatch(sid, &id).await.unwrap();
    let reply = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let Some(message) = restored
                .store
                .list_messages(sid, None, 20)
                .unwrap()
                .into_iter()
                .find(|m| {
                    m.seq > card.seq
                        && m.chain_id == card.chain_id
                        && m.sender_id == "claude"
                        && m.metadata["turn_complete"] == true
                })
            {
                break message;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(reply.content.contains("mock-fast:low"), "{reply:?}");
    restored.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn confirmed_dispatch_keeps_the_calling_turn_for_parallel_and_sequential_tasks_after_restart()
{
    let (base, before, server, _temp, paths) = start_test_server_with_paths().await;
    let created = successful_ssh_json(
        reqwest::Client::new()
            .post(format!("{base}/api/sessions"))
            .json(
                &json!({"title":"Split review","orchestrator_member":"claude",
                "confirm_before_dispatch":true}),
            )
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let request = json!({"rationale":"Review together","dispatches":[
        {"target":"codex","mode":"parallel","task_brief":"Check the implementation"},
        {"target":"claude","mode":"sequential","task_brief":"Check the documentation"}
    ]});
    let kickoff = before
        .handle_user_message(
            sid,
            format!(r#"@orchestrator [MOCK:MCP tool="orchestrator_dispatch" args={request}]"#),
        )
        .await
        .unwrap();
    let card = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let Some(card) = before
                .store
                .list_messages(sid, None, 30)
                .unwrap()
                .into_iter()
                .find(|message| {
                    message.chain_id == kickoff.chain_id
                        && message.kind == MessageKind::DispatchCard
                })
                && before
                    .store
                    .list_trajectories(sid, None, 10)
                    .unwrap()
                    .iter()
                    .all(|turn| turn.status == mh_core::TurnStatus::Completed)
            {
                break card;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let caller = before.store.list_trajectories(sid, None, 10).unwrap();
    assert_eq!(caller.len(), 1);
    assert_eq!(card.turn_id.as_deref(), Some(caller[0].turn_id.as_str()));
    assert_eq!(
        before
            .store
            .pending_handoffs(sid, &caller[0].turn_id)
            .unwrap()
            .len(),
        2
    );
    before.supervisor.shutdown_all().await;
    server.abort();
    let _ = server.await;
    drop(before);
    let store = Store::open(&paths.db_path()).unwrap();
    store.reconcile_startup_state().unwrap();
    let (resumed_url, after, server) = serve_test_store(paths, store).await;
    let links = || {
        after
            .store
            .request_handoffs(sid, &kickoff.chain_id)
            .unwrap()
    };
    assert!(links().is_empty());
    assert_eq!(
        after.store.list_trajectories(sid, None, 10).unwrap().len(),
        1
    );
    after
        .confirm_dispatch(sid, card.metadata["dispatch_id"].as_str().unwrap())
        .await
        .unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let turns = after.store.list_trajectories(sid, None, 10).unwrap();
            if turns.len() == 4
                && turns
                    .iter()
                    .all(|turn| turn.status != mh_core::TurnStatus::Running)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let completed = links();
    assert_eq!(completed.len(), 2);
    let snapshot = successful_ssh_json(
        reqwest::Client::new()
            .get(format!("{resumed_url}/api/sessions/{sid}?view=chat"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    for handoff in &completed {
        let helper = &snapshot["request_turns"][&handoff.helper_turn_id];
        assert_eq!(helper["helper"], true);
        assert_eq!(helper["callers"][0]["turn_id"], caller[0].turn_id);
        assert_eq!(helper["callers"][0]["handle"], "claude");
        assert!(helper.get("result").is_none());
    }
    let turns = after.store.list_trajectories(sid, None, 10).unwrap();
    let reports: Vec<_> = turns
        .iter()
        .filter(|t| {
            t.turn_id != caller[0].turn_id
                && completed.iter().all(|h| h.helper_turn_id != t.turn_id)
        })
        .collect();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].member_handle, "claude");
    assert_eq!(reports[0].status, mh_core::TurnStatus::Completed);
    assert_eq!(
        after
            .store
            .report_state(&caller[0].turn_id)
            .unwrap()
            .as_deref(),
        Some("done")
    );
    let budget = after
        .store
        .open_request(sid, &kickoff.chain_id, mh_store::RequestBudget::new(6))
        .unwrap()
        .budget;
    assert_eq!(budget.hops_used, 2, "one dispatch and one report");
    assert!(
        after
            .store
            .pending_handoffs(sid, &caller[0].turn_id)
            .unwrap()
            .is_empty()
    );
    assert_ne!(completed[0].helper_turn_id, completed[1].helper_turn_id);
    for edge in completed {
        assert_eq!(
            after
                .store
                .turn_audience(sid, &edge.helper_turn_id)
                .unwrap(),
            mh_store::TurnAudience::Agents(vec!["claude".into()])
        );
        assert_eq!(edge.caller_turn_id, caller[0].turn_id);
        assert_eq!(edge.source_message_id.as_ref(), Some(&card.id));
        assert_eq!(edge.status, mh_core::TurnStatus::Completed);
        assert!(!edge.waits);
        assert!(edge.result.is_some());
    }
    after.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn routing_one_task_transfers_responsibility_only_for_an_unaddressed_message() {
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    let created = successful_ssh_json(
        reqwest::Client::new()
            .post(format!("{base}/api/sessions"))
            .json(&json!({"title":"Route one task","orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let request = json!({"rationale":"Review", "dispatches":[{"target":"claude",
        "task_brief":"Check the change", "mode":"parallel"}]});
    for (prefix, audience) in [
        ("", mh_store::TurnAudience::User),
        (
            "@orchestrator ",
            mh_store::TurnAudience::Agents(vec!["codex".into()]),
        ),
    ] {
        let kickoff = engine
            .handle_user_message(
                sid,
                format!(r#"{prefix}[MOCK:MCP tool="orchestrator_dispatch" args={request}]"#),
            )
            .await
            .unwrap();
        let reply = wait_for_reply(&engine, sid, &kickoff.chain_id).await;
        let links = engine
            .store
            .request_handoffs(sid, &kickoff.chain_id)
            .unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(reply.turn_id.as_ref(), Some(&links[0].helper_turn_id));
        assert_eq!(
            engine
                .store
                .turn_audience(sid, &links[0].helper_turn_id)
                .unwrap(),
            audience
        );
        if prefix.is_empty() {
            assert_eq!(
                engine
                    .store
                    .report_state(&links[0].caller_turn_id)
                    .unwrap()
                    .as_deref(),
                Some("direct")
            );
        }
    }
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn orchestrator_turn_does_not_replace_its_own_executor_settings() {
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    let created = successful_ssh_json(
        reqwest::Client::new()
            .post(format!("{base}/api/sessions"))
            .json(&json!({"title":"Self dispatch", "orchestrator_member":"claude"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let first = engine
        .handle_user_message(sid, "@claude[mock-pro:high] Inspect".into())
        .await
        .unwrap();
    wait_for_reply(&engine, sid, &first.chain_id).await;
    let request = json!({
        "rationale": "Review",
        "dispatches": [{
            "target": "claude", "model": "mock-pro", "effort": "medium",
            "task_brief": "Review the results"
        }]
    });
    let triage = engine
        .handle_user_message(
            sid,
            format!(r#"@orchestrator [MOCK:MCP tool="orchestrator_dispatch" args={request}]"#),
        )
        .await
        .unwrap();
    let reply = wait_for_reply(&engine, sid, &triage.chain_id).await;
    assert!(reply.content.contains("mock-pro:high"), "{reply:?}");
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn fallback_turn_keeps_previous_direct_executor_settings() {
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created = successful_ssh_json(
        http.post(format!("{base}/api/sessions"))
            .json(&json!({
                "title": "Fallback settings",
                "orchestrator_member": "codex",
                "members": [
                    {"handle": "codex", "adapter_id": "codex"},
                    {"handle": "claude", "adapter_id": "claude"}
                ]
            }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let first = engine
        .handle_user_message(sid, "@claude[mock-pro:high] Inspect".into())
        .await
        .unwrap();
    wait_for_reply(&engine, sid, &first.chain_id).await;
    engine.config.write().await.adapters.remove("codex");
    let fallback = successful_ssh_json(
        http.post(format!("{base}/api/sessions/{sid}/messages"))
            .json(&json!({"content": "Review again", "model": "mock-fast", "effort": "low"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let reply = wait_for_reply(
        &engine,
        sid,
        fallback["message"]["chain_id"].as_str().unwrap(),
    )
    .await;
    assert!(reply.content.contains("mock-fast:low"), "{reply:?}");
    let direct = engine.store.direct_settings(sid).unwrap();
    assert_eq!(direct["claude"].model.as_deref(), Some("mock-pro"));
    assert_eq!(direct["claude"].effort.as_deref(), Some("high"));
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn direct_executor_settings_only_remember_choices_reported_by_acp() {
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    engine
        .config
        .write()
        .await
        .adapters
        .get_mut("claude")
        .unwrap()
        .extra_env
        .insert("MH_TEST_OMIT_MODELS_FOR".into(), "session/new".into());
    let created = successful_ssh_json(
        reqwest::Client::new()
            .post(format!("{base}/api/sessions"))
            .json(&json!({"title": "Unsupported settings"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let direct = engine
        .handle_user_message(sid, "@claude[mock-pro:high] Inspect".into())
        .await
        .unwrap();
    let reply = wait_for_reply(&engine, sid, &direct.chain_id).await;
    assert!(reply.content.contains("mock-fast:medium"), "{reply:?}");
    assert!(
        !engine
            .store
            .direct_settings(sid)
            .unwrap()
            .contains_key("claude")
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn automatic_dispatch_cards_follow_pause_continue_and_stop() {
    use mh_core::WsEvent;
    let (base, switch, server, _tmp, _paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    switch
        .config
        .write()
        .await
        .switch
        .max_agent_hops_per_user_turn = 0;
    for (title, should_continue, confirm_first) in [
        ("Resume work", true, false),
        ("Stop paused work", false, false),
        ("Stop unconfirmed work", false, true),
    ] {
        let detail: Value = http
            .post(format!("{base}/api/sessions"))
            .json(&json!({
                "title": title,
                "orchestrator_member": "codex",
                "confirm_before_dispatch": confirm_first
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let session_id = detail["session"]["id"].as_str().unwrap();
        let result = switch
            .submit_orchestrator_dispatch(
                session_id,
                "codex",
                "Check the work".into(),
                vec![DispatchTaskSpec {
                    access: Default::default(),
                    target: "claude".into(),
                    model: None,
                    effort: None,
                    task_brief: "Check the work".into(),
                    mode: "parallel".into(),
                }],
            )
            .await;
        let status = || {
            switch
                .store
                .list_messages(session_id, None, 50)
                .unwrap()
                .into_iter()
                .find(|message| message.kind == MessageKind::DispatchCard)
                .unwrap()
                .metadata["status"]
                .as_str()
                .unwrap()
                .to_string()
        };
        if confirm_first {
            let id = result.unwrap();
            assert_eq!(status(), "awaiting_confirmation");
            let mut events = switch.events_tx.subscribe();
            switch.cancel_all_in_session(session_id).await;
            assert_eq!(status(), "cancelled");
            assert!((0..2).filter_map(|_| events.try_recv().ok()).any(|event| {
                matches!(event, WsEvent::SwitchDispatchDecided {
                    dispatch_id, status, ..
                } if dispatch_id == id && status == "cancelled")
            }));
            assert!(matches!(
                switch.confirm_dispatch(session_id, &id).await,
                Err(SwitchError::NotFound(_))
            ));
            continue;
        }
        assert!(
            matches!(
                result,
                Err(SwitchError::HopLimitReached { hops_used: 0, .. })
            ),
            "{result:?}"
        );
        assert_eq!(status(), "paused");
        let snapshot: Value = http
            .get(format!("{base}/api/sessions/{session_id}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(snapshot["hop_paused"]["pending_targets"], json!(["claude"]));
        assert_eq!(snapshot["hop_paused"]["max_hops"], 0);

        if should_continue {
            switch
                .continue_chain(session_id, "chain_mcp", 6)
                .await
                .unwrap();
            assert_eq!(status(), "dispatched");
        } else {
            switch.cancel_all_in_session(session_id).await;
            assert_eq!(status(), "cancelled");
        }
        switch.cancel_all_in_session(session_id).await;
        switch.supervisor.shutdown_session(session_id).await;
    }
    server.abort();
}

#[tokio::test]
async fn stop_after_restart_fences_a_recovered_dispatch_even_after_another_restart() {
    let (base, before, server, _temp, paths) = start_test_server_with_paths().await;
    let created = successful_ssh_json(
        reqwest::Client::new()
            .post(format!("{base}/api/sessions"))
            .json(
                &json!({"title":"Stop recovery", "orchestrator_member":"codex",
            "confirm_before_dispatch":true}),
            )
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let dispatch = before
        .submit_orchestrator_dispatch(
            sid,
            "codex",
            "Await Stop".into(),
            vec![task_for("claude", "Wait")],
        )
        .await
        .unwrap();
    let card = before
        .store
        .list_messages(sid, None, 20)
        .unwrap()
        .into_iter()
        .find(|m| m.metadata["dispatch_id"] == dispatch)
        .unwrap();
    server.abort();
    let _ = server.await;
    drop(before);
    let store = Store::open(&paths.db_path()).unwrap();
    store.reconcile_startup_state().unwrap();
    let (_, after, server) = serve_test_store(paths.clone(), store).await;
    after.cancel_all_in_session(sid).await;
    assert_eq!(
        after.store.get_message(&card.id).unwrap().metadata["status"],
        "cancelled"
    );
    server.abort();
    let _ = server.await;
    drop(after);
    let store = Store::open(&paths.db_path()).unwrap();
    store.reconcile_startup_state().unwrap();
    let (_, reopened, server) = serve_test_store(paths, store).await;
    assert_eq!(reopened.chain_settled(sid, &card.chain_id).await, None);
    assert!(matches!(
        reopened.confirm_dispatch(sid, &dispatch).await,
        Err(SwitchError::NotFound(_))
    ));
    assert!(
        reopened
            .store
            .list_trajectories(sid, None, 10)
            .unwrap()
            .is_empty()
    );
    server.abort();
}

#[tokio::test]
async fn recovered_dispatch_keeps_the_original_request_budget() {
    let (base, before, server, _temp, paths) = start_test_server_with_paths().await;
    before
        .config
        .write()
        .await
        .switch
        .max_agent_hops_per_user_turn = 0;
    let created = successful_ssh_json(
        reqwest::Client::new()
            .post(format!("{base}/api/sessions"))
            .json(
                &json!({"title":"Budget recovery", "orchestrator_member":"codex",
            "confirm_before_dispatch":true}),
            )
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let dispatch = before
        .submit_orchestrator_dispatch(
            sid,
            "codex",
            "Wait for a hop".into(),
            vec![task_for("claude", "Do not launch before Continue")],
        )
        .await
        .unwrap();
    server.abort();
    let _ = server.await;
    drop(before);

    let store = Store::open(&paths.db_path()).unwrap();
    store.reconcile_startup_state().unwrap();
    let (_, after, server) = serve_test_store(paths, store).await;
    let result = after.confirm_dispatch(sid, &dispatch).await;
    assert!(
        matches!(
            result,
            Err(SwitchError::HopLimitReached { hops_used: 0, .. })
        ),
        "{result:?}"
    );
    assert!(
        after
            .store
            .list_trajectories(sid, None, 10)
            .unwrap()
            .is_empty()
    );
    after.cancel_all_in_session(sid).await;
    server.abort();
}

#[tokio::test]
async fn restart_keeps_dispatch_confirmation_actionable_and_resumes_only_on_request() {
    use mh_core::{SenderKind, TurnStatus};
    use mh_store::{NewMessageParams, StartTrajectoryParams};
    let (base, before, server, _temp, paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/sessions"))
        .json(&json!({
            "title":"Restart recovery", "isolation_mode":"shared_cwd",
            "orchestrator_member":"codex", "confirm_before_dispatch":true,
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let dispatch = before
        .submit_orchestrator_dispatch(
            sid,
            "codex",
            "Run after confirmation".into(),
            vec![task_for(
                "claude",
                r#"[MOCK:REPLY text="Confirmed after restart"]"#,
            )],
        )
        .await
        .unwrap();
    let turn = before
        .store
        .start_trajectory(StartTrajectoryParams {
            request_id: before
                .store
                .open_request(sid, "pre-restart", mh_store::RequestBudget::new(6))
                .unwrap()
                .id,
            source: Default::default(),
            turn_id: None,
            session_id: sid.into(),
            member_handle: "codex".into(),
            adapter_id: "codex".into(),
            model: None,
            effort: None,
            worktree_branch: None,
        })
        .unwrap();
    let segment = before.store.append_message(NewMessageParams {
        id: None, session_id: sid.into(), chain_id: "pre-restart".into(), parent_msg_id: None,
        sender_kind: SenderKind::Member, sender_id: "codex".into(), recipients: vec![],
        kind: MessageKind::Text, content: "Saved progress".into(), turn_id: Some(turn.turn_id.clone()),
        metadata: json!({"streaming":true,"resume_brief":r#"[MOCK:REPLY text="Resumed after restart"]"#}),
    }).unwrap();
    server.abort();
    let _ = server.await;
    drop(before);

    let store = Store::open(&paths.db_path()).unwrap();
    let report = store.reconcile_startup_state().unwrap();
    assert_eq!(
        (
            report.failed_turns,
            report.interrupted_messages,
            report.failed_dispatches
        ),
        (1, 1, 0)
    );
    let (base, engine, server) = serve_test_store(paths, store).await;
    let interrupted = engine.store.get_message(&segment.id).unwrap();
    assert_eq!(interrupted.metadata["error"], true);
    assert_eq!(interrupted.metadata["interrupted"], true);
    assert_eq!(interrupted.content, "Saved progress");
    let turns = engine.store.list_trajectories(sid, None, 10).unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].status, TurnStatus::Failed);
    assert!(turns[0].finished_at.is_some());
    assert_eq!(engine.supervisor.active_process_count().await, 0);
    for handle in ["codex", "claude"] {
        assert!(
            engine
                .supervisor
                .get_discovered_options(sid, handle)
                .await
                .is_empty()
        );
    }
    let confirm = format!("{base}/api/sessions/{sid}/dispatches/{dispatch}/confirm");
    let (first, second) = tokio::join!(http.post(&confirm).send(), http.post(&confirm).send());
    let mut statuses = [
        first.unwrap().status().as_u16(),
        second.unwrap().status().as_u16(),
    ];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 404]);
    http.post(format!(
        "{base}/api/sessions/{sid}/messages/{}/resume",
        segment.id
    ))
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let messages = engine.store.list_messages(sid, None, 20).unwrap();
            if ["Confirmed after restart", "Resumed after restart"]
                .iter()
                .all(|text| {
                    messages.iter().any(|message| {
                        message.content == *text && message.metadata["turn_complete"] == true
                    })
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let workers = engine
        .store
        .list_trajectories(sid, Some("claude"), 10)
        .unwrap();
    assert_eq!(workers.len(), 1);
    assert_eq!(workers[0].status, TurnStatus::Completed);
    engine.supervisor.shutdown_all().await;
    server.abort();
}
