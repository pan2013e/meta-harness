use super::*;
use mh_acp::worktree::{
    isolate_worker_git_branch, verify_managed_checkout,
    worker_git::{WorkerGitStage, WorktreeFingerprint, has_interrupted_stage},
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
    let checkout = verify_managed_checkout(&root, &integration).await.unwrap();
    let fingerprint = WorktreeFingerprint::capture(&checkout)
        .await
        .unwrap()
        .unwrap();
    let offer = engine
        .store
        .append_message(mh_store::NewMessageParams {
            id: None,
            session_id: session.to_owned(),
            chain_id: "checkpoint".into(),
            parent_msg_id: None,
            sender_kind: mh_core::SenderKind::System,
            sender_id: "git-broker".into(),
            recipients: vec!["codex".into()],
            kind: mh_core::MessageKind::MergeNotice,
            content: "Skipped automatic Git checkpoint.".into(),
            turn_id: None,
            metadata: json!({
                "existing_workspace_changes": true,
                "checkpoint_fingerprint": fingerprint,
                "checkpoint_integration": true,
            }),
        })
        .unwrap();
    let checkpoint = format!("{base}/api/sessions/{session}/checkpoint/{}", offer.id);
    std::fs::write(integration.join("tracked.txt"), "Changed since the offer").unwrap();
    assert_eq!(
        http.post(&checkpoint).send().await.unwrap().status(),
        reqwest::StatusCode::CONFLICT
    );
    std::fs::write(integration.join("tracked.txt"), "Retained edit").unwrap();
    let saved = successful_ssh_json(http.post(&checkpoint).send().await.unwrap()).await;
    assert_eq!(saved["metadata"]["checkpoint_for"], offer.id);
    assert_eq!(
        recovery_fixture_git(&integration, &["show", "HEAD:tracked.txt"]).await,
        "Retained edit"
    );
    assert_eq!(
        recovery_fixture_git(&integration, &["status", "--porcelain"]).await,
        ""
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[cfg(target_os = "linux")]
async fn private_worker_fixture() -> (
    tempfile::TempDir,
    Arc<SwitchEngine>,
    mh_core::Session,
    PathBuf,
    PathBuf,
) {
    use mh_core::{IsolationMode, MemberRole, PermissionPolicy};
    use mh_store::{CreateSessionParams, UpsertMemberParams};

    let fixture = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(fixture.path()).unwrap();
    let project_root = root.join("project");
    std::fs::create_dir(&project_root).unwrap();
    std::fs::write(project_root.join("guide"), "before").unwrap();
    init_git_repo(&project_root).await.unwrap();
    let mut config = mock_app_config();
    config.memory.curation_mode = "deterministic".into();
    let data_dir = root.join("data");
    let engine = SwitchEngine::new_with_workspace_root(
        config,
        Store::open_in_memory().unwrap(),
        AcpSupervisor::new(300),
        Arc::new(QuotaTracker::new()),
        env!("CARGO_BIN_EXE_mh-test-fixture").into(),
        String::new(),
        "off-branch-fixture".into(),
        AppPaths {
            config_dir: root.join("config"),
            data_dir: data_dir.clone(),
            workspaces_dir: root.join("workspaces"),
        },
        Some(root),
    );
    let project = engine
        .store
        .upsert_project("Guide", project_root.to_str().unwrap(), true)
        .unwrap();
    let session = engine
        .store
        .create_session(CreateSessionParams {
            id: None,
            project_id: Some(project.id),
            title: "Recover the guide".into(),
            base_branch: None,
            base_commit_sha: None,
            integration_branch: None,
            integration_wt_path: None,
            isolation_mode: IsolationMode::WorktreePerMember,
            orchestrator_member: None,
            confirm_before_dispatch: false,
            max_hops: 6,
            permission_policy: PermissionPolicy::FullAccess,
        })
        .unwrap();
    engine
        .store
        .upsert_member(UpsertMemberParams {
            session_id: session.id.clone(),
            handle: "codex".into(),
            adapter_id: "codex".into(),
            display_name: "Codex".into(),
            role: MemberRole::Executor,
            persona_prompt: String::new(),
            worktree_branch: None,
            worktree_path: None,
            access: Default::default(),
        })
        .unwrap();
    engine.session_workspace(&session).await.unwrap();
    (fixture, engine, session, project_root, data_dir)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn off_branch_mock_executor_integrates_managed_work_after_unrelated_shallow_fetch() {
    let (fixture, engine, session, project_root, data_dir) = private_worker_fixture().await;
    let unrelated = fixture.path().join("unrelated");
    std::fs::create_dir(&unrelated).unwrap();
    init_git_repo(&unrelated).await.unwrap();
    let foreign_base = recovery_fixture_git(&unrelated, &["rev-parse", "HEAD"]).await;
    recovery_fixture_git(&unrelated, &["branch", "side"]).await;
    recovery_fixture_git(
        &unrelated,
        &["commit", "--allow-empty", "-m", "First parent"],
    )
    .await;
    recovery_fixture_git(&unrelated, &["checkout", "side"]).await;
    recovery_fixture_git(
        &unrelated,
        &["commit", "--allow-empty", "-m", "Second parent"],
    )
    .await;
    recovery_fixture_git(
        &unrelated,
        &["merge", "--no-ff", "-m", "Unrelated merge", "@{-1}"],
    )
    .await;
    assert_ne!(
        recovery_fixture_git(&unrelated, &["rev-parse", "HEAD"]).await,
        foreign_base
    );
    let gate = fixture.path().join("continue-private-turn");
    let brief = format!(
        r#"[MOCK:PROGRESS text="Writing the guide"] [MOCK:SLEEP ms="60000" until="{}"] [MOCK:REPLY text="Guide written"]"#,
        gate.display(),
    );
    let mut events = engine.events_tx.subscribe();
    let running = tokio::spawn({
        let engine = Arc::clone(&engine);
        let session = session.id.clone();
        async move {
            engine
                .execute_member_turn(
                    &session,
                    "off-branch",
                    task_for("codex", &brief),
                    TurnPurpose::Normal,
                )
                .await
        }
    });
    let turn = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.content == "Writing the guide"
            {
                break message.turn_id.unwrap();
            }
        }
    })
    .await
    .unwrap();
    let executor = mh_acp::member_worktree_path(&project_root, &session.id, "codex");
    let verified = verify_managed_checkout(&project_root, &executor)
        .await
        .unwrap();
    let private = WorkerGitStage::retained_location(&data_dir, &turn)
        .unwrap()
        .join("private");

    // Use the worker's private view while the mock ACP turn is waiting.
    private_git(
        &private,
        &executor,
        verified.common_dir(),
        &[
            "-c",
            "fetch.unpackLimit=1",
            "fetch",
            "--depth=1",
            unrelated.to_str().unwrap(),
            "HEAD",
        ],
    )
    .await;
    std::fs::write(executor.join("managed"), "integrate this").unwrap();
    private_git(
        &private,
        &executor,
        verified.common_dir(),
        &["add", "managed"],
    )
    .await;
    private_git(
        &private,
        &executor,
        verified.common_dir(),
        &["commit", "-m", "Managed work"],
    )
    .await;
    private_git(
        &private,
        &executor,
        verified.common_dir(),
        &["checkout", "-b", "review/guide", verified.head()],
    )
    .await;
    std::fs::write(executor.join("guide"), "committed").unwrap();
    private_git(
        &private,
        &executor,
        verified.common_dir(),
        &["commit", "-am", "Prepare the guide"],
    )
    .await;
    std::fs::write(executor.join("guide"), "recovered").unwrap();
    std::fs::write(&gate, "").unwrap();

    let (completed, reply) = tokio::time::timeout(FIXTURE_TIMEOUT, running)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(completed, turn);
    assert!(reply.ends_with("Guide written"));
    assert_eq!(
        engine.store.get_trajectory(&turn).unwrap().status,
        TurnStatus::Completed
    );
    assert_eq!(
        std::fs::read_to_string(executor.join("guide")).unwrap(),
        "before"
    );
    let branch = mh_acp::worktree::worker_git::interrupted_branch_name(&session.id, &turn);
    assert_eq!(
        recovery_fixture_git(&project_root, &["show", &format!("{branch}:guide")]).await,
        "recovered"
    );
    assert_eq!(
        std::fs::read_to_string(executor.join("managed")).unwrap(),
        "integrate this",
    );
    let notices = engine.store.list_messages(&session.id, None, 20).unwrap();
    let integration = mh_acp::worktree::integration_worktree_path(&project_root, &session.id);
    assert_eq!(
        std::fs::read_to_string(integration.join("managed"))
            .unwrap_or_else(|error| panic!("{error}: {notices:?}")),
        "integrate this",
    );
    assert_eq!(
        std::fs::read_to_string(integration.join("guide")).unwrap(),
        "before"
    );
    let verified = verify_managed_checkout(&project_root, &executor)
        .await
        .unwrap();
    assert!(has_interrupted_stage(&verified, &data_dir, &turn).unwrap());
    assert!(
        mh_acp::worktree::worker_git::restored_worker_commit(
            &verified,
            &data_dir,
            &session.id,
            &turn
        )
        .await
        .unwrap()
        .is_some()
    );
    assert!(notices.iter().any(
        |message| message.metadata["off_branch_recovery"]["recovery"] == branch
            && message.metadata["warning"] == true
    ));
    assert!(
        notices
            .iter()
            .any(|message| message.content == "Ignored objects fetched from unrelated history.")
    );
    engine.supervisor.shutdown_all().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn fresh_turn_consumes_the_failed_turn_worktree_fingerprint() {
    use mh_acp::worktree::worker_git::has_pending_stage;
    let (fixture, engine, session, repo, data) = private_worker_fixture().await;
    let gate = fixture.path().join("finish-failed-turn");
    let brief = format!(
        r#"[MOCK:PROGRESS text="Waiting for the failed handoff"] [MOCK:SLEEP ms="60000" until="{}"]"#,
        gate.display(),
    );
    let mut events = engine.events_tx.subscribe();
    let running = tokio::spawn({
        let engine = Arc::clone(&engine);
        let session = session.id.clone();
        async move {
            engine
                .execute_member_turn(
                    &session,
                    "failed-handoff",
                    task_for("codex", &brief),
                    TurnPurpose::Normal,
                )
                .await
        }
    });
    let turn = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.content == "Waiting for the failed handoff"
            {
                break message.turn_id.unwrap();
            }
        }
    })
    .await
    .unwrap();
    let executor = mh_acp::member_worktree_path(&repo, &session.id, "codex");
    let verified = verify_managed_checkout(&repo, &executor).await.unwrap();
    let exclude = verified.common_dir().join("info/exclude");
    let original = std::fs::read(&exclude).unwrap();
    let mut changed = original.clone();
    changed.extend_from_slice(b"\n# Force Git handoff verification failure\n");
    std::fs::write(&exclude, changed).unwrap();
    std::fs::write(
        executor.join("recovered.txt"),
        "Recover the failed turn's draft",
    )
    .unwrap();
    std::fs::write(&gate, "").unwrap();
    assert!(
        tokio::time::timeout(FIXTURE_TIMEOUT, running)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert_eq!(
        engine.store.get_trajectory(&turn).unwrap().status,
        TurnStatus::Failed
    );
    std::fs::write(&exclude, original).unwrap();

    engine
        .execute_member_turn(
            &session.id,
            "retry-fresh",
            task_for("codex", r#"[MOCK:REPLY text="Ready"]"#),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let current = verify_managed_checkout(&repo, &executor).await.unwrap();
    assert_eq!(
        recovery_fixture_git(&executor, &["log", "-1", "--format=%s"]).await,
        format!("Recovered work from turn {turn}")
    );
    assert_eq!(
        recovery_fixture_git(&executor, &["show", "HEAD:recovered.txt"]).await,
        "Recover the failed turn's draft"
    );
    assert!(!has_pending_stage(&current, &data).unwrap());
    assert!(WorkerGitStage::retained_location(&data, &turn).is_err());
    engine.supervisor.shutdown_all().await;
}

#[cfg(target_os = "linux")]
pub(super) async fn private_git(
    view: &std::path::Path,
    cwd: &std::path::Path,
    common: &std::path::Path,
    args: &[&str],
) -> String {
    let mut command = tokio::process::Command::new("git");
    mh_acp::prepare_isolated_command(&mut command);
    let child = command
        .current_dir(cwd)
        .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@local"])
        .args(args)
        .env("GIT_DIR", view)
        .env("GIT_WORK_TREE", cwd)
        .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", common.join("objects"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let _guard = mh_acp::ProcessTreeGuard::attach(&child);
    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn scoped_git_preserves_private_checkout_and_uses_external_repositories() {
    let fixture = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(fixture.path()).unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    init_git_repo(&repo).await.unwrap();
    let checkout = mh_acp::worktree::create_session_integration_worktree(&repo, "scoped")
        .await
        .unwrap();
    let verified = verify_managed_checkout(&repo, &checkout.path)
        .await
        .unwrap();
    let data = root.join("data");
    let stage = WorkerGitStage::prepare(&verified, &data, "turn_wrapper", None)
        .await
        .unwrap();
    let private = WorkerGitStage::retained_location(&data, "turn_wrapper")
        .unwrap()
        .join("private");
    let run = |args: &[&str]| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_meta-harness"));
        mh_acp::prepare_isolated_command(&mut command);
        command
            .current_dir(&checkout.path)
            .arg("--mh-scoped-git")
            .args(args)
            .env("MH_SCOPED_GIT_WORKTREE", &checkout.path)
            .env("MH_SCOPED_GIT_PRIVATE", &private)
            .env("GIT_DIR", &private)
            .env("GIT_COMMON_DIR", &private)
            .env("GIT_WORK_TREE", &checkout.path)
            .env("GIT_INDEX_FILE", private.join("index"))
            .env("GIT_OBJECT_DIRECTORY", private.join("objects"))
            .env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                verified.common_dir().join("objects"),
            )
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "test.wrapper")
            .env("GIT_CONFIG_VALUE_0", "retained");
        async move {
            let output = command.output().await.unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        }
    };
    let external = root.join("external");
    let clone = root.join("clone");
    assert_eq!(
        run(&["rev-parse", "--absolute-git-dir"]).await,
        private.to_str().unwrap()
    );
    run(&["init", external.to_str().unwrap()]).await;
    run(&["clone", repo.to_str().unwrap(), clone.to_str().unwrap()]).await;
    run(&[
        "-C",
        external.to_str().unwrap(),
        "fetch",
        repo.to_str().unwrap(),
        "HEAD",
    ])
    .await;
    assert_eq!(
        run(&[
            "-C",
            external.to_str().unwrap(),
            "config",
            "--get",
            "test.wrapper"
        ])
        .await,
        "retained"
    );
    assert!(external.join(".git/FETCH_HEAD").is_file());
    assert!(!private.join("FETCH_HEAD").exists());
    assert_eq!(
        run(&["-C", clone.to_str().unwrap(), "rev-parse", "HEAD"]).await,
        verified.head()
    );
    assert!(
        stage
            .seal()
            .await
            .unwrap()
            .contains_commit(verified.head())
            .await
            .unwrap()
    );
}
