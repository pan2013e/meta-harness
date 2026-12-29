use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codex_refusals_in_consults_and_side_chats_keep_their_reason() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let exe = temp
        .path()
        .join(format!("codex-acp{}", std::env::consts::EXE_SUFFIX));
    let fixture = env!("CARGO_BIN_EXE_mh-test-fixture");
    if std::fs::hard_link(fixture, &exe).is_err() {
        std::fs::copy(fixture, &exe).unwrap();
    }
    engine
        .config
        .write()
        .await
        .adapters
        .get_mut("codex")
        .unwrap()
        .command = exe.to_str().unwrap().into();
    let http = reqwest::Client::new();
    let parent = successful_ssh_json(
        http.post(format!("{base}/api/sessions"))
            .json(&json!({"title":"Read-only turns","orchestrator_member":"claude"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = parent["session"]["id"].as_str().unwrap();
    let child = successful_ssh_json(
        http.post(format!("{base}/api/sessions/{sid}/side-chats"))
            .json(&json!({"member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let child_id = child["session"]["id"].as_str().unwrap();
    let workspace = engine
        .session_workspace(&engine.store.get_session(sid).unwrap())
        .await
        .unwrap();
    std::fs::write(
        workspace.join("notes.txt"),
        "first line\nreadable page\nlast line\n",
    )
    .unwrap();
    let read = r#"[MOCK:MCP tool="workspace_read_text" permission="codex" args={"path":"notes.txt","line":2,"limit":1}]"#;
    let (_, normal) = engine
        .execute_member_turn(
            sid,
            "ordinary-turn",
            task_for("codex", read),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    assert!(!normal.contains("readable page"), "{normal}");
    for session in [sid, child_id] {
        let purpose = || {
            if session == sid {
                TurnPurpose::PeerConsult {
                    caller: "claude".into(),
                    deadline: tokio::time::Instant::now() + FIXTURE_TIMEOUT,
                }
            } else {
                TurnPurpose::Normal
            }
        };
        let denied = engine
            .execute_member_turn(
                session,
                "read-only-denied",
                task_for(
                    "codex",
                    "[MOCK:CODEX_REFUSAL] [MOCK:CANCEL_ONLY] [MOCK:BWRAP_FAILURE]",
                ),
                purpose(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                denied,
                SwitchError::Acp(mh_acp::AcpError::PermissionDenied(_))
            ),
            "{denied}"
        );
        assert!(denied.to_string().contains("bwrap"), "{denied}");
        let (_, answer) = engine
            .execute_member_turn(
                session,
                "read-only-continue",
                task_for("codex", "[MOCK:CODEX_REFUSAL]"),
                purpose(),
            )
            .await
            .unwrap();
        assert_eq!(answer, "Command declined, continuing without it");
        let (_, page) = engine
            .execute_member_turn(
                session,
                "read-only-page",
                task_for(
                    "codex",
                    &format!("[MOCK:BWRAP_FAILURE] [MOCK:CODEX_REFUSAL] {read}"),
                ),
                purpose(),
            )
            .await
            .unwrap();
        assert!(page.contains("readable page"), "{page}");
        let private = r#"[MOCK:MCP tool="workspace_read_text" permission="codex" args={"path":".git/config"}]"#;
        let (_, denied_path) = engine
            .execute_member_turn(
                session,
                "read-private",
                task_for("codex", private),
                purpose(),
            )
            .await
            .unwrap();
        assert!(!denied_path.contains("readable page"));
        assert!(
            denied_path.contains("isError") && denied_path.contains("true"),
            "{denied_path}"
        );
        assert!(
            !page.contains("first line") && !page.contains("last line"),
            "{page}"
        );
        assert!(
            execute_mcp_tool(
                &engine,
                session,
                "codex",
                "workspace_read_text",
                json!({"path":"notes.txt"})
            )
            .await
            .is_err()
        );
        let read_skill = r#"[MOCK:MCP tool="skill_read" permission="codex" args={"skill":"meta-harness-docs","path":"references/architecture-and-crates.md"}]"#;
        let (_, mismatched) = engine
            .execute_member_turn(
                session,
                "unmatched-skill",
                task_for("codex", &format!("[MOCK:UNMATCHED_ID] {read_skill}")),
                purpose(),
            )
            .await
            .unwrap();
        assert_eq!(mismatched, "MCP skill_read permission declined");
        let (_, answer) = engine
            .execute_member_turn(
                session,
                "read-only-skill",
                task_for("codex", read_skill),
                purpose(),
            )
            .await
            .unwrap();
        assert!(
            answer.contains("MCP skill_read ok") && answer.contains("mh-core"),
            "{answer}"
        );
    }
    // Only the consulted peer should interpret the embedded mock directives.
    let args = json!({
        "target":"codex",
        "question":"[MOCK:CODEX_REFUSAL] [MOCK:CANCEL_ONLY] [MOCK:BWRAP_FAILURE]"
    })
    .to_string()
    .replace("[MOCK:", "\\u005bMOCK:");
    let (_, answer) = engine
        .execute_member_turn(
            sid,
            "caller",
            task_for(
                "claude",
                &format!(r#"[MOCK:MCP tool="peer_consult" args={args}]"#),
            ),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    assert!(
        answer.contains("Read-only") && answer.contains("bwrap"),
        "{answer}"
    );
    assert!(!answer.contains("operation cancelled"), "{answer}");
    engine.supervisor.shutdown_all().await;
    server.abort();
}
