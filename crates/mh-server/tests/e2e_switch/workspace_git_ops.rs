use super::*;

#[tokio::test]
async fn check_publication_waits_with_file_operations_without_hiding_active_turns() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("check-publication");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("notes.txt"), "Original").unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Check publication", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let opened = successful_ssh_json(
        http.post(format!("{base}/api/projects/{}/sessions", project.id))
            .json(&json!({"title":"Check publication","orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let id = opened["session"]["id"].as_str().unwrap();
    let url = format!("{base}/api/sessions/{id}");
    http.patch(&url)
        .json(&json!({"check_command_override":"exit 0"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let session = engine.store.get_session(id).unwrap();
    let path = std::path::Path::new(session.integration_wt_path.as_ref().unwrap());
    let head = mh_acp::get_head_sha(path).await.unwrap();
    let runtime = engine.runtime(id).await.unwrap();
    let merge = runtime.git_merge_lock.lock().await;
    engine
        .after_integration_commit(
            &session,
            "fixture",
            path,
            session.integration_branch.as_deref().unwrap(),
            head.clone(),
            None,
            "user",
        )
        .await;
    // The command has returned and the broker is waiting to publish its
    // result. There is no agent in this otherwise idle chat.
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        while runtime.integration_checkout.try_write().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let busy = runtime.lifecycle_lock.try_lock().is_err();
    drop(merge);
    assert!(
        busy,
        "file operations can enter while the check holds the checkout"
    );
    let revert = |body: Value| http.post(format!("{url}/diff/revert")).json(&body).send();
    // With publication complete, require the actual precondition instead of
    // failing because an internal reader looked like an agent.
    assert_eq!(
        revert(json!({"path":"notes.txt"})).await.unwrap().status(),
        428
    );
    assert_eq!(
        revert(json!({"path":"notes.txt","fingerprint":"stale"}))
            .await
            .unwrap()
            .status(),
        409
    );
    let active = runtime.integration_checkout.read().await;
    let response = revert(json!({"path":"notes.txt"})).await.unwrap();
    assert_eq!(response.status(), 409);
    assert!(response.text().await.unwrap().contains("active turns"));
    drop(active);
    assert_eq!(mh_acp::get_head_sha(path).await.unwrap(), head);
    assert_eq!(
        std::fs::read_to_string(path.join("notes.txt")).unwrap(),
        "Original"
    );
    server.abort();
}

#[tokio::test]
async fn workspace_file_commit_and_revert_endpoints_support_full_edit_loop() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("workspace-git-ops");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("README.md"), "Initial content\n").unwrap();
    init_git_repo(&root).await.unwrap();
    // Exercise checkout conversion on every OS, regardless of the host's Git defaults.
    std::fs::create_dir_all(root.join(".git/info")).unwrap();
    std::fs::write(
        root.join(".git/info/attributes"),
        "README.md text eol=crlf\n",
    )
    .unwrap();
    let project = engine
        .store
        .upsert_project("Workspace Git Ops", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let opened: Value = http
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"title":"Git workbench test","orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = opened["session"]["id"].as_str().unwrap();

    // 1. Create a new file in the workspace tree and save content into it.
    http.post(format!("{base}/api/sessions/{id}/tree"))
        .json(&json!({"path":"notes.md","operation":"new_file"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let editable: Value = http
        .get(format!("{base}/api/sessions/{id}/files/notes.md?edit=true"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let notes_etag = editable["etag"].as_str().unwrap();
    http.put(format!("{base}/api/sessions/{id}/files/notes.md"))
        .json(&json!({"content":"Draft note\n","expected_etag":notes_etag}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    // 2. Commit uncommitted workspace changes via POST /diff/commit.
    let check_event = |mut events: tokio::sync::broadcast::Receiver<mh_core::WsEvent>,
                       response: &Value| {
        let expected = response["commit"].as_str().unwrap();
        let commit = std::iter::from_fn(|| events.try_recv().ok()).find_map(|event| match event {
            mh_core::WsEvent::GitBranchUpdated {
                session_id, commit, ..
            } if session_id == id => commit,
            _ => None,
        });
        assert_eq!(commit.as_deref(), Some(expected));
    };
    let events = engine.events_tx.subscribe();
    let message =
        "Add draft notes. Keep the second sentence and everything after sixty-four characters";
    let committed: Value = http
        .post(format!("{base}/api/sessions/{id}/diff/commit"))
        .json(&json!({"message":message}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(committed["committed"], json!(true));
    assert!(committed["commit"].as_str().is_some());
    check_event(events, &committed);
    let log = std::process::Command::new("git")
        .args(["log", "-1", "--format=%B"])
        .arg(committed["commit"].as_str().unwrap())
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), message);

    // 3. Edit the tracked README.md file (auto-commits on clean checkout).
    let readme: Value = http
        .get(format!(
            "{base}/api/sessions/{id}/files/README.md?edit=true"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let readme_etag = readme["etag"].as_str().unwrap();
    let events = engine.events_tx.subscribe();
    let saved: Value = http
        .put(format!("{base}/api/sessions/{id}/files/README.md"))
        .json(&json!({"content":"Updated content\n","expected_etag":readme_etag}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    check_event(events, &saved);

    let diff_before: Value = http
        .get(format!("{base}/api/sessions/{id}/diff"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(diff_before["diff"]["diff_stat"]["files_changed"], json!(2));

    // 4. Revert README.md back to session base.
    let revert = |body: Value| {
        http.post(format!("{base}/api/sessions/{id}/diff/revert"))
            .json(&body)
            .send()
    };
    let fingerprint = |diff: &Value, path: &str| {
        let files = diff["diff"]["files"].as_array().unwrap();
        files.iter().find(|file| file["path"] == path).unwrap()["fingerprint"].clone()
    };
    let unreviewed = revert(json!({"path":"README.md"})).await.unwrap();
    assert_eq!(unreviewed.status(), 428);
    let reviewed = fingerprint(&diff_before, "README.md");
    let stale = revert(json!({"path":"README.md","fingerprint":"0"})).await;
    assert_eq!(stale.unwrap().status(), 409);
    let events = engine.events_tx.subscribe();
    let rev_readme: Value = http
        .post(format!("{base}/api/sessions/{id}/diff/revert"))
        .json(&json!({"path":"README.md","fingerprint":reviewed}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rev_readme["reverted"], json!(true));
    check_event(events, &rev_readme);

    let readme_after: Value = http
        .get(format!(
            "{base}/api/sessions/{id}/files/README.md?edit=true"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(readme_after["content"], json!("Initial content\r\n"));

    // 5. Revert newly added notes.md — removes file and clears the diff completely.
    let diff_between: Value = http
        .get(format!("{base}/api/sessions/{id}/diff"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let reviewed = fingerprint(&diff_between, "notes.md");
    let rev_notes: Value = http
        .post(format!("{base}/api/sessions/{id}/diff/revert"))
        .json(&json!({"path":"notes.md","fingerprint":reviewed}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rev_notes["reverted"], json!(true));

    let diff_after: Value = http
        .get(format!("{base}/api/sessions/{id}/diff"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(diff_after["diff"]["diff_stat"]["files_changed"], json!(0));

    server.abort();
}

#[tokio::test]
async fn shared_cwd_session_on_git_project_edits_without_committing_primary_branch() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("shared-git-project");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("README.md"), "Initial content\n").unwrap();
    init_git_repo(&root).await.unwrap();
    let head_before = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&root)
        .output()
        .unwrap();
    let head_before = String::from_utf8_lossy(&head_before.stdout)
        .trim()
        .to_string();

    let project = engine
        .store
        .upsert_project("Shared Git Project", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let opened: Value = http
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({
            "title": "Shared folder session",
            "orchestrator_member": "codex",
            "isolation_mode": "shared_cwd"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(opened["session"]["isolation_mode"], json!("shared_cwd"));
    assert!(opened["session"]["integration_branch"].is_null());
    let id = opened["session"]["id"].as_str().unwrap();

    let readme: Value = http
        .get(format!(
            "{base}/api/sessions/{id}/files/README.md?edit=true"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let etag = readme["etag"].as_str().unwrap();
    let saved: Value = http
        .put(format!("{base}/api/sessions/{id}/files/README.md"))
        .json(&json!({"content": "Shared edit\n", "expected_etag": etag}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(saved["commit"].is_null());
    assert_eq!(
        std::fs::read_to_string(root.join("README.md")).unwrap(),
        "Shared edit\n"
    );

    let head_after = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&head_after.stdout).trim(),
        head_before
    );

    let commit_resp = http
        .post(format!("{base}/api/sessions/{id}/diff/commit"))
        .json(&json!({"message": "Should fail on shared_cwd"}))
        .send()
        .await
        .unwrap();
    assert_eq!(commit_resp.status(), reqwest::StatusCode::CONFLICT);

    let revert_resp = http
        .post(format!("{base}/api/sessions/{id}/diff/revert"))
        .json(&json!({"path": "README.md", "fingerprint": "unused"}))
        .send()
        .await
        .unwrap();
    assert_eq!(revert_resp.status(), reqwest::StatusCode::CONFLICT);

    server.abort();
}
