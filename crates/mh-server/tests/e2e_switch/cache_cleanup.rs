use super::*;

#[tokio::test]
async fn dependency_cache_cleanup_hibernates_an_idle_client() {
    let (base, engine, server, _temporary, _) = start_test_server_with_paths().await;
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let session = successful_ssh_json(
        reqwest::Client::new()
            .post(format!("{base}/api/sessions"))
            .json(&json!({"title": "Idle cache client", "orchestrator_member": "codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let id = session["session"]["id"].as_str().unwrap();
    engine
        .execute_member_turn(
            id,
            "cache-cleanup",
            task_for("codex", "Finish the test turn"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    assert!(engine.supervisor.has_member_client(id, "codex").await);
    engine.clean_shared_dependency_caches().await.unwrap();
    assert!(!engine.supervisor.has_member_client(id, "codex").await);
    engine.supervisor.shutdown_all().await;
    server.abort();
}
