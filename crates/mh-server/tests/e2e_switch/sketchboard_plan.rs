use super::*;

#[tokio::test]
async fn a_rejected_parallel_dispatch_preserves_and_drains_the_live_turn() {
    let (base, engine, server, temp, paths) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("plan-conflict");
    std::fs::create_dir(&root).unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Plan conflict", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let session = successful_ssh_json(http.post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({
            "title":"Plan conflict",
            "members":[{"handle":"codex","adapter_id":"codex"},{"handle":"claude","adapter_id":"claude"}]
        })).send().await.unwrap()).await;
    let sid = session["session"]["id"].as_str().unwrap();
    let board = successful_ssh_json(
        http.post(format!("{base}/api/projects/{}/whiteboards", project.id))
            .json(&json!({"title":"Parallel plan"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let bid = board["whiteboard"]["id"]
        .as_str()
        .or_else(|| board["board"]["id"].as_str())
        .unwrap();
    successful_ssh_json(http.post(format!("{base}/api/whiteboards/{bid}/mutate"))
        .json(&json!({"ops":[
            {"op":"add_node","id":"first","kind":"note","title":"First","body":"[MOCK:SLEEP ms=400] [MOCK:WRITE path=first.txt content=preserved]"},
            {"op":"add_node","id":"second","kind":"note","title":"Second","body":"[MOCK:WRITE path=second.txt content=unexpected]"}
        ]})).send().await.unwrap()).await;
    let selection = json!({"kind":"cards","card_ids":["first","second"]});
    let url = format!("{base}/api/sessions/{sid}/sketchboard-plan");
    let preview = successful_ssh_json(
        http.post(format!("{url}/preview"))
            .json(&json!({"board_id":bid,"selection":selection}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(preview["tasks"][0]["card_id"], "first");

    let database = rusqlite::Connection::open(paths.db_path()).unwrap();
    database
        .execute_batch(
            "CREATE TRIGGER fixture_reject_second_dispatch
         BEFORE UPDATE ON sketchboard_plan_runs
         WHEN json_extract(OLD.state_json, '$.tasks[0].status') = 'running'
           AND json_extract(NEW.state_json, '$.tasks[1].status') = 'running'
         BEGIN
           SELECT RAISE(ABORT, 'fixture rejected dispatch');
         END;",
        )
        .unwrap();
    successful_ssh_json(
        http.post(&url)
            .json(&json!({
                "board_id":bid, "selection":selection, "expected_revision":preview["revision"],
                "assignments":{"first":"codex","second":"claude"}
            }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let paused = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let plan = successful_ssh_json(http.get(&url).send().await.unwrap()).await;
            if plan["status"] == "paused" {
                break plan;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(paused["tasks"][0]["status"], "done");
    assert!(paused["tasks"][0]["turn_id"].as_str().is_some());
    assert_eq!(paused["tasks"][1]["status"], "pending");
    assert!(paused["tasks"][1]["turn_id"].is_null());
    let session = engine.store.get_session(sid).unwrap();
    let workspace = std::path::PathBuf::from(session.integration_wt_path.unwrap());
    assert_eq!(
        std::fs::read_to_string(workspace.join("first.txt")).unwrap(),
        "preserved"
    );
    assert!(!workspace.join("second.txt").exists());
    server.abort();
}

#[tokio::test]
async fn confirmed_plan_merges_prerequisites_before_dispatching_dependents() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("plan-project");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("README.md"), "Plan fixture").unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Plan project", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let session = successful_ssh_json(http.post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({
            "title":"Plan fixture", "confirm_before_dispatch":true,
            "members":[{"handle":"codex","adapter_id":"codex"},{"handle":"claude","adapter_id":"claude"}]
        })).send().await.unwrap()).await;
    let sid = session["session"]["id"].as_str().unwrap();
    let board = successful_ssh_json(
        http.post(format!("{base}/api/projects/{}/whiteboards", project.id))
            .json(&json!({"title":"Run plans"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let bid = board["whiteboard"]["id"]
        .as_str()
        .unwrap_or_else(|| board["board"]["id"].as_str().unwrap());
    let edit = successful_ssh_json(http.post(format!("{base}/api/whiteboards/{bid}/mutate"))
        .json(&json!({"ops":[
            {"op":"add_node","id":"phase","kind":"group","title":"Phase"},
            {"op":"add_node","id":"first","kind":"note","title":"First","group_id":"phase","body":"[MOCK:WRITE path=first.txt content=one]"},
            {"op":"add_node","id":"second","kind":"checklist","title":"Second","group_id":"phase","body":"[MOCK:WRITE path=second.txt content=two]"},
            {"op":"add_edge","from_node_id":"first","to_node_id":"second"}
        ]})).send().await.unwrap()).await;
    assert!(!edit.is_null());
    let selected = json!({"kind":"group","group_id":"phase"});
    let url = format!("{base}/api/sessions/{sid}/sketchboard-plan");
    let preview = successful_ssh_json(
        http.post(format!("{url}/preview"))
            .json(&json!({"board_id":bid,"selection":selected}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(preview["tasks"][0]["card_id"], "first");
    assert_eq!(preview["tasks"][1]["dependencies"], json!(["first"]));
    assert!(engine.store.latest_plan(sid).unwrap().is_none());
    let started = successful_ssh_json(
        http.post(&url)
            .json(&json!({
                "board_id": bid, "selection": selected, "expected_revision": preview["revision"],
                "assignments": {"first":"codex","second":"claude"}
            }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let finished = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let run = successful_ssh_json(http.get(&url).send().await.unwrap()).await;
            assert_eq!(run["id"], started["id"]);
            assert_ne!(run["status"], "paused", "{run}");
            assert!(
                !run["tasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|task| task["status"] == "failed"),
                "{run}"
            );
            if run["status"] == "completed" {
                break run;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(finished["tasks"][0]["status"], "done");
    assert_eq!(finished["tasks"][1]["status"], "done");
    let integration = engine
        .store
        .get_session(sid)
        .unwrap()
        .integration_wt_path
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&integration).join("first.txt")).unwrap(),
        "one"
    );
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&integration).join("second.txt")).unwrap(),
        "two"
    );
    assert!(!root.join("first.txt").exists() && !root.join("second.txt").exists());
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let board = engine.store.get_whiteboard(bid).unwrap();
            let group = board
                .document
                .nodes
                .iter()
                .find(|node| node.id == "phase")
                .unwrap();
            if group.status == Some(mh_core::WhiteboardCardStatus::Done) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let updated = http.post(format!("{base}/api/whiteboards/{bid}/mutate"))
        .json(&json!({"ops":[{"op":"update_node","id":"first","body":"[MOCK:SLEEP ms=60000] [MOCK:WRITE path=must-not-write.txt content=late]"}]}))
        .send().await.unwrap();
    assert!(updated.status().is_success());
    let board = engine.store.get_whiteboard(bid).unwrap();
    let second = successful_ssh_json(
        http.post(&url)
            .json(&json!({
                "board_id": bid, "selection": selected, "expected_revision": board.summary.revision,
                "assignments":{"first":"codex","second":"claude"}
            }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if engine
                .get_member_statuses(sid)
                .await
                .get("codex")
                .is_some_and(|(_, turn)| turn.is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        http.post(format!("{base}/api/sessions/{sid}/cancel"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let cancelled = successful_ssh_json(http.get(&url).send().await.unwrap()).await;
    assert_eq!(cancelled["id"], second["id"]);
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["tasks"][0]["status"], "interrupted");
    assert!(cancelled["tasks"][0]["turn_id"].as_str().is_some());
    assert!(
        !std::path::Path::new(&integration)
            .join("must-not-write.txt")
            .exists()
    );
    server.abort();
}
