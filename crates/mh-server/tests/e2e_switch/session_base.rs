use super::*;

#[tokio::test]
async fn owner_base_update_checks_the_observed_head_and_excludes_base_files_from_review() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("base-update");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("README.md"), "Base update fixture").unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Base update", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let opened: Value = http
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"title":"Base update fixture","orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = opened["session"]["id"].as_str().unwrap();
    let session = engine.store.get_session(id).unwrap();
    let observed = session.base_commit_sha.as_ref().unwrap();
    let path = std::path::PathBuf::from(session.integration_wt_path.as_ref().unwrap());
    let integration = session.integration_branch.as_deref().unwrap();
    let member = engine
        .ensure_executor_checkout(&session, &root, integration, "codex")
        .await
        .unwrap();
    engine
        .store
        .update_member_runtime(
            id,
            "codex",
            None,
            Some(&member.branch),
            member.path.to_str(),
        )
        .unwrap();
    std::fs::write(
        member.path.join("uncommitted.txt"),
        "Preserve uncommitted work",
    )
    .unwrap();
    std::fs::write(root.join("from-base.txt"), "Base changes").unwrap();
    recovery_fixture_git(&root, &["add", "from-base.txt"]).await;
    recovery_fixture_git(&root, &["commit", "-m", "Add base fixture file"]).await;
    let new_base = recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await;
    let status_url = format!("{base}/api/sessions/{id}/base-status");
    let update_url = format!("{base}/api/sessions/{id}/update-from-base");
    let status: Value = http
        .get(&status_url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["behind"], 1);
    assert_eq!(status["commit_subjects"][0], "Add base fixture file");
    let stale = http
        .post(&update_url)
        .json(&json!({"expected_base_head": observed}))
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), reqwest::StatusCode::CONFLICT);
    assert!(!path.join("from-base.txt").exists());

    let mut events = engine.events_tx.subscribe();
    let updated: Value = http
        .post(&update_url)
        .json(&json!({"expected_base_head": new_base}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated["behind"], 0);
    assert_eq!(updated["baseline_sha"], new_base);
    let mut phases = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let mh_core::WsEvent::SessionBaseUpdateProgress { session_id, phase } = event
            && session_id == id
        {
            phases.push(serde_json::to_value(phase).unwrap());
        }
    }
    assert_eq!(
        phases,
        vec![
            json!({"step":"integration"}),
            json!({"step":"agents","total":1}),
            json!({"step":"done"})
        ]
    );
    assert_eq!(
        new_base,
        recovery_fixture_git(&path, &["rev-parse", "HEAD"]).await
    );
    assert!(path.join("from-base.txt").exists());
    assert!(!member.path.join("from-base.txt").exists());
    assert!(member.path.join("uncommitted.txt").exists());
    std::fs::remove_file(member.path.join("uncommitted.txt")).unwrap();
    engine
        .ensure_executor_checkout(&session, &root, integration, "codex")
        .await
        .unwrap();
    assert!(member.path.join("from-base.txt").exists());

    std::fs::write(path.join("session-work.txt"), "Session changes").unwrap();
    recovery_fixture_git(&path, &["add", "session-work.txt"]).await;
    recovery_fixture_git(&path, &["commit", "-m", "Add session fixture file"]).await;
    std::fs::write(root.join("later.txt"), "Later changes").unwrap();
    recovery_fixture_git(&root, &["add", "later.txt"]).await;
    recovery_fixture_git(&root, &["commit", "-m", "Advance base again"]).await;
    let later = recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await;
    http.post(&update_url)
        .json(&json!({"expected_base_head": later}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        recovery_fixture_git(&path, &["diff", "--name-only", &later, "HEAD"]).await,
        "session-work.txt"
    );
    assert!(path.join("later.txt").exists());
    assert_eq!(
        engine
            .store
            .get_session(id)
            .unwrap()
            .base_commit_sha
            .as_deref(),
        Some(later.as_str())
    );

    std::fs::write(root.join("README.md"), "Changed by the primary checkout\n").unwrap();
    recovery_fixture_git(&root, &["add", "README.md"]).await;
    recovery_fixture_git(&root, &["commit", "-m", "Edit the base side"]).await;
    std::fs::write(path.join("README.md"), "Changed by the session\n").unwrap();
    recovery_fixture_git(&path, &["add", "README.md"]).await;
    recovery_fixture_git(&path, &["commit", "-m", "Edit the session side"]).await;
    let conflict_head = recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await;
    let session_head = recovery_fixture_git(&path, &["rev-parse", "HEAD"]).await;
    let conflict = http
        .post(&update_url)
        .json(&json!({"expected_base_head": conflict_head}))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), reqwest::StatusCode::CONFLICT);
    assert!(conflict.text().await.unwrap().contains("README.md"));
    assert_eq!(
        recovery_fixture_git(&path, &["rev-parse", "HEAD"]).await,
        session_head
    );
    assert!(
        recovery_fixture_git(&path, &["status", "--porcelain"])
            .await
            .is_empty()
    );
    server.abort();
}

#[tokio::test]
async fn opted_in_projects_fast_forward_clean_sessions_and_skip_dirty_ones() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("idle-fast-forward");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("README.md"), "Automatic update fixture").unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Idle update", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let open = || async {
        let result: Value = http
            .post(format!("{base}/api/projects/{}/sessions", project.id))
            .json(&json!({"title":"Idle update fixture","orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        engine
            .store
            .get_session(result["session"]["id"].as_str().unwrap())
            .unwrap()
    };
    let clean = open().await;
    let dirty = open().await;
    std::fs::write(
        std::path::Path::new(dirty.integration_wt_path.as_ref().unwrap()).join("working.txt"),
        "Keep this edit",
    )
    .unwrap();
    std::fs::write(root.join("next.txt"), "Update from upstream").unwrap();
    recovery_fixture_git(&root, &["add", "next.txt"]).await;
    recovery_fixture_git(&root, &["commit", "-m", "Advance the base"]).await;
    let new_head = recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await;
    engine
        .refresh_project_session_bases(&project.id)
        .await
        .unwrap();
    assert_eq!(
        engine.store.get_session(&clean.id).unwrap().base_commit_sha,
        clean.base_commit_sha
    );
    http.patch(format!("{base}/api/projects/{}", project.id))
        .json(&json!({"keep_idle_sessions_up_to_date": true}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    engine
        .refresh_project_session_bases(&project.id)
        .await
        .unwrap();
    assert_eq!(
        engine.store.get_session(&clean.id).unwrap().base_commit_sha,
        Some(new_head)
    );
    assert_eq!(
        engine.store.get_session(&dirty.id).unwrap().base_commit_sha,
        dirty.base_commit_sha
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ssh_base_update_refreshes_the_linked_checkout_and_local_overlay() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    if !mh_acp::virtual_worktrees::probe_vfs_driver()
        .available_for_test()
        .unwrap()
    {
        server.abort();
        return;
    }
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("ssh-base-update");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("README.md"), "SSH base fixture").unwrap();
    init_git_repo(&root).await.unwrap();
    std::fs::write(temp.path().join(".ssh-fixture"), "").unwrap();
    let target = format!(
        "fixture-{}",
        hex::encode(temp.path().to_string_lossy().as_bytes())
    );
    let path = dunce::simplified(&root)
        .to_string_lossy()
        .replace('\\', "/");
    let path = if cfg!(windows) {
        format!("/{}{}", &path[..1], &path[2..])
    } else {
        path
    };
    let http = reqwest::Client::builder()
        .timeout(FIXTURE_TIMEOUT)
        .build()
        .unwrap();
    let attached = successful_ssh_json(
        http.post(format!("{base}/api/projects"))
            .json(&json!({"kind":"ssh", "ssh_target":target, "ssh_remote_path":path}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let project = attached["project"]["id"].as_str().unwrap();
    let opened = successful_ssh_json(
        http.post(format!("{base}/api/projects/{project}/sessions"))
            .json(&json!({"title":"SSH base fixture","orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let id = opened["session"]["id"].as_str().unwrap();
    std::fs::write(root.join("new-base.txt"), "New remote file\n").unwrap();
    recovery_fixture_git(&root, &["add", "new-base.txt"]).await;
    recovery_fixture_git(&root, &["commit", "-m", "Advance the SSH base"]).await;
    let expected = recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await;
    successful_ssh_json(
        http.post(format!("{base}/api/sessions/{id}/update-from-base"))
            .json(&json!({"expected_base_head":expected}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let session = engine.store.get_session(id).unwrap();
    assert_eq!(session.base_commit_sha.as_deref(), Some(expected.as_str()));
    let virtual_checkout = engine.session_workspace(&session).await.unwrap();
    assert_eq!(
        tokio::fs::read_to_string(virtual_checkout.join("new-base.txt"))
            .await
            .unwrap(),
        "New remote file\n"
    );
    assert!(
        http.delete(format!("{base}/api/sessions/{id}"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    server.abort();
}

#[tokio::test]
async fn approved_base_update_waits_for_an_owned_checkout() {
    check_queued_base_update(false).await;
}

#[tokio::test]
async fn cancelling_an_approved_base_update_prevents_git_changes() {
    check_queued_base_update(true).await;
}

async fn check_queued_base_update(cancel: bool) {
    let (base, engine, _server, temp, _) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("approved-base");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("README.md"), "Initial project").unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Approved update", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let opened: Value = http
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"title": "Approved base update", "orchestrator_member": "codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = opened["session"]["id"].as_str().unwrap();
    let original = engine.store.get_session(id).unwrap();
    let branch = original.base_branch.as_deref().unwrap();
    let baseline = original.base_commit_sha;
    std::fs::write(root.join("from-base.txt"), "Approved change").unwrap();
    recovery_fixture_git(&root, &["add", "from-base.txt"]).await;
    recovery_fixture_git(&root, &["commit", "-m", "Add an approved change"]).await;
    let head = recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await;

    http.post(format!("{base}/api/sessions/{id}/messages"))
        .json(&json!({"content": r#"[MOCK:MCP tool="session_update_from_base" args={}]"#}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let proposal = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let Some(message) = engine
                .store
                .list_messages(id, None, 12)
                .unwrap()
                .into_iter()
                .find(|message| message.kind == MessageKind::AgentAction)
            {
                break message;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let runtime = engine.runtime(id).await.unwrap();
    let checkout = tokio::time::timeout(FIXTURE_TIMEOUT, runtime.integration_checkout.write())
        .await
        .unwrap();
    let action = format!(
        "{base}/api/sessions/{id}/job-actions/{}/decision",
        proposal.id
    );
    let decide = async |approve| {
        http.post(&action)
            .json(&json!({"approve": approve}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let decision = decide(true).await;
    assert_eq!(decision["metadata"]["proposal"]["decision"], "waiting");
    let waiting = decision["metadata"]["proposal"]["decision_label"]
        .as_str()
        .unwrap();
    assert!(
        waiting == format!("Update from {branch} approved. Waiting for the integration checkout…")
            || waiting == format!("Update from {branch} approved. Waiting for @codex to finish…"),
        "{waiting}",
    );
    assert!(
        engine
            .session_base_status(id)
            .await
            .unwrap()
            .approved_update_waiting
    );
    assert_eq!(
        engine.store.get_session(id).unwrap().base_commit_sha,
        baseline
    );
    if cancel {
        let cancelled = decide(false).await;
        assert_eq!(cancelled["metadata"]["proposal"]["decision"], "discarded");
        assert!(
            !engine
                .session_base_status(id)
                .await
                .unwrap()
                .approved_update_waiting
        );
        drop(checkout);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            engine.store.get_session(id).unwrap().base_commit_sha,
            baseline
        );
        return;
    }
    drop(checkout);
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let decision = engine.store.get_message(&proposal.id).unwrap();
            match decision.metadata["proposal"]["decision"].as_str() {
                Some("waiting" | "applying") => tokio::time::sleep(Duration::from_millis(25)).await,
                Some("approved") => break,
                _ => panic!("Update did not complete: {}", decision.metadata),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        engine
            .store
            .get_session(id)
            .unwrap()
            .base_commit_sha
            .as_deref(),
        Some(head.as_str())
    );
}

#[tokio::test]
async fn ssh_chat_deletion_keeps_only_dirty_inactive_overlays() {
    use mh_acp::worktree::{CleanupIntent, cleanup_session_checkouts, integration_worktree_path};

    let fixture = tempfile::tempdir().unwrap();
    let parent = dunce::canonicalize(fixture.path()).unwrap();
    let remote = parent.join("remote");
    let local = parent.join("local");
    let data = parent.join("data");
    std::fs::create_dir(&remote).unwrap();
    std::fs::create_dir(&local).unwrap();
    std::fs::write(
        remote.join(".gitignore"),
        "build.cache
",
    )
    .unwrap();
    std::fs::write(
        remote.join("README.md"),
        "Tracked file
",
    )
    .unwrap();
    std::fs::write(parent.join(".ssh-fixture"), "").unwrap();
    init_git_repo(&remote).await.unwrap();
    let target = format!(
        "fixture-{}",
        hex::encode(parent.to_string_lossy().as_bytes())
    );
    let remote_path = dunce::simplified(&remote)
        .to_string_lossy()
        .replace('\\', "/");
    let ssh_path = if cfg!(windows) {
        format!("/{}{}", &remote_path[..1], &remote_path[2..])
    } else {
        remote_path
    };
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_mh-test-fixture"));
    mh_acp::ssh_worktrees::register(&local, &target, &ssh_path, binary, &data).unwrap();

    for (id, dirty) in [("s_clean", false), ("s_dirty", true)] {
        let remote_checkout = integration_worktree_path(&remote, id);
        std::fs::create_dir_all(remote_checkout.parent().unwrap()).unwrap();
        recovery_fixture_git(
            &remote,
            &[
                "worktree",
                "add",
                "-b",
                &format!("mh/{id}/integration"),
                dunce::simplified(&remote_checkout).to_str().unwrap(),
            ],
        )
        .await;
        std::fs::write(remote_checkout.join("build.cache"), "remote ignored output").unwrap();
        let local_checkout = integration_worktree_path(&local, id);
        let overlay = local_checkout
            .parent()
            .unwrap()
            .join(".vfs-upper/_integration");
        std::fs::create_dir_all(overlay.join("files")).unwrap();
        std::fs::write(overlay.join("mounted-worktree"), "").unwrap();
        let state = if dirty {
            json!({"records": {"README.md": "Whiteout"}, "dirty": ["README.md"]})
        } else {
            json!({"records": {}, "dirty": []})
        };
        std::fs::write(overlay.join("state.json"), state.to_string()).unwrap();

        let warnings = cleanup_session_checkouts(&local, id, &data, CleanupIntent::DeleteChat)
            .await
            .unwrap_or_else(|error| {
                let commands =
                    std::fs::read_to_string(parent.join("ssh-control.log")).unwrap_or_default();
                panic!("Deleting {id} failed: {error}\nMock host commands:\n{commands}");
            });
        assert!(!remote_checkout.exists());
        if dirty {
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].contains("Kept unsynced edits"));
            let bundle = std::fs::read_dir(data.join("workspace-recovery"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            assert_eq!(
                serde_json::from_slice::<Value>(&std::fs::read(bundle.join("state.json")).unwrap())
                    .unwrap()["dirty"],
                json!(["README.md"])
            );
        } else {
            assert!(warnings.is_empty(), "{warnings:?}");
            assert!(!data.join("workspace-recovery").exists());
        }
    }
    mh_acp::ssh_worktrees::unregister(&local);
}
