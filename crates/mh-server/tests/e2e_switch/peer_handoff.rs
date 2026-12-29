use super::*;

#[tokio::test]
async fn posted_peer_handoff_waits_for_continue_or_stop() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    for resume in [true, false] {
        let created = successful_ssh_json(
            http.post(format!("{base}/api/sessions"))
                .json(&json!({"title":"Review handoff"}))
                .send()
                .await
                .unwrap(),
        )
        .await;
        let sid = created["session"]["id"].as_str().unwrap();
        let gate = temp.path().join(sid);
        let kickoff = engine.handle_user_message(sid, format!(r#"@claude [MOCK:PROGRESS text="Review ready"] [MOCK:SLEEP ms="30000" until="{}"]"#, gate.display())).await.unwrap();
        let chain_id = &kickoff.chain_id;
        tokio::time::timeout(FIXTURE_TIMEOUT, async {
            while !engine
                .store
                .list_messages(sid, None, 30)
                .unwrap()
                .iter()
                .any(|m| m.content == "Review ready")
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let runtime = engine.runtime(sid).await.unwrap();
        {
            let mut chains = runtime.chains.lock().await;
            let chain = chains.get_mut(chain_id).unwrap();
            while chain.request.budget.hops_used < chain.request.budget.max_hops {
                chain.request = engine.store.spend_request_hop(&chain.request).unwrap();
            }
        }
        let content = r#"Approved. [MOCK:REPLY text="Original review received"]"#;
        let result = successful_ssh_json(http.post(format!("{base}/internal/mcp")).bearer_auth(engine.member_bridge_token(sid,"claude")).json(&json!({
            "session_id":sid, "caller":"claude", "action":"call", "tool_name":"chat_send_message",
            "arguments":{"to":["codex"],"content":content}
        })).send().await.unwrap()).await;
        assert_eq!(result["dispatch"], "paused_at_hop_limit", "{result}");
        assert_eq!(result["posted"], true);
        assert_eq!(result["recipients"], json!(["codex"]));
        assert_eq!(result["owner_action"], "Continue");
        let msg = engine
            .store
            .get_message(result["message_id"].as_str().unwrap())
            .unwrap();
        assert_eq!(msg.content, content);
        let detail = successful_ssh_json(
            http.get(format!("{base}/api/sessions/{sid}"))
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(detail["hop_paused"]["handoff"], json!([msg.id, msg.seq]));
        let turns = || {
            engine
                .store
                .list_trajectories(sid, Some("codex"), 10)
                .unwrap()
        };
        assert!(turns().is_empty());
        if resume {
            engine.continue_chain(sid, chain_id, 6).await.unwrap();
            tokio::time::timeout(FIXTURE_TIMEOUT, async {
                while !engine
                    .store
                    .list_messages(sid, None, 30)
                    .unwrap()
                    .iter()
                    .any(|m| m.sender_id == "codex" && m.content == "Original review received")
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(turns().len(), 1);
        } else {
            engine.cancel_all_in_session(sid).await;
            assert!(engine.continue_chain(sid, chain_id, 6).await.is_err());
            assert!(turns().is_empty());
        }
        std::fs::write(gate, "").unwrap();
        engine.cancel_all_in_session(sid).await;
        engine.supervisor.shutdown_session(sid).await;
    }
    server.abort();
}
