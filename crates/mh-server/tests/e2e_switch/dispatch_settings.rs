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
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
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
