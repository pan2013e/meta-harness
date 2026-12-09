use super::*;

#[tokio::test]
async fn pushing_after_promotion_publishes_only_the_reviewed_commit_to_the_upstream() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let work = dunce::canonicalize(temp.path()).unwrap();
    let root = work.join("checkout");
    let upstream = work.join("upstream");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("tracked.txt"), "before").unwrap();
    init_git_repo(&root).await.unwrap();
    recovery_fixture_git(&work, &["init", "--bare", "upstream"]).await;
    recovery_fixture_git(&root, &["remote", "add", "fixture", "../upstream"]).await;
    let branch = recovery_fixture_git(&root, &["branch", "--show-current"]).await;
    let first = recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await;
    let upstream_ref = "refs/heads/published";
    let tracking = format!("{branch}:{upstream_ref}");
    recovery_fixture_git(&root, &["push", "--set-upstream", "fixture", &tracking]).await;

    let project = engine
        .store
        .upsert_project("Push target", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let created = successful_ssh_json(
        http.post(format!("{base}/api/projects/{}/sessions", project.id))
            .json(&json!({"title":"Promote before push", "members":[{"handle":"codex","adapter_id":"codex"}]}))
            .send().await.unwrap(),
    ).await;
    let sid = created["session"]["id"].as_str().unwrap();
    let integration = created["session"]["integration_wt_path"].as_str().unwrap();
    std::fs::write(
        std::path::Path::new(integration).join("tracked.txt"),
        "after",
    )
    .unwrap();
    let promote = successful_ssh_json(
        http.post(format!("{base}/api/sessions/{sid}/promote"))
            .json(&json!({"mode":"merge", "expected_target_sha":first}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let head = promote["result"]["new_head_sha"].as_str().unwrap();
    assert_ne!(head, first);
    assert_eq!(
        recovery_fixture_git(&upstream, &["rev-parse", upstream_ref]).await,
        first
    );

    let route = format!("{base}/api/projects/{}/git-push", project.id);
    let stale = http
        .post(&route)
        .json(&json!({"expected_branch":branch, "expected_head_sha":first}))
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), reqwest::StatusCode::CONFLICT);
    assert_eq!(
        recovery_fixture_git(&upstream, &["rev-parse", upstream_ref]).await,
        first
    );

    let result = successful_ssh_json(
        http.post(&route)
            .json(&json!({"expected_branch":branch, "expected_head_sha":head}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .contains("fixture/published")
    );
    assert_eq!(
        recovery_fixture_git(&upstream, &["rev-parse", upstream_ref]).await,
        head
    );
    assert_eq!(
        recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await,
        head
    );

    let again = successful_ssh_json(http.post(&route).json(&json!({})).send().await.unwrap()).await;
    assert!(
        again["message"]
            .as_str()
            .unwrap()
            .contains("already up to date")
    );
    server.abort();
}
