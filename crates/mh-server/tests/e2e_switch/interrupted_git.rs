use super::*;
use mh_acp::worktree::{
    isolate_worker_git_branch, verify_managed_checkout,
    worker_git::{WorkerGitStage, has_interrupted_stage},
};
use mh_core::{TurnStatus, WsEvent};
use std::path::PathBuf;

#[tokio::test]
async fn interrupted_git_keeps_running_turns_and_waits_to_recover() {
    let (base, engine, server, temporary, paths) = start_test_server_with_paths().await;
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let root = dunce::canonicalize(temporary.path()).unwrap().join("repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("tracked.txt"), "Base contents").unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Recovery fixture", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let opened = successful_ssh_json(
        http.post(format!("{base}/api/projects/{}/sessions", project.id))
            .json(&json!({"title": "Interrupted Git test", "orchestrator_member": "codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let session = opened["session"]["id"].as_str().unwrap();
    let integration = PathBuf::from(opened["session"]["integration_wt_path"].as_str().unwrap());
    let base_head = recovery_fixture_git(&integration, &["rev-parse", "HEAD"]).await;
    isolate_worker_git_branch(&integration, session)
        .await
        .unwrap();
    let checkout = verify_managed_checkout(&root, &integration).await.unwrap();
    let stage = WorkerGitStage::prepare(&checkout, &paths.data_dir, "turn_retained", None)
        .await
        .unwrap();
    std::fs::write(integration.join("tracked.txt"), "Retained edit").unwrap();
    let sealed = stage.seal().await.unwrap();
    sealed
        .checkpoint_if_dirty("codex", "Keep the private change")
        .await
        .unwrap();
    sealed.retain_for_resume().await.unwrap();
    assert!(
        has_interrupted_stage(&checkout, &paths.data_dir, "turn_retained").unwrap(),
        "the fixture must retain a nonempty stage before starting the second turn"
    );

    let gate = temporary.path().join("finish-turn");
    let brief = format!(
        r#"[MOCK:PROGRESS text="Running before recovery"] [MOCK:SLEEP ms="60000" until="{}"] [MOCK:REPLY text="Finished normally"]"#,
        gate.display()
    );
    let mut events = engine.events_tx.subscribe();
    let running = tokio::spawn({
        let engine = Arc::clone(&engine);
        let session = session.to_owned();
        async move {
            engine
                .execute_member_turn(
                    &session,
                    "test-recovery",
                    task_for("claude", &brief),
                    TurnPurpose::Normal,
                )
                .await
        }
    });
    let active_turn = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.content == "Running before recovery"
            {
                break message.turn_id.unwrap();
            }
        }
    })
    .await
    .unwrap();

    let inventory = format!("{base}/api/sessions/{session}/interrupted-git");
    let retained = format!("{inventory}/turn_retained");
    let listed = successful_ssh_json(http.get(&inventory).send().await.unwrap()).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["turn_id"], "turn_retained");
    let response = http
        .post(format!("{inventory}/turn_missing"))
        .json(&"discard")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    let response = http
        .post(&retained)
        .json(&"save_branch")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::CONFLICT);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"],
        "Wait for @claude to finish."
    );
    assert_eq!(
        engine.store.get_trajectory(&active_turn).unwrap().status,
        TurnStatus::Running
    );

    std::fs::write(&gate, "").unwrap();
    let (_, reply) = tokio::time::timeout(FIXTURE_TIMEOUT, running)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(reply.ends_with("Finished normally"));
    let saved = successful_ssh_json(
        http.post(&retained)
            .json(&"save_branch")
            .send()
            .await
            .unwrap(),
    )
    .await;
    let branch = saved["branch"].as_str().unwrap();
    assert_eq!(listed[0]["recovery_branch"], branch);
    assert_eq!(
        recovery_fixture_git(&root, &["show", &format!("{branch}:tracked.txt")]).await,
        "Retained edit"
    );
    assert_eq!(
        recovery_fixture_git(&integration, &["rev-parse", "HEAD"]).await,
        base_head
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}
