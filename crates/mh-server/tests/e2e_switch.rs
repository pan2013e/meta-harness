#[path = "e2e_switch/cache_cleanup.rs"]
mod cache_cleanup;
#[path = "e2e_switch/consult_refusals.rs"]
mod consult_refusals;
#[path = "e2e_switch/dispatch_settings.rs"]
mod dispatch_settings;
#[path = "e2e_switch/interrupted_git.rs"]
mod interrupted_git;
#[path = "e2e_switch/peer_handoff.rs"]
mod peer_handoff;
#[path = "e2e_switch/project_push.rs"]
mod project_push;
#[path = "e2e_switch/scheduled_jobs.rs"]
mod scheduled_jobs;
#[path = "e2e_switch/session_base.rs"]
mod session_base;
#[path = "e2e_switch/sketchboard_plan.rs"]
mod sketchboard_plan;
#[path = "e2e_switch/workspace_git_ops.rs"]
mod workspace_git_ops;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use mh_acp::{AcpSupervisor, QuotaTracker, ensure_member_worktree, init_git_repo};
use mh_core::{AdapterConfig, AppConfig, AppPaths, DispatchTaskSpec, MessageKind, PromoteMode};
use mh_server::auth::AuthConfig;
use mh_server::{AppState, build_bridge_router, build_router};
use mh_store::Store;
use mh_switch::{SwitchEngine, SwitchError, TurnPurpose, execute_mcp_tool};

// These fixtures wait for a result from subprocesses. Tests of cancellation and
// watchdog latency set their own deadlines.
const FIXTURE_TIMEOUT: Duration = Duration::from_secs(60);

async fn next_test_ws_event(socket: &mut WebSocketStream<MaybeTlsStream<TcpStream>>) -> Value {
    use futures_util::StreamExt;

    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let frame = socket
                .next()
                .await
                .expect("WebSocket should stay open")
                .unwrap();
            let event: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            // Inbox activity is published asynchronously and can arrive between
            // the frames these tests use as ordering barriers.
            if event["type"] != "session.activity_updated" {
                return event;
            }
        }
    })
    .await
    .expect("Timed out waiting for a WebSocket event")
}

#[tokio::test]
async fn native_import_links_only_the_fork_and_preserves_searchable_history() {
    let (base, switch, server, temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let root = dunce::canonicalize(temp.path())
        .unwrap()
        .join("source-repo");
    std::fs::create_dir_all(root.join("nested")).unwrap();
    std::fs::write(root.join("nested/tracked.txt"), "source remains intact").unwrap();
    init_git_repo(&root).await.unwrap();
    let head = recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await;
    let id = "a63f0ac8-5eef-4901-95fd-e5e93b6a53e8";
    let profile = temp.path().join("codex-profile");
    let history = profile.join("sessions/2026/12/08");
    std::fs::create_dir_all(&history).unwrap();
    let file = history.join(format!("rollout-2026-12-08T10-11-12-{id}.jsonl"));
    let timestamp = "2026-12-08T10:11:12Z";
    let records = [
        json!({"timestamp":timestamp, "type":"session_meta", "payload":{"id":id,"cwd":root.join("nested")}}),
        json!({"timestamp":timestamp, "type":"event_msg", "payload":{"type":"user_message","message":"Check the import fixture"}}),
        json!({"timestamp":timestamp, "type":"response_item", "payload":{"type":"reasoning","summary":[{"type":"summary_text","text":"Reviewed the fixture"}]}}),
        json!({"timestamp":timestamp, "type":"response_item", "payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"NativeImportFixtureAnswer"}]}}),
    ].iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
    std::fs::write(&file, &records).unwrap();
    switch
        .config
        .write()
        .await
        .adapters
        .get_mut("codex")
        .unwrap()
        .extra_env
        .insert("CODEX_HOME".into(), profile.to_string_lossy().into_owned());

    let listing = successful_ssh_json(
        http.get(format!(
            "{base}/api/import/sessions?adapter=codex&q=fixtureanswer"
        ))
        .send()
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(listing["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(listing["sessions"][0]["new_project_root"], json!(root));
    let preview = successful_ssh_json(
        http.get(format!("{base}/api/import/sessions/codex/{id}/preview"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(preview["messages"][0]["created_at"], 1796724672000_i64);
    assert_eq!(
        preview["messages"][1]["content"],
        "NativeImportFixtureAnswer"
    );
    assert_eq!(preview["native_fork_available"], true);

    let imported = successful_ssh_json(http.post(format!("{base}/api/import/sessions"))
        .json(&json!({"adapter_id":"codex","native_id":id,"target":{"kind":"auto"},"members":["codex","claude"]}))
        .send().await.unwrap()).await;
    let session = imported["session"]["id"].as_str().unwrap();
    let linked = switch.store.list_harness_conversations(session).unwrap();
    assert_eq!(linked.len(), 1);
    assert_ne!(linked[0].1, id);
    assert!(
        switch
            .store
            .get_member(session, "codex")
            .unwrap()
            .last_seen_msg_seq
            > 0
    );
    assert_eq!(
        switch
            .store
            .get_member(session, "claude")
            .unwrap()
            .last_seen_msg_seq,
        0
    );
    assert_ne!(imported["session"]["integration_wt_path"], json!(root));
    assert_eq!(
        recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await,
        head
    );
    let messages = switch.store.list_messages(session, None, 10).unwrap();
    let turn = messages
        .iter()
        .find_map(|message| message.turn_id.as_deref())
        .unwrap();
    assert_eq!(
        switch.store.get_trajectory(turn).unwrap().member_handle,
        "codex"
    );
    let results = successful_ssh_json(
        http.get(format!("{base}/api/search?q=NativeImportFixtureAnswer"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(results["results"][0]["session_id"], session);
    let hidden = successful_ssh_json(
        http.get(format!("{base}/api/import/sessions?adapter=codex"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(hidden["sessions"], json!([]));
    let visible = successful_ssh_json(
        http.get(format!(
            "{base}/api/import/sessions?adapter=codex&include_managed=true"
        ))
        .send()
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(visible["sessions"][0]["already_managed"], true);
    assert_eq!(
        visible["sessions"][0]["matched_project"]["id"],
        imported["session"]["project_id"]
    );

    switch
        .config
        .write()
        .await
        .adapters
        .get_mut("codex")
        .unwrap()
        .args
        .push("--no-fork".into());
    let copied = successful_ssh_json(
        http.post(format!("{base}/api/import/sessions"))
            .json(&json!({"adapter_id":"codex","native_id":id,"target":{"kind":"quick"}}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let quick = copied["session"]["id"].as_str().unwrap();
    assert!(
        switch
            .store
            .list_harness_conversations(quick)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        switch
            .store
            .get_member(quick, "codex")
            .unwrap()
            .last_seen_msg_seq,
        0
    );
    assert!(
        switch
            .store
            .list_messages(quick, None, 10)
            .unwrap()
            .iter()
            .any(|message| message.kind == MessageKind::SystemNotice
                && message.content.contains("fresh conversation"))
    );
    for session in [session, quick] {
        assert!(
            http.delete(format!("{base}/api/sessions/{session}"))
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
    }
    assert_eq!(std::fs::read_to_string(file).unwrap(), records);
    assert_eq!(
        recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await,
        head
    );
    server.abort();
}

async fn successful_ssh_json(response: reqwest::Response) -> Value {
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    assert!(
        status.is_success(),
        "SSH fixture request failed with {status}: {body}"
    );
    body
}

async fn recovery_fixture_git(cwd: &std::path::Path, args: &[&str]) -> String {
    let mut git = tokio::process::Command::new(which::which("git").unwrap());
    mh_acp::prepare_isolated_command(&mut git);
    let child = git
        .current_dir(cwd)
        .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@local"])
        .args(args)
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let _tree = mh_acp::ProcessTreeGuard::attach(&child);
    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "{} {args:?}: {}",
        cwd.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[tokio::test]
async fn ssh_git_setup_initializes_only_on_request_and_leaves_files_unstaged_or_staged() {
    let (base, _, server, temp, _) = start_test_server_with_paths().await;
    std::fs::write(temp.path().join(".ssh-fixture"), "").unwrap();
    let target = format!(
        "fixture-{}",
        hex::encode(temp.path().to_string_lossy().as_bytes())
    );
    let http = reqwest::Client::new();
    for (folder, state, action) in [
        ("ordinary folder", "missing", "initialize"),
        ("initialized folder", "empty", "initial_commit"),
    ] {
        let root = temp.path().join(folder);
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("draft.txt"), "preserve this file").unwrap();
        if state == "empty" {
            recovery_fixture_git(&root, &["init", "-b", "original"]).await;
            recovery_fixture_git(&root, &["add", "draft.txt"]).await;
        }
        let remote = dunce::simplified(&root)
            .to_string_lossy()
            .replace('\\', "/");
        let remote = if cfg!(windows) {
            format!("/{}{}", &remote[..1], &remote[2..])
        } else {
            remote
        };
        let request = |endpoint, setup| {
            let (base, http, target, remote) = (&base, &http, &target, &remote);
            async move {
                let body = if setup {
                    json!({"ssh_target":target, "ssh_remote_path":remote, "action":action})
                } else {
                    json!({"ssh_target":target, "ssh_remote_path":remote})
                };
                successful_ssh_json(
                    http.post(format!("{base}/api/projects/{endpoint}"))
                        .json(&body)
                        .send()
                        .await
                        .unwrap(),
                )
                .await
            }
        };

        let check = request("ssh-check", false).await;
        assert_eq!(check["repository_state"], state);
        assert_eq!(root.join(".git").exists(), state == "empty");
        let initialized = request("ssh-init", true).await;
        assert_eq!(initialized["repository_state"], "ready");
        let head = recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await;
        assert_eq!(
            recovery_fixture_git(&root, &["branch", "--show-current"]).await,
            if state == "empty" { "original" } else { "main" }
        );
        assert!(
            recovery_fixture_git(&root, &["ls-tree", "--name-only", "HEAD"])
                .await
                .is_empty()
        );
        assert_eq!(
            recovery_fixture_git(&root, &["diff", "--cached", "--name-only"]).await,
            if state == "empty" { "draft.txt" } else { "" }
        );
        assert_eq!(
            std::fs::read_to_string(root.join("draft.txt")).unwrap(),
            "preserve this file"
        );
        assert_eq!(request("ssh-init", true).await["repository_state"], "ready");
        assert_eq!(
            recovery_fixture_git(&root, &["rev-parse", "HEAD"]).await,
            head
        );
    }
    server.abort();
}

#[tokio::test]
async fn ssh_folder_browser_lists_directories_and_parent_paths() {
    let (base, _, server, temp, _) = start_test_server_with_paths().await;
    std::fs::write(temp.path().join(".ssh-fixture"), "").unwrap();
    let target = format!(
        "fixture-{}",
        hex::encode(temp.path().to_string_lossy().as_bytes())
    );
    let root = temp.path().join("browse root");
    std::fs::create_dir_all(root.join("one folder")).unwrap();
    std::fs::create_dir(root.join(".git")).unwrap();
    std::fs::write(root.join("file.txt"), "file").unwrap();
    let remote = dunce::simplified(&root)
        .to_string_lossy()
        .replace('\\', "/");
    let remote = if cfg!(windows) {
        format!("/{}{}", &remote[..1], &remote[2..])
    } else {
        remote
    };
    let http = reqwest::Client::new();
    let browse = |path: &str| {
        http.post(format!("{base}/api/projects/ssh-folders"))
            .json(&json!({"ssh_target":target, "ssh_remote_path":path}))
            .send()
    };
    let listing = successful_ssh_json(browse(&remote).await.unwrap()).await;
    let current = listing["current"].as_str().unwrap();
    assert!(current.ends_with("/browse root"));
    let child = format!("{current}/one folder");
    assert_eq!(
        listing["entries"],
        json!([{"name":"one folder", "path":child}])
    );
    assert_eq!(listing["truncated"], false);
    let nested = successful_ssh_json(browse(&child).await.unwrap()).await;
    assert_eq!(nested["parent"], current);
    assert_eq!(nested["current"], child);
    assert_eq!(nested["entries"], json!([]));
    assert_eq!(
        browse("../not-absolute").await.unwrap().status(),
        reqwest::StatusCode::BAD_REQUEST
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ssh_project_runs_local_acp_turns_and_integrates_remote_worktrees() {
    use mh_core::{Project, WsEvent};
    use std::path::Path;

    let (base, engine, server, temporary, paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let root = temporary.path().join("remote repository");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("conflict.txt"), "original").unwrap();
    std::fs::write(root.join("tracked.txt"), "original tracked").unwrap();
    std::fs::write(root.join("inline.txt"), "initial SSH text").unwrap();
    std::fs::write(root.join("fixture-ssh-resolution"), "executor").unwrap();
    std::fs::write(root.join("shared.bin"), b"before\0after\n").unwrap();
    init_git_repo(&root).await.unwrap();
    let original = mh_acp::get_head_sha(&root).await.unwrap();
    let branch = mh_acp::inspect_repo(&root).await.head_branch.unwrap();
    let remote_path = dunce::simplified(&root)
        .to_string_lossy()
        .replace('\\', "/");
    let remote_path = if cfg!(windows) {
        format!("/{}{}", &remote_path[..1], &remote_path[2..])
    } else {
        remote_path
    };
    std::fs::write(temporary.path().join(".ssh-fixture"), "").unwrap();
    let target = format!(
        "fixture-{}",
        hex::encode(temporary.path().to_string_lossy().as_bytes())
    );
    let location = json!({"kind":"ssh", "ssh_target":target, "ssh_remote_path":remote_path});
    let check = format!("{base}/api/projects/ssh-check");
    let untrusted: Value = http
        .post(&check)
        .json(&json!({"ssh_target":"untrusted-fixture","ssh_remote_path":remote_path}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        untrusted["error"]
            .as_str()
            .unwrap()
            .contains("Host key verification failed")
    );

    let attach = || {
        http.post(format!("{base}/api/projects"))
            .json(&location)
            .send()
    };
    if !mh_acp::virtual_worktrees::probe_vfs_driver()
        .available_for_test()
        .unwrap()
    {
        assert_eq!(
            attach().await.unwrap().status(),
            reqwest::StatusCode::CONFLICT
        );
        server.abort();
        return;
    }
    let probe = successful_ssh_json(http.post(check).json(&location).send().await.unwrap()).await;
    assert_eq!(probe["driver"]["available"], true);
    let attached = successful_ssh_json(attach().await.unwrap()).await;
    let project: Project = serde_json::from_value(attached["project"].clone()).unwrap();
    assert_eq!(project.kind, mh_core::ProjectKind::Ssh);
    let root_url = format!("{base}/api/projects/{}", project.id);
    let created = http.post(format!("{root_url}/sessions")).json(&json!({"title":"SSH fixture","orchestrator_member":"codex","permission_policy":"full_access"})).send().await.unwrap();
    let status = created.status();
    let created: Value = created.json().await.unwrap();
    assert!(status.is_success(), "{created}");
    let session: mh_core::Session = serde_json::from_value(created["session"].clone()).unwrap();
    let checkout = session
        .integration_wt_path
        .as_deref()
        .map(Path::new)
        .unwrap();
    let root_local = Path::new(&project.root_path);
    let integration = session.integration_branch.as_deref().unwrap();
    let left = engine
        .ensure_executor_checkout(&session, root_local, integration, "codex")
        .await
        .unwrap();
    let right = engine
        .ensure_executor_checkout(&session, root_local, integration, "claude")
        .await
        .unwrap();
    let control = temporary.path().join("ssh-control.log");
    assert_eq!(
        std::fs::read_to_string(&control)
            .unwrap()
            .matches("ls-tree -r -z --long")
            .count(),
        1
    );
    let (left_blob, right_blob) = tokio::join!(
        tokio::fs::read(left.path.join("shared.bin")),
        tokio::fs::read(right.path.join("shared.bin"))
    );
    assert_eq!(left_blob.unwrap(), b"before\0after\n");
    assert_eq!(right_blob.unwrap(), b"before\0after\n");
    assert_eq!(
        std::fs::read_to_string(temporary.path().join("ssh-blobs.log"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(
        paths
            .data_dir
            .join("cache/ssh-manifests")
            .join(&original)
            .is_file()
    );

    engine
        .config
        .write()
        .await
        .git
        .sync_idle_worktrees_after_merge = false;
    let inline_file = format!("{base}/api/sessions/{}/files/inline.txt", session.id);
    let current = successful_ssh_json(
        http.get(format!("{inline_file}?edit=true"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let updated = successful_ssh_json(
        http.put(&inline_file)
            .json(&json!({"content": "SSH edit", "expected_etag": current["etag"]}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(updated["commit"].as_str().is_some());
    assert_eq!(
        tokio::fs::read_to_string(checkout.join("inline.txt"))
            .await
            .unwrap(),
        "SSH edit"
    );
    assert_eq!(
        tokio::fs::read_to_string(root.join("inline.txt"))
            .await
            .unwrap(),
        "initial SSH text"
    );
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let mut events = engine.events_tx.subscribe();
    let pending = tokio::spawn({
        let engine = Arc::clone(&engine);
        let id = session.id.clone();
        async move {
            engine
                .execute_member_turn(
                    &id,
                    "parallel",
                    task_for(
                        "claude",
                        r#"[MOCK:WRITE path="conflict.txt" content="claude edit"] [MOCK:ASK_USER]"#,
                    ),
                    TurnPurpose::Normal,
                )
                .await
        }
    });
    let question = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.session_id == session.id
                && message.kind == MessageKind::UserQuestion
            {
                break message;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(right.path.join("conflict.txt")).unwrap(),
        "claude edit",
        "ACP write to the mount failed. Canonical target: {:?}. Turn activity: {:?}",
        dunce::canonicalize(right.path.join("conflict.txt")),
        engine
            .store
            .list_trajectory_events(question.turn_id.as_deref().unwrap())
            .unwrap(),
    );
    assert_eq!(
        std::fs::read_to_string(left.path.join("conflict.txt")).unwrap(),
        "original"
    );

    let session_url = format!("{base}/api/sessions/{}", session.id);
    let check_command =
        "test -f .git && test $(cat tracked.txt) = returned && printf 'remote check passed'";
    http.patch(&session_url)
        .json(&json!({"check_command_override": check_command}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let codex = task_for(
        "codex",
        r#"[MOCK:WRITE path="conflict.txt" content="codex edit"] [MOCK:SH cmd="test -f .git && test $(cat conflict.txt | cut -c1-5) = codex && printf returned > tracked.txt"]"#,
    );
    let (clean_turn, _) = tokio::time::timeout(
        FIXTURE_TIMEOUT,
        engine.execute_member_turn(&session.id, "clean", codex, TurnPurpose::Normal),
    )
    .await
    .unwrap()
    .unwrap();
    let remote_integration = root
        .join(".meta-harness/worktrees")
        .join(&session.id)
        .join("_integration");
    assert_eq!(
        std::fs::read_to_string(checkout.join("tracked.txt")).unwrap(),
        "returned",
        "The SSH broker command did not return its file change. Turn activity: {:?}",
        engine.store.list_trajectory_events(&clean_turn).unwrap(),
    );
    let fetched = http
        .get(format!("{session_url}/files/tracked.txt"))
        .send()
        .await
        .unwrap();
    let status = fetched.status();
    let body = fetched.text().await.unwrap();
    assert!(
        status.is_success(),
        "SSH mounted-file request failed with {status}: {body}"
    );
    assert_eq!(body, "returned");
    assert_eq!(
        std::fs::read_to_string(remote_integration.join("conflict.txt")).unwrap(),
        "codex edit"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("conflict.txt")).unwrap(),
        "original"
    );
    let check = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::GitCheckUpdated { check, .. } = events.recv().await.unwrap()
                && check.status != mh_core::GitCheckOutcome::Running
            {
                break check;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        check.status,
        mh_core::GitCheckOutcome::Passed,
        "{}",
        check.output_excerpt
    );
    assert!(check.output_excerpt.contains("remote check passed"));

    http.post(format!("{session_url}/questions/{}", question.id))
        .json(&json!({"action":"decline"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let resolved_check = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        let resolved_commit = loop {
            if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.session_id == session.id
                && message.chain_id == "parallel"
                && message.kind == MessageKind::MergeNotice
                && let Some(commit) = message.metadata["merged_sha"].as_str()
            {
                break commit.to_owned();
            }
        };
        loop {
            if let WsEvent::GitCheckUpdated { session_id, check } = events.recv().await.unwrap()
                && session_id == session.id
                && check.commit_sha == resolved_commit
                && check.status != mh_core::GitCheckOutcome::Running
            {
                break check;
            }
        }
    })
    .await
    .expect("the resolved integration commit should finish its post-merge check");
    assert_ne!(resolved_check.commit_sha, check.commit_sha);
    assert_eq!(
        resolved_check.status,
        mh_core::GitCheckOutcome::Passed,
        "{}",
        resolved_check.output_excerpt
    );
    assert_eq!(
        std::fs::read_to_string(remote_integration.join("conflict.txt")).unwrap(),
        "executor resolved"
    );
    assert!(
        engine
            .store
            .list_messages(&session.id, None, 100)
            .unwrap()
            .iter()
            .any(
                |message| message.metadata["executor_conflict_resolution"].is_object()
                    && message.content.contains("exited with 0")
            )
    );
    assert_eq!(mh_acp::get_head_sha(&root).await.unwrap(), original);
    let reviewed: Value = http
        .get(format!("{session_url}/diff"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reviewed["diff"]["project_checkout"]["head_sha"], original);
    assert!(
        reviewed["diff"]["unified_diff"]
            .as_str()
            .unwrap()
            .contains("executor resolved")
    );
    let response = http
        .post(format!("{session_url}/promote"))
        .json(&json!({"mode":"merge","expected_target_sha":original}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let promoted: Value = response.json().await.unwrap();
    assert!(status.is_success(), "{promoted}");
    assert_eq!(promoted["result"]["target_branch"], branch);
    assert_eq!(
        std::fs::read_to_string(root.join("conflict.txt")).unwrap(),
        "executor resolved"
    );
    assert_eq!(
        mh_acp::get_head_sha(&root).await.as_deref(),
        promoted["result"]["new_head_sha"].as_str()
    );
    // The interactive SSH connection must not hold the checkout's command lock.
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    let ws_url = session_url.replacen("http://", "ws://", 1);
    let (mut project_shell, _) = connect_async(format!("{ws_url}/pty?project_checkout=true"))
        .await
        .unwrap();
    assert_eq!(
        terminal_frame(&mut project_shell, "cwd").await["path"].as_str(),
        project.ssh_remote_path.as_deref()
    );
    wait_for_ssh_terminal_prompt(&mut project_shell).await;
    project_shell.close(None).await.unwrap();

    let (mut shell, _) = connect_async(format!("{ws_url}/pty")).await.unwrap();
    wait_for_ssh_terminal_prompt(&mut shell).await;
    let primary_tracked = std::fs::read(root.join("tracked.txt")).unwrap();
    let run: Value = tokio::time::timeout(Duration::from_secs(15), async {
        http
            .post(format!("{session_url}/run-command"))
            .json(&json!({"command":"printf via-http > tracked.txt; printf remote-stdout; printf remote-stderr >&2"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }).await.unwrap();
    assert_eq!(run["exit_code"], 0);
    assert_eq!(run["stdout"], "remote-stdout");
    assert_eq!(run["stderr"], "remote-stderr");
    assert_eq!(
        std::fs::read(checkout.join("tracked.txt")).unwrap(),
        b"via-http"
    );
    assert_eq!(
        std::fs::read(remote_integration.join("tracked.txt")).unwrap(),
        b"via-http"
    );
    assert_eq!(
        std::fs::read(root.join("tracked.txt")).unwrap(),
        primary_tracked
    );
    let probe = b"ssh-shell-remained-open";
    shell
        .send(Message::Ping(probe.as_slice().into()))
        .await
        .unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        while let Some(frame) = shell.next().await {
            match frame.unwrap() {
                Message::Pong(data) if data.as_ref() == probe => return,
                Message::Text(frame) => {
                    let frame: Value = serde_json::from_str(&frame).unwrap();
                    assert_ne!(frame["type"], "exit");
                    assert_ne!(frame["type"], "error", "{frame}");
                }
                _ => {}
            }
        }
        panic!("SSH shell did not remain open through the discrete command");
    })
    .await
    .unwrap();
    recovery_fixture_git(&remote_integration, &["switch", "-c", "ssh-temporary"]).await;
    let temporary_head = recovery_fixture_git(&remote_integration, &["rev-parse", "HEAD"]).await;
    recovery_fixture_git(&remote_integration, &["add", "tracked.txt"]).await;
    std::fs::write(
        remote_integration.join("tracked.txt"),
        "unstaged SSH recovery",
    )
    .unwrap();
    std::fs::write(
        remote_integration.join("untracked-recovery.txt"),
        "fresh SSH file",
    )
    .unwrap();
    let marker = std::fs::read_dir(remote_integration.parent().unwrap())
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.file_name().to_string_lossy().starts_with(".command-"))
        .expect("the interactive SSH shell must hold a PID marker")
        .path();
    let shell_pid = std::fs::read(&marker).unwrap();
    std::fs::write(&marker, "invalid pid\n").unwrap();
    let failed = http
        .patch(&session_url)
        .json(&json!({"archived":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(failed.status(), reqwest::StatusCode::CONFLICT);
    assert!(failed.text().await.unwrap().contains("Web Shell cleanup"));
    wait_for_terminal_disconnect(&mut shell).await;
    assert!(remote_integration.exists());
    assert!(
        engine
            .store
            .get_session(&session.id)
            .unwrap()
            .archived_at
            .is_none()
    );
    assert!(engine.has_open_workspace_shell(&session.id));

    std::fs::write(&marker, shell_pid).unwrap();
    let shell_trace_start = std::fs::metadata(&control).unwrap().len() as usize;
    assert!(engine.has_open_workspace_shell(&session.id));
    let archived = successful_ssh_json(
        http.patch(&session_url)
            .json(&json!({"archived":true}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(!engine.has_open_workspace_shell(&session.id));
    let ssh_trace = std::fs::read_to_string(&control).unwrap();
    let archive_trace = &ssh_trace[shell_trace_start..];
    let shell_cleanup = archive_trace
        .find("kill -TERM")
        .expect("missing SSH shell cleanup");
    let checkout_remove = archive_trace
        .find("'worktree' 'remove' '--force'")
        .expect("missing SSH checkout removal");
    assert!(shell_cleanup < checkout_remove);
    assert!(
        archived["harness_warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|message| message.contains("mh-recovered/")))
    );
    assert!(!remote_integration.exists());
    let managed = std::path::Path::new(&project.root_path);
    assert!(managed.exists());
    http.delete(format!("{base}/api/projects/{}", project.id))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(!managed.exists());
    assert_eq!(
        recovery_fixture_git(&root, &["rev-parse", "ssh-temporary"]).await,
        temporary_head
    );
    let recovered = recovery_fixture_git(
        &root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/mh-recovered/",
        ],
    )
    .await;
    let saved = recovered
        .lines()
        .find(|reference| reference.contains("/integration-"))
        .unwrap();
    assert_eq!(
        recovery_fixture_git(&root, &["show", &format!("{saved}^2:tracked.txt")]).await,
        "via-http"
    );
    assert_eq!(
        recovery_fixture_git(&root, &["show", &format!("{saved}:tracked.txt")]).await,
        "unstaged SSH recovery"
    );
    assert_eq!(
        recovery_fixture_git(
            &root,
            &["show", &format!("{saved}^3:untracked-recovery.txt")]
        )
        .await,
        "fresh SSH file"
    );
    assert!(root.join(".git").is_dir());
    assert_eq!(
        std::fs::read(root.join("tracked.txt")).unwrap(),
        primary_tracked
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn storage_cleanup_keeps_live_ssh_manifests_and_clears_them_when_unused() {
    let (base, _, server, temp, paths) = start_test_server_with_paths().await;
    let registered = temp.path().join("registered-ssh");
    std::fs::create_dir(&registered).unwrap();
    mh_acp::ssh_worktrees::register(
        &registered,
        "offline",
        "/remote/repo",
        std::path::Path::new(env!("CARGO_BIN_EXE_mh-test-fixture")),
        &paths.data_dir,
    )
    .unwrap();
    let manifest = paths.data_dir.join("cache/ssh-manifests/fixture");
    let unrelated = paths.data_dir.join("cache/temporary");
    std::fs::write(&manifest, "live manifest").unwrap();
    std::fs::write(&unrelated, "disposable cache").unwrap();
    let http = reqwest::Client::new();
    let cleanup = || async {
        http.post(format!("{base}/api/storage/cleanup"))
            .json(&json!({"action":"clear_caches"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
    };
    let cleaned: Value = cleanup().await.json().await.unwrap();
    assert_eq!(cleaned["result"]["cache_freed_bytes"], 16);
    assert_eq!(cleaned["result"]["retained_cache_bytes"], 13);
    assert_eq!(cleaned["storage"]["reclaimable_cache_bytes"], 0);
    assert_eq!(std::fs::read(&manifest).unwrap(), b"live manifest");
    assert!(!unrelated.exists());
    mh_acp::ssh_worktrees::unregister(&registered);
    let cleaned: Value = cleanup().await.json().await.unwrap();
    assert_eq!(cleaned["result"]["cache_freed_bytes"], 13);
    assert_eq!(cleaned["result"]["remaining_cache_bytes"], 0);
    assert!(!manifest.exists());
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ssh_checkout_round_trips_large_files_and_reconciles_interleaved_changes() {
    use mh_acp::ssh_worktrees::RemoteWorktree;
    use mh_core::Session;
    use std::path::Path;

    if !mh_acp::virtual_worktrees::probe_vfs_driver()
        .available_for_test()
        .unwrap()
    {
        return;
    }
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = temp.path().join("round trip");
    std::fs::create_dir_all(root.join("shape/child")).unwrap();
    std::fs::write(root.join("shape/child/original.txt"), "old").unwrap();
    std::fs::write(root.join("local-wins.txt"), "base").unwrap();
    std::fs::write(root.join("file-to-dir"), "old file").unwrap();
    std::fs::write(root.join(".gitignore"), "*.ignored\n").unwrap();
    init_git_repo(&root).await.unwrap();
    std::fs::write(temp.path().join(".ssh-fixture"), "").unwrap();
    let target = format!(
        "fixture-{}",
        hex::encode(temp.path().to_string_lossy().as_bytes())
    );
    let remote_path = dunce::simplified(&root)
        .to_string_lossy()
        .replace('\\', "/");
    let remote_path = if cfg!(windows) {
        format!("/{}{}", &remote_path[..1], &remote_path[2..])
    } else {
        remote_path
    };
    let client = reqwest::Client::new();
    let attached = successful_ssh_json(
        client
            .post(format!("{base}/api/projects"))
            .json(&json!({"kind":"ssh", "ssh_target": target, "ssh_remote_path":remote_path}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let project = attached["project"]["id"].as_str().unwrap();
    let response = successful_ssh_json(
        client
            .post(format!("{base}/api/projects/{project}/sessions"))
            .json(&json!({"title":"SSH transfer regression", "orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let session: Session = serde_json::from_value(response["session"].clone()).unwrap();
    let local = Path::new(session.integration_wt_path.as_ref().unwrap());
    let remote = root
        .join(".meta-harness/worktrees")
        .join(&session.id)
        .join("_integration");
    let checkout = mh_acp::ssh_worktrees::lookup(local).unwrap();
    let parent = local.parent().unwrap();
    let alias = parent
        .join("..")
        .join(parent.file_name().unwrap())
        .join(local.file_name().unwrap());
    assert!(Arc::ptr_eq(
        &checkout,
        &mh_acp::ssh_worktrees::lookup(&alias).unwrap()
    ));

    async fn run(checkout: &Arc<RemoteWorktree>, script: &str) -> Vec<u8> {
        let command = tokio::time::timeout(
            FIXTURE_TIMEOUT,
            checkout.prepare_command(Path::new(""), script, false),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(command.args.iter().any(|arg| arg == "-T"));
        assert!(!command.args.iter().any(|arg| arg == "-tt"));
        let result = tokio::process::Command::new(&command.program)
            .args(&command.args)
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        command.finish(false).await.unwrap();
        result.stdout
    }

    let binary: Vec<u8> = (0..=255).cycle().take(197_621).collect();
    let text = "large UTF-8 file — line\n".repeat(9_000);
    std::fs::write(local.join("binary.bin"), &binary).unwrap();
    std::fs::write(local.join("text.txt"), &text).unwrap();
    std::fs::write(local.join("empty.txt"), "").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("-target", local.join("link")).unwrap();
    run(&checkout, ":").await;
    assert_eq!(std::fs::read(remote.join("binary.bin")).unwrap(), binary);
    assert_eq!(
        std::fs::read_to_string(remote.join("text.txt")).unwrap(),
        text
    );
    assert_eq!(std::fs::read(remote.join("empty.txt")).unwrap(), b"");
    #[cfg(unix)]
    assert_eq!(
        std::fs::read_link(remote.join("link")).unwrap(),
        Path::new("-target")
    );
    std::fs::write(local.join("binary.bin"), b"truncated").unwrap();
    std::fs::write(local.join("text.txt"), "").unwrap();
    std::fs::remove_file(local.join("empty.txt")).unwrap();
    run(&checkout, ":").await;
    assert_eq!(
        std::fs::read(remote.join("binary.bin")).unwrap(),
        b"truncated"
    );
    assert_eq!(std::fs::read(remote.join("text.txt")).unwrap(), b"");
    assert!(!remote.join("empty.txt").exists());

    run(
        &checkout,
        r#"mkdir made; printf new > made/file; printf ignored > remote.ignored
        rm binary.bin shape/child/original.txt file-to-dir
        rmdir shape/child shape; printf replacement > shape
        mkdir file-to-dir; printf nested > file-to-dir/after"#,
    )
    .await;
    assert_eq!(std::fs::read(local.join("made/file")).unwrap(), b"new");
    assert!(!local.join("remote.ignored").exists());
    assert!(!local.join("binary.bin").exists());
    assert_eq!(std::fs::read(local.join("shape")).unwrap(), b"replacement");
    assert_eq!(
        std::fs::read(local.join("file-to-dir/after")).unwrap(),
        b"nested"
    );
    std::fs::remove_file(local.join("made/file")).unwrap();
    std::fs::remove_dir(local.join("made")).unwrap();
    run(&checkout, ":").await;
    assert!(!remote.join("made").exists());

    let shell = checkout
        .prepare_interactive(Path::new(""), ":")
        .await
        .unwrap();
    // A discrete command syncs and commits while the interactive reservation remains alive.
    run(
        &checkout,
        r#"printf committed > other.txt
        git add -- other.txt && git -c user.name=Test -c user.email=test@local commit -qm synced"#,
    )
    .await;
    let advanced = mh_acp::get_head_sha(local).await.unwrap();
    std::fs::write(local.join("local-wins.txt"), "local after shell launch").unwrap();
    std::fs::write(remote.join("local-wins.txt"), "remote shell edit").unwrap();
    std::fs::write(remote.join("shell-only.txt"), "shell edit").unwrap();
    let control = temp.path().join("ssh-control.log");
    let log_len = std::fs::metadata(&control).unwrap().len() as usize;
    shell.finish(false).await.unwrap();
    assert_eq!(
        std::fs::read(local.join("local-wins.txt")).unwrap(),
        b"local after shell launch"
    );
    assert_eq!(
        std::fs::read(local.join("other.txt")).unwrap(),
        b"committed"
    );
    assert_eq!(
        std::fs::read(local.join("shell-only.txt")).unwrap(),
        b"shell edit"
    );
    let log = std::fs::read_to_string(control).unwrap();
    assert!(
        log[log_len..]
            .lines()
            .any(|line| line.contains("'diff'") && line.contains(&advanced))
    );
    let write_chunks: Vec<_> = log
        .lines()
        .filter_map(|line| line.split_once("printf '%b' '"))
        .filter_map(|(_, tail)| tail.split_once("' >>").map(|(octal, _)| octal))
        .collect();
    assert!(write_chunks.len() > 16);
    assert!(write_chunks.iter().all(|chunk| chunk.len() <= 8 * 1024 * 5));

    let remote_parent = remote.parent().unwrap();
    let local_parent = local.parent().unwrap();
    let suffix = "11111111111111111111111111111111";
    for scratch in [
        format!(".command-{suffix}"),
        format!(".review-{suffix}"),
        format!(".review-{suffix}.lock"),
    ] {
        std::fs::write(remote_parent.join(scratch), "abandoned managed scratch").unwrap();
    }
    std::fs::write(remote_parent.join(".review-user-file"), "preserve remote").unwrap();
    std::fs::write(local_parent.join("user-file"), "preserve local").unwrap();
    drop(checkout);
    mh_acp::prune_session_worktree_checkouts(
        Path::new(attached["project"]["root_path"].as_str().unwrap()),
        &session.id,
    )
    .await
    .unwrap();
    assert!(!remote.exists());
    assert!(!local.exists());
    assert!(!local_parent.join(".vfs-upper").exists());
    assert_eq!(
        std::fs::read(local_parent.join("user-file")).unwrap(),
        b"preserve local"
    );
    assert_eq!(
        std::fs::read(remote_parent.join(".review-user-file")).unwrap(),
        b"preserve remote"
    );
    assert_eq!(std::fs::read_dir(remote_parent).unwrap().count(), 1);
    engine.supervisor.shutdown_all().await;
    server.abort();
}

fn task_for(target: &str, brief: &str) -> DispatchTaskSpec {
    DispatchTaskSpec {
        access: Default::default(),
        target: target.into(),
        model: None,
        effort: None,
        task_brief: brief.into(),
        mode: "parallel".into(),
    }
}

#[tokio::test]
async fn terminal_reconnect_replays_output_and_preserves_the_owned_shell() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite};
    use tungstenite::{Message, client::IntoClientRequest, http::header};

    type TerminalSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

    async fn frame(socket: &mut TerminalSocket) -> Value {
        while let Some(message) = socket.next().await {
            if let Message::Text(text) = message.unwrap() {
                let frame: Value = serde_json::from_str(&text).unwrap();
                if frame["data"]
                    .as_str()
                    .is_some_and(|data| data.contains("\x1b[6n"))
                {
                    input(socket, "\x1b[1;1R").await;
                }
                return frame;
            }
        }
        panic!("terminal socket closed before the expected frame");
    }

    async fn input(socket: &mut TerminalSocket, data: &str) {
        socket
            .send(Message::Text(
                json!({"type":"input", "data":data}).to_string().into(),
            ))
            .await
            .unwrap();
    }

    let (base, switch, auth, server) = start_test_server(true).await;
    let tmp = tempfile::tempdir().unwrap();
    let project = switch
        .store
        .upsert_project("Shell reconnect", tmp.path().to_str().unwrap(), false)
        .unwrap();
    let http = reqwest::Client::new();
    let session: Value = http
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .bearer_auth(&auth.token)
        .json(&json!({"members":[], "isolation_mode":"shared_cwd"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let path = format!(
        "/api/sessions/{}/pty",
        session["session"]["id"].as_str().unwrap()
    );
    let mut cookies = Vec::new();
    for _ in 0..2 {
        let response = http
            .post(format!("{base}/api/auth/session"))
            .json(&json!({"token":auth.token}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        cookies.push(
            response.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned(),
        );
    }
    let ws_base = base.replacen("http://", "ws://", 1);
    let request = |query: &str, cookie: &str| {
        let mut request = format!("{ws_base}{path}?{query}")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(header::COOKIE, cookie.parse().unwrap());
        request
            .headers_mut()
            .insert(header::ORIGIN, base.parse().unwrap());
        request
    };

    let mut stage = "opening the original terminal";
    let result = tokio::time::timeout(Duration::from_secs(25), async {
        let (mut original, _) = connect_async(request("resumable=true", &cookies[0]))
            .await
            .unwrap();
        let ready = frame(&mut original).await;
        assert_eq!(ready["type"], "ready");
        let id = ready["terminal"].as_str().unwrap();
        assert_eq!(frame(&mut original).await["type"], "cwd");
        stage = "waiting for the shell prompt";
        let mut prompt = String::new();
        let prompt_markers: &[&str] = if cfg!(windows) {
            &["\x1b]9;9;"]
        } else {
            &["$ ", "# ", "% ", "> "]
        };
        while !prompt_markers.iter().any(|marker| prompt.contains(marker)) {
            prompt.push_str(
                frame(&mut original).await["data"]
                    .as_str()
                    .unwrap_or_default(),
            );
        }
        let (set_state, detached_output, read_state) = if cfg!(windows) {
            (
                "$mhResume = 'shell-' + 'survived'; Write-Output ('before-' + 'drop')\r",
                "Write-Output ('armed-' + 'drop'); Start-Sleep -Milliseconds 500; Write-Output ('during-' + 'drop')\r",
                "Write-Output $mhResume\r",
            )
        } else {
            (
                "mh_resume=shell-; mh_resume=${mh_resume}survived; printf '%s%s\\n' before- drop\r",
                "printf '%s%s\\n' armed- drop; sleep 0.5; printf '%s%s\\n' during- drop\r",
                "printf '%s\\n' \"$mh_resume\"\r",
            )
        };
        stage = "waiting for the shell to set a variable";
        input(&mut original, set_state).await;
        let mut output = String::new();
        while !output.contains("before-drop") {
            let message = frame(&mut original).await;
            output.push_str(message["data"].as_str().unwrap_or_default());
        }
        input(&mut original, detached_output).await;
        // Let the shell acknowledge the input before disconnecting, including any PTY cursor query.
        output.clear();
        let after = loop {
            let message = frame(&mut original).await;
            output.push_str(message["data"].as_str().unwrap_or_default());
            if output.contains("armed-drop") {
                break message["seq"].as_u64().unwrap();
            }
        };
        drop(original);

        let query = format!("terminal={id}&after={after}");
        stage = "checking ownership and reconnecting";
        let (mut other_login, _) = connect_async(request(&query, &cookies[1])).await.unwrap();
        assert_eq!(frame(&mut other_login).await["type"], "gone");
        tokio::time::sleep(Duration::from_millis(850)).await;
        let (mut resumed, _) = connect_async(request(&query, &cookies[0])).await.unwrap();
        let mut output = String::new();
        loop {
            let message = frame(&mut resumed).await;
            if message["type"] == "ready" {
                assert_eq!(message["terminal"], id);
                break;
            }
            assert!(message["seq"].as_u64().unwrap() > after);
            output.push_str(message["data"].as_str().unwrap());
        }
        assert!(output.contains("during-drop"));
        stage = "reading the original shell variable";
        input(&mut resumed, read_state).await;
        output.clear();
        while !output.contains("shell-survived") {
            output.push_str(
                frame(&mut resumed).await["data"]
                    .as_str()
                    .unwrap_or_default(),
            );
        }

        stage = "closing the registered terminal";
        let closed = http
            .delete(format!("{base}{path}?terminal={id}"))
            .header(header::COOKIE, &cookies[0])
            .send()
            .await
            .unwrap();
        assert_eq!(closed.status(), reqwest::StatusCode::NO_CONTENT);
        stage = "waiting for the terminal socket to close";
        while let Some(Ok(message)) = resumed.next().await {
            if message.is_close() {
                break;
            }
        }
        stage = "checking that the closed terminal cannot be reattached";
        let (mut closed_shell, _) = connect_async(request(&query, &cookies[0])).await.unwrap();
        assert_eq!(frame(&mut closed_shell).await["type"], "gone");
    })
    .await;
    assert!(result.is_ok(), "timed out while {stage}");
    server.abort();
}

type TestTerminalSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn terminal_frame(socket: &mut TestTerminalSocket, expected: &str) -> Value {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        while let Some(message) = socket.next().await {
            if let Message::Text(text) = message.unwrap() {
                let frame: Value = serde_json::from_str(&text).unwrap();
                if frame["type"] == expected {
                    return frame;
                }
                assert_ne!(frame["type"], "error", "{frame}");
                assert_ne!(frame["type"], "exit", "{frame}");
            }
        }
        panic!("terminal closed before sending its {expected} frame");
    })
    .await
    .unwrap()
}

async fn wait_for_terminal_disconnect(socket: &mut TestTerminalSocket) {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        while let Some(Ok(message)) = socket.next().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
}

async fn wait_for_ssh_terminal_prompt(shell: &mut TestTerminalSocket) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let mut output = String::new();
    let ready = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        let mut cursor_replies = 0;
        while let Some(frame) = shell.next().await {
            if let Message::Text(frame) = frame.unwrap() {
                let frame: Value = serde_json::from_str(&frame).unwrap();
                assert_ne!(frame["type"], "error", "{frame}");
                assert_ne!(frame["type"], "exit", "{output:?}");
                if let Some(data) = frame["data"].as_str() {
                    output.push_str(data);
                    if output.contains("SSH_FIXTURE_READY") {
                        return;
                    }
                }
                let queries = output.matches("\x1b[6n").count();
                if queries > cursor_replies {
                    shell
                        .send(Message::Text(
                            json!({"type":"input","data":"\x1b[1;1R"})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                    cursor_replies = queries;
                }
            }
        }
        panic!("SSH shell closed before it was ready");
    })
    .await;
    assert!(
        ready.is_ok(),
        "SSH shell did not send a readiness marker: {output:?}"
    );
}

#[tokio::test]
async fn project_terminal_starts_in_the_primary_checkout() {
    use tokio_tungstenite::connect_async;

    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = dunce::canonicalize(temp.path()).unwrap().join("primary");
    std::fs::create_dir(&root).unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Primary checkout", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let created = successful_ssh_json(
        http.post(format!("{base}/api/projects/{}/sessions", project.id))
            .json(&json!({"title":"Checkout terminal", "orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let pty = format!(
        "{}/api/sessions/{sid}/pty",
        base.replacen("http://", "ws://", 1)
    );
    let (mut integration, _) = connect_async(&pty).await.unwrap();
    let integration_cwd = terminal_frame(&mut integration, "cwd").await;
    let (mut primary, _) = connect_async(format!("{pty}?project_checkout=true"))
        .await
        .unwrap();
    let primary_cwd = terminal_frame(&mut primary, "cwd").await;
    assert_eq!(primary_cwd["path"], root.to_str().unwrap());
    assert_eq!(
        integration_cwd["path"],
        created["session"]["integration_wt_path"]
    );
    assert_ne!(primary_cwd["path"], integration_cwd["path"]);
    successful_ssh_json(
        http.patch(format!("{base}/api/sessions/{sid}"))
            .json(&json!({"archived":true}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    wait_for_terminal_disconnect(&mut primary).await;
    wait_for_terminal_disconnect(&mut integration).await;
    assert!(root.join(".git").exists());
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_lifecycle_closes_only_the_selected_member_and_reaps_session_shells() {
    use tokio_tungstenite::connect_async;

    let (base, engine, server, _temp, paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created = successful_ssh_json(
        http.post(format!("{base}/api/sessions"))
            .json(&json!({"title":"PTY lifecycle", "orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let session = created["session"]["id"].as_str().unwrap();
    let endpoint = format!("{base}/api/sessions/{session}");
    let pty = format!("{}/pty", endpoint.replacen("http://", "ws://", 1));
    successful_ssh_json(
        http.post(format!("{endpoint}/members"))
            .json(&json!({"handle":"reviewer", "adapter_id":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let (mut integration, _) = connect_async(&pty).await.unwrap();
    let integration_cwd = terminal_frame(&mut integration, "cwd").await;
    let (mut member, _) = connect_async(format!("{pty}?target=reviewer"))
        .await
        .unwrap();
    let member_cwd = terminal_frame(&mut member, "cwd").await;
    assert_ne!(integration_cwd["path"], member_cwd["path"]);
    assert!(engine.has_open_workspace_shell(session));

    successful_ssh_json(
        http.delete(format!("{endpoint}/members/reviewer"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    wait_for_terminal_disconnect(&mut member).await;
    assert!(!std::path::Path::new(member_cwd["path"].as_str().unwrap()).exists());
    assert!(
        engine.has_open_workspace_shell(session),
        "member removal stopped the integration shell"
    );

    successful_ssh_json(
        http.patch(&endpoint)
            .json(&json!({"archived":true}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    wait_for_terminal_disconnect(&mut integration).await;
    assert!(!std::path::Path::new(integration_cwd["path"].as_str().unwrap()).exists());
    assert!(!engine.has_open_workspace_shell(session));

    successful_ssh_json(
        http.patch(&endpoint)
            .json(&json!({"archived":false}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let (mut detached, _) = connect_async(format!("{pty}?resumable=true"))
        .await
        .unwrap();
    let ready = terminal_frame(&mut detached, "ready").await;
    terminal_frame(&mut detached, "cwd").await;
    detached.close(None).await.unwrap();
    wait_for_terminal_disconnect(&mut detached).await;
    drop(detached);
    assert!(engine.has_open_workspace_shell(session));
    successful_ssh_json(http.delete(&endpoint).send().await.unwrap()).await;
    assert!(!engine.has_open_workspace_shell(session));
    assert!(!paths.standalone_session_root(session).exists());
    let terminal = ready["terminal"].as_str().unwrap();
    let (mut reattach, _) = connect_async(format!("{pty}?terminal={terminal}"))
        .await
        .unwrap();
    terminal_frame(&mut reattach, "gone").await;
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_lifecycle_fences_pending_upgrades_and_reopens_after_archive_failure() {
    use tokio_tungstenite::connect_async;

    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created = successful_ssh_json(
        http.post(format!("{base}/api/sessions"))
            .json(&json!({"title":"PTY admission", "orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let session = created["session"]["id"].as_str().unwrap();
    let endpoint = format!("{base}/api/sessions/{session}");
    let pty = format!("{}/pty", endpoint.replacen("http://", "ws://", 1));
    let runtime = engine.runtime(session).await.unwrap();
    let fence = runtime.lifecycle_lock.lock().await;
    let (mut pending, _) = tokio::time::timeout(FIXTURE_TIMEOUT, connect_async(&pty))
        .await
        .unwrap()
        .unwrap();
    assert!(!engine.has_open_workspace_shell(session));
    // Publish the state transition while still holding the same fence used by
    // the real archive route. The WebSocket upgraded, but cannot start a PTY.
    engine
        .store
        .patch_session(
            session,
            mh_store::PatchSessionParams {
                archived_at: Some(Some(1)),
                ..Default::default()
            },
        )
        .unwrap();
    drop(fence);
    assert!(
        terminal_frame(&mut pending, "error").await["message"]
            .as_str()
            .unwrap()
            .contains("Restore")
    );
    assert!(!engine.has_open_workspace_shell(session));
    engine
        .store
        .patch_session(
            session,
            mh_store::PatchSessionParams {
                archived_at: Some(None),
                ..Default::default()
            },
        )
        .unwrap();

    let (mut live, _) = connect_async(&pty).await.unwrap();
    let cwd = terminal_frame(&mut live, "cwd").await;
    let pointer = std::path::Path::new(cwd["path"].as_str().unwrap()).join(".git");
    let original = std::fs::read(&pointer).unwrap();
    std::fs::write(&pointer, "invalid Git metadata pointer\n").unwrap();
    let failed = http
        .patch(&endpoint)
        .json(&json!({"archived":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        failed.status(),
        reqwest::StatusCode::CONFLICT,
        "{}",
        failed.text().await.unwrap()
    );
    wait_for_terminal_disconnect(&mut live).await;
    assert!(!engine.has_open_workspace_shell(session));
    assert!(
        engine
            .store
            .get_session(session)
            .unwrap()
            .archived_at
            .is_none()
    );
    std::fs::write(pointer, original).unwrap();

    let (mut reopened, _) = connect_async(&pty).await.unwrap();
    terminal_frame(&mut reopened, "cwd").await;
    successful_ssh_json(http.delete(&endpoint).send().await.unwrap()).await;
    wait_for_terminal_disconnect(&mut reopened).await;
    assert!(!engine.has_open_workspace_shell(session));
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_lifecycle_project_delete_and_bulk_cleanup_close_shells() {
    use tokio_tungstenite::connect_async;

    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let root = temp.path().join("shared-folder");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("source.txt"), "keep project files").unwrap();
    let project = engine
        .store
        .upsert_project("Shared PTY", root.to_str().unwrap(), false)
        .unwrap();
    for bulk in [true, false] {
        let created = successful_ssh_json(
            http.post(format!("{base}/api/projects/{}/sessions", project.id))
                .json(&json!({"title":"Session shell", "isolation_mode":"shared_cwd"}))
                .send()
                .await
                .unwrap(),
        )
        .await;
        let session = created["session"]["id"].as_str().unwrap();
        let (mut shell, _) = connect_async(format!(
            "{}/api/sessions/{session}/pty",
            base.replacen("http://", "ws://", 1)
        ))
        .await
        .unwrap();
        terminal_frame(&mut shell, "cwd").await;
        assert!(engine.has_open_workspace_shell(session));

        let response = if bulk {
            // Model an archived record that already has a live shell so the bulk
            // path must still ask the registry to stop it before deletion.
            engine
                .store
                .patch_session(
                    session,
                    mh_store::PatchSessionParams {
                        archived_at: Some(Some(1)),
                        ..Default::default()
                    },
                )
                .unwrap();
            http.post(format!("{base}/api/storage/cleanup"))
                .json(&json!({"action":"delete_archived"}))
                .send()
                .await
                .unwrap()
        } else {
            http.delete(format!("{base}/api/projects/{}", project.id))
                .send()
                .await
                .unwrap()
        };
        successful_ssh_json(response).await;
        wait_for_terminal_disconnect(&mut shell).await;
        assert!(!engine.has_open_workspace_shell(session));
        assert!(engine.store.get_session(session).is_err());
        assert_eq!(
            std::fs::read(root.join("source.txt")).unwrap(),
            b"keep project files"
        );
    }
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn clones_local_repository_into_new_and_existing_empty_project_folders() {
    let (base, engine, server, tmp, _) = start_test_server_with_paths().await;
    let source = tmp.path().join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("README.md"), "# Clone demo\n").unwrap();
    init_git_repo(&source).await.unwrap();
    let existing_empty = tmp.path().join("existing-empty");
    std::fs::create_dir(&existing_empty).unwrap();
    let nonempty = tmp.path().join("existing-files");
    std::fs::create_dir(&nonempty).unwrap();
    std::fs::write(nonempty.join("README.md"), "keep this file").unwrap();
    let client = reqwest::Client::new();
    let clone = |source: &std::path::Path, destination: &std::path::Path| {
        client
            .post(format!("{base}/api/projects/clone"))
            .json(&json!({"source": source, "destination": destination}))
            .send()
    };

    for into in [tmp.path().join("new clone"), existing_empty] {
        let result: Value = clone(&source, &into)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(result["project"]["is_git_repo"], true);
        let readme = std::fs::read_to_string(into.join("README.md")).unwrap();
        assert_eq!(readme.lines().collect::<Vec<_>>(), ["# Clone demo"]);
        assert!(into.join(".git").is_dir());
        assert!(!into.read_dir().unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".mh-clone-")
        }));
    }
    assert_eq!(
        clone(&source, &nonempty).await.unwrap().status(),
        reqwest::StatusCode::CONFLICT
    );
    assert_eq!(
        std::fs::read_to_string(nonempty.join("README.md")).unwrap(),
        "keep this file"
    );
    let invalid_source = tmp.path().join("not-a-repository");
    std::fs::create_dir(&invalid_source).unwrap();
    let failed_destination = tmp.path().join("failed-clone");
    assert_eq!(
        clone(&invalid_source, &failed_destination)
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );
    assert!(!failed_destination.exists());
    assert_eq!(engine.store.recent_projects().unwrap().len(), 2);
    server.abort();
}

#[tokio::test]
async fn remote_clone_requires_auth_and_rejects_destinations_outside_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let (base, engine, auth, server) = start_server_with_root(true, Some(workspace.clone())).await;
    let outside = temp.path().join("outside");
    let client = reqwest::Client::new();
    let request = || {
        client.post(format!("{base}/api/projects/clone")).json(
            &json!({"source": "https://example.invalid/owner/repo.git", "destination": outside}),
        )
    };
    assert_eq!(
        request().send().await.unwrap().status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request()
            .bearer_auth(&auth.token)
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::FORBIDDEN
    );
    assert!(!outside.exists());
    assert!(engine.store.recent_projects().unwrap().is_empty());
    server.abort();
}

#[tokio::test]
async fn project_deletion_cleans_up_a_concurrent_fork_and_reports_preserved_files() {
    let (base, engine, server, tmp, _) = start_test_server_with_paths().await;
    let repo = tmp.path().join("delete-project");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(repo.join("user.txt"), "primary checkout").unwrap();
    init_git_repo(&repo).await.unwrap();
    let project = engine
        .store
        .upsert_project("Project", repo.to_str().unwrap(), true)
        .unwrap();
    let client = reqwest::Client::new();
    let created: Value = client
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"members":[]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let source = created["session"]["id"].as_str().unwrap();
    let runtime = engine.runtime(source).await.unwrap();
    let git_lock = runtime.git_merge_lock.lock().await;
    let forking = tokio::spawn({
        let engine = Arc::clone(&engine);
        let id = source.to_owned();
        async move { engine.fork_group_chat(&id).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while runtime.lifecycle_lock.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let note = repo
        .join(".meta-harness/worktrees")
        .join(source)
        .join("notes.txt");
    std::fs::write(&note, "preserve this").unwrap();
    let deleting = tokio::spawn(
        client
            .delete(format!("{base}/api/projects/{}", project.id))
            .send(),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while engine.workspace_paths_lock.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(git_lock);
    let fork = forking.await.unwrap().unwrap();
    let response = successful_ssh_json(deleting.await.unwrap().unwrap()).await;
    assert_eq!(response["deleted"], true);
    assert!(
        response["harness_warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry.as_str().unwrap().contains(source))
    );
    assert!(*runtime.cancel_epoch.read().await > 0);
    assert!(engine.get_runtime(source).await.is_none());
    assert!(engine.get_runtime(&fork.id).await.is_none());
    assert!(matches!(
        engine.runtime(&fork.id).await,
        Err(SwitchError::NotFound(_))
    ));
    assert!(engine.get_runtime(&fork.id).await.is_none());
    assert!(engine.store.get_project(&project.id).is_err());
    assert!(engine.store.get_session(&fork.id).is_err());
    assert!(!std::path::Path::new(fork.integration_wt_path.as_deref().unwrap()).exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("user.txt")).unwrap(),
        "primary checkout"
    );
    assert_eq!(std::fs::read_to_string(note).unwrap(), "preserve this");
    server.abort();
}

#[tokio::test]
async fn failed_member_insert_rolls_back_the_session_and_its_new_workspace() {
    let (base, engine, server, tmp, paths) = start_test_server_with_paths().await;
    let repo = tmp.path().join("atomic-creation");
    std::fs::create_dir(&repo).unwrap();
    init_git_repo(&repo).await.unwrap();
    let preserved = mh_acp::ensure_session_integration_worktree(&repo, "existing")
        .await
        .unwrap();
    let project = engine
        .store
        .upsert_project("Project", repo.to_str().unwrap(), true)
        .unwrap();
    let sqlite = rusqlite::Connection::open(paths.db_path()).unwrap();
    sqlite.execute_batch(
        "CREATE TRIGGER reject_test_member BEFORE INSERT ON session_members WHEN NEW.handle = 'second'
         BEGIN SELECT RAISE(FAIL, 'injected member failure'); END;"
    ).unwrap();
    let client = reqwest::Client::new();
    for url in [
        format!("{base}/api/projects/{}/sessions", project.id),
        format!("{base}/api/sessions"),
    ] {
        let result = client
            .post(url)
            .json(&json!({"members":[
                {"handle":"first","adapter_id":"codex"},
                {"handle":"second","adapter_id":"claude"}
            ]}))
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), reqwest::StatusCode::INTERNAL_SERVER_ERROR);
        assert!(
            result
                .text()
                .await
                .unwrap()
                .contains("injected member failure")
        );
    }
    assert!(engine.store.list_sessions(None, true).unwrap().is_empty());
    assert_eq!(
        sqlite
            .query_row("SELECT count(*) FROM session_members", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(
        std::fs::read_dir(&paths.workspaces_dir)
            .unwrap()
            .next()
            .is_none()
    );
    let remaining = std::fs::read_dir(repo.join(".meta-harness/worktrees"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(remaining, [std::ffi::OsString::from("existing")]);
    let branches = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args([
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads/mh/",
        ])
        .output()
        .unwrap();
    assert!(branches.status.success());
    assert_eq!(
        String::from_utf8(branches.stdout).unwrap().trim(),
        preserved.branch
    );
    assert!(preserved.path.is_dir());
    server.abort();
}

#[tokio::test]
async fn isolated_sessions_recognize_persisted_root_aliases_and_reject_aliased_subfolders() {
    let (base, engine, server, tmp, _) = start_test_server_with_paths().await;
    let repo = tmp.path().join("project");
    let component = repo.join("component");
    std::fs::create_dir_all(&component).unwrap();
    init_git_repo(&repo).await.unwrap();
    #[cfg(unix)]
    let alias = {
        let alias = tmp.path().join("linked-project");
        std::os::unix::fs::symlink(&repo, &alias).unwrap();
        alias
    };
    #[cfg(windows)]
    let alias = component.join("..");

    let http = reqwest::Client::new();
    for (path, expected) in [
        (alias.clone(), reqwest::StatusCode::OK),
        (alias.join("component"), reqwest::StatusCode::BAD_REQUEST),
    ] {
        let project = engine
            .store
            .upsert_project("Saved project", path.to_str().unwrap(), true)
            .unwrap();
        let response = http
            .post(format!("{base}/api/projects/{}/sessions", project.id))
            .json(&json!({"members":[], "isolation_mode":"worktree_per_member"}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap();
        assert_eq!(status, expected, "{body}");
        if status.is_success() {
            assert_eq!(body["session"]["isolation_mode"], "worktree_per_member");
            let checkout =
                std::path::Path::new(body["session"]["integration_wt_path"].as_str().unwrap());
            assert!(checkout.starts_with(dunce::canonicalize(&repo).unwrap()));
            assert!(checkout.join(".git").is_file());
        } else {
            assert!(
                body["error"]
                    .as_str()
                    .unwrap()
                    .contains("Open its root folder")
            );
        }
    }
    server.abort();
}

#[tokio::test]
async fn failed_worktree_setup_keeps_project_sessions_out_of_the_primary_checkout() {
    let (base, engine, server, tmp, _) = start_test_server_with_paths().await;
    let repo = tmp.path().join("project");
    std::fs::create_dir(&repo).unwrap();
    init_git_repo(&repo).await.unwrap();
    let http = reqwest::Client::new();
    let subfolder = repo.join("component");
    std::fs::create_dir(&subfolder).unwrap();
    std::fs::create_dir(subfolder.join(".git")).unwrap();
    let nested = http
        .post(format!("{base}/api/projects"))
        .json(&json!({"root_path": subfolder}))
        .send()
        .await
        .unwrap();
    assert_eq!(nested.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        nested.json::<Value>().await.unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("root folder")
    );
    let project = engine
        .store
        .upsert_project("Project", repo.to_str().unwrap(), true)
        .unwrap();
    std::fs::write(repo.join(".meta-harness"), "existing file").unwrap();
    let url = format!("{base}/api/projects/{}/sessions", project.id);
    let response = http.post(&url).json(&json!({})).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::CONFLICT);
    assert!(
        engine
            .store
            .list_sessions(Some(&project.id), true)
            .unwrap()
            .is_empty()
    );

    let shared: Value = http
        .post(&url)
        .json(&json!({"isolation_mode":"shared_cwd"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(shared["session"]["isolation_mode"], "shared_cwd");
    assert_eq!(
        std::fs::read_to_string(repo.join(".meta-harness")).unwrap(),
        "existing file"
    );
    engine.config.write().await.git.isolation_mode = "shared_cwd".into();
    let configured: Value = http
        .post(&url)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(configured["session"]["isolation_mode"], "shared_cwd");
    let explicit = http
        .post(&url)
        .json(&json!({"isolation_mode":"worktree_per_member"}))
        .send()
        .await
        .unwrap();
    assert_eq!(explicit.status(), reqwest::StatusCode::CONFLICT);
    server.abort();
}

#[tokio::test]
async fn fork_copies_transcript_and_preserves_supported_native_contexts_in_new_worktrees() {
    let (base, engine, server, tmp, _) = start_test_server_with_paths().await;
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let http = reqwest::Client::new();
    let repo = tmp.path().join("fork-project");
    std::fs::create_dir(&repo).unwrap();
    init_git_repo(&repo).await.unwrap();
    let project: Value = http
        .post(format!("{base}/api/projects"))
        .json(&json!({"root_path":repo}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let project_id = project["project"]["id"].as_str().unwrap();
    let sessions_url = format!("{base}/api/projects/{project_id}/sessions");
    let source: Value = http
        .post(&sessions_url)
        .json(&json!({"title":"Source chat","orchestrator_member":"antigravity"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let source_id = source["session"]["id"].as_str().unwrap();
    for (target, purpose) in [
        ("codex", TurnPurpose::Normal),
        ("antigravity", TurnPurpose::OrchestratorTriage),
    ] {
        engine
            .execute_member_turn(
                source_id,
                "ch_fixture",
                DispatchTaskSpec {
                    access: Default::default(),
                    target: target.into(),
                    task_brief: "[MOCK:REPLY text=\"Before the fork\"]".into(),
                    model: None,
                    effort: None,
                    mode: "parallel".into(),
                },
                purpose,
            )
            .await
            .unwrap();
    }
    let file = mh_core::ChatAttachment {
        id: "att_fixture_fork".into(),
        filename: "notes.txt".into(),
        mime_type: "text/plain".into(),
        bytes: b"reference notes".to_vec(),
        text_excerpt: Some("reference notes".into()),
    };
    let attached = engine
        .store
        .append_message_with_attachments(
            mh_store::NewMessageParams {
                id: None,
                session_id: source_id.into(),
                chain_id: "attachment_fixture".into(),
                parent_msg_id: None,
                sender_kind: mh_core::SenderKind::User,
                sender_id: "user".into(),
                recipients: vec![],
                kind: MessageKind::Text,
                content: String::new(),
                turn_id: None,
                metadata: json!({}),
            },
            &[],
            &[(file, "digest".into())],
        )
        .unwrap();
    let (prompt, _) = engine
        .store
        .list_prompt_messages(source_id, Some(attached.seq - 1), 10)
        .unwrap();
    assert_eq!(prompt[0].id, attached.id);
    http.patch(format!("{base}/api/sessions/{source_id}"))
        .json(&json!({"pinned":true,"guidance_mode":"interrupt"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    engine
        .config
        .write()
        .await
        .adapters
        .get_mut("antigravity")
        .unwrap()
        .args
        .push("--no-fork".into());
    let response = http
        .post(format!("{base}/api/sessions/{source_id}/fork"))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let fork: Value = response.json().await.unwrap();
    assert!(status.is_success(), "fork returned {status}: {fork}");
    let fork_id = fork["session"]["id"].as_str().unwrap();
    assert!(
        engine
            .store
            .provision_default_member(fork_id, "later", "Later")
            .unwrap()
            .is_none()
    );
    assert_eq!(fork["session"]["forked_from"], source_id);
    assert_eq!(fork["session"]["pinned"], false);
    assert_eq!(fork["session"]["guidance_mode"], "interrupt");
    assert_eq!(
        engine.store.list_sessions(Some(project_id), false).unwrap()[0].id,
        source_id
    );
    for handle in ["codex", "antigravity"] {
        let original = engine.store.get_member(source_id, handle).unwrap();
        let copied = engine.store.get_member(fork_id, handle).unwrap();
        assert_ne!(original.worktree_path, copied.worktree_path);
        let original_acp = original.acp_session_id.unwrap();
        if handle == "antigravity" {
            assert!(copied.acp_session_id.is_none());
            assert_eq!(copied.last_seen_msg_seq, 0);
            continue;
        }
        let copied_acp = copied.acp_session_id.unwrap();
        assert!(copied_acp.starts_with("fork_"));
        assert!(copied_acp.ends_with(&original_acp));
    }
    let original = engine.store.list_messages(source_id, None, 50).unwrap();
    let copied = engine.store.list_messages(fork_id, None, 50).unwrap();
    assert!(!original.is_empty());
    assert_eq!(original.len() + 1, copied.len());
    assert!(
        copied
            .last()
            .unwrap()
            .content
            .contains("@antigravity will start a fresh harness conversation")
    );
    for (original, copied) in original.iter().zip(&copied) {
        assert_eq!(original.content, copied.content);
        assert_ne!(original.id, copied.id);
        if let Some(turn_id) = &copied.turn_id {
            assert_eq!(
                engine.store.get_trajectory(turn_id).unwrap().session_id,
                fork_id
            );
        }
    }
    let copy = copied
        .iter()
        .find(|row| row.metadata["attachments"].is_array())
        .unwrap();
    let copied_attachment = copy.metadata["attachments"][0]["id"].as_str().unwrap();
    assert_ne!(copied_attachment, "att_fixture_fork");
    let url = format!(
        "{base}/api/sessions/{fork_id}/messages/{}/attachments/{copied_attachment}",
        copy.id
    );
    let downloaded = http
        .get(url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(downloaded.headers()["content-disposition"], "attachment");
    assert_eq!(downloaded.headers()["x-content-type-options"], "nosniff");
    assert_eq!(downloaded.text().await.unwrap(), "reference notes");
    assert!(
        engine
            .store
            .attachment_page(source_id, copied_attachment, 0, 8)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        engine
            .store
            .attachment_page(fork_id, copied_attachment, 1, 4)
            .unwrap()
            .unwrap()["next_offset_bytes"],
        5
    );
    let anchor = &original[0];
    let earlier = successful_ssh_json(
        http.post(format!(
            "{base}/api/sessions/{source_id}/fork?through_seq={}",
            anchor.seq
        ))
        .send()
        .await
        .unwrap(),
    )
    .await;
    let earlier_id = earlier["session"]["id"].as_str().unwrap();
    let earlier_messages = engine.store.list_messages(earlier_id, None, 50).unwrap();
    assert_eq!(earlier_messages.len(), 1);
    assert_eq!(earlier_messages[0].content, anchor.content);
    assert!(
        engine
            .store
            .list_members(earlier_id)
            .unwrap()
            .iter()
            .all(|member| { member.acp_session_id.is_none() && member.last_seen_msg_seq == 0 })
    );
    let forked_member = engine.store.get_member(fork_id, "codex").unwrap();
    engine
        .execute_member_turn(
            fork_id,
            "ch_fork_followup",
            DispatchTaskSpec {
                access: Default::default(),
                target: "codex".into(),
                task_brief: "[MOCK:REPLY text=\"Only in the fork\"]".into(),
                model: None,
                effort: None,
                mode: "parallel".into(),
            },
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    assert_eq!(
        engine
            .store
            .get_member(fork_id, "codex")
            .unwrap()
            .acp_session_id,
        forked_member.acp_session_id
    );
    engine
        .execute_member_turn(
            fork_id,
            "fork_fresh",
            DispatchTaskSpec {
                access: Default::default(),
                target: "antigravity".into(),
                task_brief: "[MOCK:REPLY text=\"Using forked history\"]".into(),
                model: None,
                effort: None,
                mode: "parallel".into(),
            },
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let fresh = engine
        .store
        .get_member(fork_id, "antigravity")
        .unwrap()
        .acp_session_id
        .unwrap();
    assert_ne!(
        engine
            .store
            .get_member(source_id, "antigravity")
            .unwrap()
            .acp_session_id
            .as_deref(),
        Some(fresh.as_str())
    );
    assert_eq!(
        engine
            .store
            .list_messages(source_id, None, 50)
            .unwrap()
            .len(),
        original.len()
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn interrupt_guidance_cancels_only_the_addressed_agent() {
    assert_only_addressed_agent_is_cancelled(false).await;
}

#[tokio::test]
async fn stop_agent_cancels_only_the_addressed_agent() {
    assert_only_addressed_agent_is_cancelled(true).await;
}

async fn assert_only_addressed_agent_is_cancelled(use_stop_endpoint: bool) {
    let (base, engine, server, _tmp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title":"Guidance fixture","orchestrator_member":"antigravity"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    if !use_stop_endpoint {
        http.patch(format!("{base}/api/sessions/{sid}"))
            .json(&json!({"guidance_mode":"interrupt"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let messages = format!("{base}/api/sessions/{sid}/messages");
    http.post(&messages)
        .json(&json!({"content":"@codex [MOCK:ASK_USER]"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    http.post(&messages)
        .json(&json!({"content":"@antigravity [MOCK:ASK_USER]"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let questions = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let questions: Vec<_> = engine
                .store
                .list_messages(sid, None, 20)
                .unwrap()
                .into_iter()
                .filter(|message| message.kind == MessageKind::UserQuestion)
                .collect();
            if questions.len() == 2 {
                break questions;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    if use_stop_endpoint {
        let result = http
            .post(format!("{base}/api/sessions/{sid}/cancel"))
            .json(&json!({"handle":"codex"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(result.json::<Value>().await.unwrap()["cancelled"], true);
        for question in &questions {
            let expected = if question.sender_id == "codex" {
                "cancel"
            } else {
                "pending"
            };
            assert_eq!(
                engine.store.get_message(&question.id).unwrap().metadata["question_state"],
                expected
            );
        }
    }
    http.post(&messages)
        .json(&json!({"content":"@codex [MOCK:REPLY text=\"New guidance received\"]"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if engine
                .store
                .list_messages(sid, None, 20)
                .unwrap()
                .iter()
                .any(|message| {
                    message.sender_id == "codex"
                        && message.content == "New guidance received"
                        && message.metadata["turn_complete"] == true
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    for question in questions {
        let expected = if question.sender_id == "codex" {
            "cancel"
        } else {
            "pending"
        };
        assert_eq!(
            engine.store.get_message(&question.id).unwrap().metadata["question_state"],
            expected
        );
    }
    engine.cancel_all_in_session(sid).await;
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn agents_can_wait_for_native_and_mcp_answers_and_stop_cancels_questions() {
    let (base, engine, server, _tmp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title":"Question fixture","orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let messages_url = format!("{base}/api/sessions/{sid}/messages");
    let mut last_seq = 0;
    for (prompt, answer, expected) in [
        (
            "@codex [MOCK:ASK_USER]",
            json!({"action":"accept","content":{"strategy":"Balanced"}}),
            "Balanced",
        ),
        (
            r#"@codex [MOCK:MCP tool="user_ask_question" args={"question":"What budget should I use?"}]"#,
            json!({"action":"accept","content":{"answer":"Use the small budget"}}),
            "Use the small budget",
        ),
        ("@codex [MOCK:ASK_USER]", Value::Null, ""),
    ] {
        http.post(&messages_url)
            .json(&json!({"content":prompt}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let question = tokio::time::timeout(FIXTURE_TIMEOUT, async {
            loop {
                if let Some(question) = engine
                    .store
                    .list_messages(sid, None, 12)
                    .unwrap()
                    .into_iter()
                    .find(|message| {
                        message.seq > last_seq && message.kind == MessageKind::UserQuestion
                    })
                {
                    break question;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        last_seq = question.seq;
        assert_eq!(question.metadata["question_state"], "pending");
        let saved: Value = http
            .get(&messages_url)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            saved["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["id"] == question.id
                    && message["metadata"]["question_state"] == "pending")
        );
        if answer.is_null() {
            http.post(format!("{base}/api/sessions/{sid}/cancel"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            assert_eq!(
                engine.store.get_message(&question.id).unwrap().metadata["question_state"],
                "cancel"
            );
            continue;
        }
        let url = format!("{base}/api/sessions/{sid}/questions/{}", question.id);
        let invalid = http
            .post(&url)
            .json(&json!({"action":"accept", "content":{}}))
            .send()
            .await
            .unwrap();
        assert_eq!(invalid.status(), reqwest::StatusCode::BAD_REQUEST);
        http.post(&url)
            .json(&answer)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let resolved = engine
            .store
            .list_unseen_deltas(sid, question.seq, 50)
            .unwrap();
        let updated = resolved
            .iter()
            .find(|message| message.id == question.id)
            .unwrap();
        assert_eq!(updated.metadata["answer"], answer["content"]);
        let turn: Value = http
            .get(format!(
                "{base}/api/trajectories/{}",
                question.turn_id.as_deref().unwrap()
            ))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let resolved = turn["resolved_questions"].as_array().unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0]["id"], question.id);
        assert_eq!(resolved[0]["metadata"]["answer"], answer["content"]);
        tokio::time::timeout(FIXTURE_TIMEOUT, async {
            loop {
                if engine
                    .store
                    .list_messages(sid, None, 12)
                    .unwrap()
                    .iter()
                    .any(|message| {
                        message.seq > question.seq
                            && message.sender_id == "codex"
                            && message.content.contains(expected)
                            && message.metadata["turn_complete"] == true
                    })
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
    }
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn codex_transport_recovery_stays_in_steps_and_exhausted_recovery_is_resumable() {
    let (base, engine, server, tmp, _) = start_test_server_with_paths().await;
    let command = tmp
        .path()
        .join(format!("codex-acp{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_mh-test-fixture"), &command).unwrap();
    engine
        .config
        .write()
        .await
        .adapters
        .get_mut("codex")
        .unwrap()
        .command = command.display().to_string();
    let created: Value = reqwest::Client::new()
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title":"Transport fixture","orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let worktree =
        std::path::Path::new(created["session"]["integration_wt_path"].as_str().unwrap());
    std::fs::write(worktree.join("mock-startup-disconnect-once"), []).unwrap();
    let task = |brief: &str| DispatchTaskSpec {
        access: Default::default(),
        target: "codex".into(),
        model: None,
        effort: None,
        task_brief: brief.into(),
        mode: "parallel".into(),
    };
    let (turn, reply) = engine
        .execute_member_turn(
            sid,
            "recovered",
            task("[MOCK:CODEX_TRANSPORT]"),
            TurnPurpose::OrchestratorTriage,
        )
        .await
        .unwrap();
    assert_eq!(reply, "Connection restored.");
    let connection_steps = engine.store.list_trajectory_events(&turn).unwrap();
    assert_eq!(
        connection_steps
            .iter()
            .filter(|event| event.payload["kind"] == "network")
            .count(),
        2
    );
    let result = engine
        .execute_member_turn(
            sid,
            "lost",
            task("[MOCK:CODEX_TRANSPORT] [MOCK:NETWORK_UNRECOVERED]"),
            TurnPurpose::Normal,
        )
        .await;
    assert!(matches!(
        result,
        Err(SwitchError::Acp(mh_acp::AcpError::Network(_)))
    ));
    let messages = engine.store.list_messages(sid, None, 10).unwrap();
    assert!(
        messages
            .iter()
            .all(|message| !message.content.contains("Falling back from WebSockets"))
    );
    assert_eq!(messages.last().unwrap().metadata["error_reason"], "network");
    assert!(messages.last().unwrap().turn_id.is_some());
    assert_eq!(engine.supervisor.active_process_count().await, 0);
    server.abort();
}

#[tokio::test]
async fn antigravity_model_diagnostic_fails_the_turn_and_retires_its_client() {
    let (base, switch, server, tmp, _paths) = start_test_server_with_paths().await;
    let agy = tmp
        .path()
        .join(format!("agy{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_mh-test-fixture"), &agy).unwrap();
    switch
        .config
        .write()
        .await
        .adapters
        .get_mut("antigravity")
        .unwrap()
        .command = agy.display().to_string();
    let created: Value = reqwest::Client::new().post(format!("{base}/api/sessions"))
        .json(&json!({ "title": "Antigravity model diagnostic", "orchestrator_member": "antigravity" }))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let task = |brief: &str| DispatchTaskSpec {
        access: Default::default(),
        target: "antigravity".into(),
        model: None,
        effort: None,
        task_brief: brief.into(),
        mode: "parallel".into(),
    };
    let result = switch
        .execute_member_turn(
            sid,
            "model-failure",
            task("[MOCK:AGY_MODEL_ERROR]"),
            TurnPurpose::OrchestratorTriage,
        )
        .await;
    assert!(matches!(
        result,
        Err(SwitchError::Acp(mh_acp::AcpError::ModelUnavailable(_)))
    ));
    let turns = switch
        .store
        .list_trajectories(sid, Some("antigravity"), 5)
        .unwrap();
    assert_eq!(turns[0].status, mh_core::TurnStatus::Failed);
    let messages = switch.store.list_messages(sid, None, 10).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].metadata["error_reason"], "model_unavailable");
    assert!(
        messages[0].metadata["error_detail"]
            .as_str()
            .unwrap()
            .contains("MODEL_PLACEHOLDER_M534")
    );
    assert!(!messages[0].content.contains("MODEL_PLACEHOLDER"));
    assert_eq!(switch.supervisor.active_process_count().await, 0);
    let http = reqwest::Client::new();
    let url = format!(
        "{base}/api/sessions/{sid}/messages/{}/resume",
        messages[0].id
    );
    let (one, two) = tokio::join!(http.post(&url).send(), http.post(&url).send());
    let one: Value = one
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let two: Value = two
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(one["message"]["id"], two["message"]["id"]);
    assert_eq!(
        one["message"]["metadata"]["resumed_turn_id"],
        turns[0].turn_id
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let history = switch.store.list_messages(sid, None, 10).unwrap();
            assert!(
                history
                    .iter()
                    .all(|message| message.sender_kind != mh_core::SenderKind::User)
            );
            if history.iter().any(|message| {
                message.chain_id == one["message"]["chain_id"]
                    && message.sender_id == "antigravity"
                    && message.metadata["turn_complete"] == true
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let turns = switch
        .store
        .list_trajectories(sid, Some("antigravity"), 5)
        .unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].status, mh_core::TurnStatus::Completed);
    switch
        .store
        .append_message(mh_store::NewMessageParams {
            id: None,
            session_id: sid.into(),
            chain_id: "follow-up".into(),
            parent_msg_id: None,
            sender_kind: mh_core::SenderKind::User,
            sender_id: "user".into(),
            recipients: vec![],
            kind: MessageKind::Text,
            content: "Here is my follow-up".into(),
            turn_id: None,
            metadata: json!({}),
        })
        .unwrap();
    let stale = http.post(&url).send().await.unwrap();
    assert_eq!(stale.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        stale
            .text()
            .await
            .unwrap()
            .contains("A newer message superseded this turn.")
    );
    switch.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn stop_all_releases_turn_waiting_for_a_busy_member() {
    let (base, switch, server, _tmp, _paths) = start_test_server_with_paths().await;
    let created: Value = reqwest::Client::new()
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title":"Queued cancellation", "isolation_mode":"shared_cwd"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = created["session"]["id"].as_str().unwrap();
    let runtime = switch.runtime(session_id).await.unwrap();
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    runtime
        .member_locks
        .lock()
        .await
        .insert("codex".into(), Arc::clone(&lock));
    let _busy = lock.lock().await;
    let mut queued = switch.execute_member_turn(
        session_id,
        "queued",
        DispatchTaskSpec {
            access: Default::default(),
            target: "codex".into(),
            model: None,
            effort: None,
            task_brief: "Queued work".into(),
            mode: "parallel".into(),
        },
        TurnPurpose::Normal,
    );
    tokio::select! {
        biased;
        _ = &mut queued => panic!("turn should wait for the member lock"),
        () = tokio::task::yield_now() => {}
    }
    switch.cancel_all_in_session(session_id).await;
    let outcome = tokio::time::timeout(Duration::from_millis(250), queued)
        .await
        .unwrap();
    assert!(matches!(outcome, Err(SwitchError::Cancelled)));
    server.abort();
}

#[tokio::test]
async fn antigravity_native_deletion_is_scoped_to_recorded_profiles_and_ids() {
    use mh_acp::supervisor::{HarnessConversationAction, update_harness_conversations};
    let tmp = tempfile::tempdir().unwrap();
    let executable = tmp
        .path()
        .join(if cfg!(windows) { "agy.exe" } else { "agy" });
    std::fs::copy(env!("CARGO_BIN_EXE_mh-test-fixture"), &executable).unwrap();
    let profile = tmp.path().join("selected");
    let root = profile.join("fixture-conversations");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(".fixture"), "").unwrap();
    let target = uuid::Uuid::new_v4().to_string();
    let other = uuid::Uuid::new_v4().to_string();
    for id in [&target, &other] {
        std::fs::write(root.join(id), "").unwrap();
    }
    let adapter = AdapterConfig {
        extra_env: Default::default(),
        command: executable.to_string_lossy().into_owned(),
        args: vec!["acp".into()],
        // The current setting can change between creating and deleting a conversation.
        profile_dir: None,
        quota_provider: "google_local".into(),
        ..Default::default()
    };
    let ids = [mh_acp::store_profile_session(Some(&profile), &target)];
    for _ in 0..2 {
        assert!(
            update_harness_conversations(&adapter, HarnessConversationAction::Delete, &ids).await
        );
        assert!(!root.join(&target).exists());
        assert!(root.join(&other).exists());
    }
}

#[tokio::test]
async fn opening_a_session_preserves_its_unavailable_orchestrator() {
    let (base, switch, server, _tmp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title":"Routing preferences", "orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    for enabled in [false, true] {
        switch
            .config
            .write()
            .await
            .adapters
            .get_mut("codex")
            .unwrap()
            .enabled = enabled;
        let detail: Value = http
            .get(format!("{base}/api/sessions/{sid}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(detail["session"]["orchestrator_member"], "codex");
        assert_eq!(
            detail["session"]["updated_at"],
            created["session"]["updated_at"]
        );
        assert_eq!(
            detail["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|member| member["handle"] == "codex"),
            enabled
        );
    }
    server.abort();
}

#[tokio::test]
async fn empty_executor_merge_advances_history_without_a_chat_notice() {
    let (base, switch, server, _tmp, _) = start_test_server_with_paths().await;
    switch.config.write().await.git.dehydrate_idle_executors = false;
    let created: Value = reqwest::Client::new()
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title":"Empty merge", "orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let session = &created["session"];
    let sid = session["id"].as_str().unwrap();
    let integration = std::path::Path::new(session["integration_wt_path"].as_str().unwrap());
    switch
        .execute_member_turn(
            sid,
            "warmup",
            task_for("claude", "Warm up"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let member = switch.store.get_member(sid, "claude").unwrap();
    let checkout = std::path::Path::new(member.worktree_path.as_deref().unwrap());
    recovery_fixture_git(
        checkout,
        &["commit", "--allow-empty", "-m", "Empty checkpoint"],
    )
    .await;
    let checkpoint = mh_acp::get_head_sha(checkout).await.unwrap();
    switch
        .execute_member_turn(
            sid,
            "empty",
            task_for("claude", "Verify checkpoint"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    assert_eq!(
        mh_acp::get_head_sha(integration).await.as_deref(),
        Some(checkpoint.as_str())
    );
    assert!(
        !switch
            .store
            .list_messages(sid, None, 20)
            .unwrap()
            .iter()
            .any(|message| message.content.starts_with("Auto-merged"))
    );
    switch.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn disabled_auto_merge_saves_executor_edits_on_its_branch() {
    let (base, switch, server, _tmp, _) = start_test_server_with_paths().await;
    switch.config.write().await.git.auto_merge_clean_turns = false;
    let created: Value = reqwest::Client::new()
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title": "Review executor edits"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let integration =
        std::path::Path::new(created["session"]["integration_wt_path"].as_str().unwrap());
    let before = mh_acp::get_head_sha(integration).await.unwrap();
    switch
        .handle_user_message(
            sid,
            "@codex [MOCK:WRITE path=\"draft.txt\" content=\"draft\"]\n> /compact".into(),
        )
        .await
        .unwrap();
    let branch = format!("mh/{sid}/exec-codex");
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let messages = switch.store.list_messages(sid, None, 20).unwrap();
            assert!(
                !messages
                    .iter()
                    .any(|m| m.metadata["compacted_context"] == true)
            );
            if messages
                .iter()
                .any(|m| m.metadata["member_branch"] == branch)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let member = switch.store.get_member(sid, "codex").unwrap();
    let checkout = std::path::Path::new(member.worktree_path.as_deref().unwrap());
    let saved = mh_acp::worktree::clean_worktree_head(checkout)
        .await
        .unwrap();
    assert_ne!(saved, before);
    assert_eq!(
        std::fs::read_to_string(checkout.join("draft.txt")).unwrap(),
        "draft"
    );
    assert_eq!(mh_acp::get_head_sha(integration).await.unwrap(), before);
    assert!(!integration.join("draft.txt").exists());
    switch.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn export_and_cross_session_read_use_explicit_session_references() {
    let (base, switch, server, _tmp, _paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let base = base.as_str();
    let create = |title: &'static str| {
        let http = &http;
        async move {
            let created: Value = http
                .post(format!("{base}/api/sessions"))
                .json(&json!({ "title": title, "orchestrator_member": "codex" }))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            created["session"]["id"].as_str().unwrap().to_owned()
        }
    };
    let source = create("Current review").await;
    let target = create("Earlier review").await;
    let append = |session_id: &str, sender_kind, content: &str| {
        switch
            .store
            .append_message(mh_store::NewMessageParams {
                id: None,
                session_id: session_id.into(),
                chain_id: "ch_fixture".into(),
                parent_msg_id: None,
                sender_kind,
                sender_id: "fixture".into(),
                recipients: Vec::new(),
                kind: MessageKind::Text,
                content: content.into(),
                turn_id: None,
                metadata: json!({}),
            })
            .unwrap();
    };
    append(&target, mh_core::SenderKind::User, "Earlier review note");
    let args = json!({ "session_id": target });
    assert!(
        execute_mcp_tool(&switch, &source, "codex", "session_read", args.clone())
            .await
            .is_err()
    );
    append(&source, mh_core::SenderKind::Member, &target);
    assert!(
        execute_mcp_tool(&switch, &source, "codex", "session_read", args.clone())
            .await
            .is_err()
    );
    append(
        &source,
        mh_core::SenderKind::User,
        &format!("Read ({target})."),
    );
    let read = execute_mcp_tool(&switch, &source, "codex", "session_read", args)
        .await
        .unwrap();
    assert_eq!(read["title"], "Earlier review");
    assert_eq!(read["messages"][0]["content"], "Earlier review note");

    let exported = http
        .get(format!("{base}/api/sessions/{target}/export"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        exported.headers()[reqwest::header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    let exported: Value = exported.json().await.unwrap();
    assert_eq!(exported["format"], "meta-harness.session");
    assert_eq!(exported["messages"][0]["content"], "Earlier review note");

    let markdown = http
        .get(format!(
            "{base}/api/sessions/{target}/export?format=markdown"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        markdown.headers()[reqwest::header::CONTENT_TYPE],
        "text/markdown; charset=utf-8"
    );
    assert_eq!(
        markdown.headers()[reqwest::header::CONTENT_DISPOSITION],
        "attachment; filename=\"meta-harness-session.md\""
    );
    let markdown = markdown.text().await.unwrap();
    assert!(markdown.starts_with("# Earlier review\n"));
    assert!(markdown.contains("Earlier review note"));
    switch.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn image_only_message_is_stored_and_delivered_as_an_acp_image() {
    let (base, switch, server, _tmp, _paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/sessions"))
        .json(&json!({ "title": "Image fixture", "orchestrator_member": "codex" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let session = created["session"]["id"].as_str().unwrap();
    let messages = format!("{base}/api/sessions/{session}/messages");
    let pixels = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aYioAAAAASUVORK5CYII=";
    let invalid = http
        .post(&messages)
        .json(&json!({"content":"", "images":[{"mime_type":"image/jpeg", "data":pixels}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), reqwest::StatusCode::BAD_REQUEST);
    let png = json!({"mime_type":"image/png", "data":pixels});
    let images = vec![png.clone(); mh_core::MAX_CHAT_IMAGES];
    let too_many = http
        .post(&messages)
        .json(&json!({"content":"", "images":vec![png; images.len() + 1]}))
        .send()
        .await
        .unwrap();
    assert_eq!(too_many.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
    let file = json!({"mime_type":"text/plain", "filename":"note.txt", "data":"aGk="});
    let too_many = http
        .post(&messages)
        .json(&json!({"content":"", "attachments":vec![file; mh_core::MAX_CHAT_ATTACHMENTS + 1]}))
        .send()
        .await
        .unwrap();
    assert_eq!(too_many.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
    let client_message_id = uuid::Uuid::new_v4();
    let payload = json!({"content":"/compact", "client_message_id":client_message_id, "client_time_zone":"Asia/Singapore", "images":images});
    let send = || async {
        http.post(&messages)
            .json(&payload)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let (response, retried) = tokio::join!(send(), send());
    let id = response["message"]["id"].as_str().unwrap();
    assert_eq!(retried["message"]["id"], id);
    assert_eq!(response["message"]["content"], "");
    assert_eq!(
        switch
            .store
            .chain_client_time_zone(session, response["message"]["chain_id"].as_str().unwrap())
            .unwrap()
            .as_deref(),
        Some("Asia/Singapore")
    );
    assert_eq!(
        response["message"]["metadata"]["client_message_id"],
        json!(client_message_id)
    );
    assert!(
        switch
            .store
            .list_messages(session, None, 20)
            .unwrap()
            .iter()
            .any(|message| message.metadata["compacted_context"] == true)
    );
    assert_eq!(
        response["message"]["metadata"]["images"],
        json!(vec!["image/png"; mh_core::MAX_CHAT_IMAGES])
    );
    assert!(!response.to_string().contains(pixels));
    let image = http
        .get(format!(
            "{messages}/{id}/images/{}",
            mh_core::MAX_CHAT_IMAGES - 1
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(image.headers()[reqwest::header::CONTENT_TYPE], "image/png");
    assert!(
        image
            .bytes()
            .await
            .unwrap()
            .starts_with(b"\x89PNG\r\n\x1a\n")
    );
    assert_eq!(
        http.get(format!(
            "{base}/api/sessions/unrelated/messages/{id}/images/0"
        ))
        .send()
        .await
        .unwrap()
        .status(),
        reqwest::StatusCode::NOT_FOUND
    );
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if switch
                .store
                .list_messages(session, None, 20)
                .unwrap()
                .iter()
                .any(|message| {
                    message.content == "Received image (image/png)"
                        && message.metadata["turn_complete"] == true
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    switch.supervisor.shutdown_all().await;
    server.abort();
}

fn mock_app_config() -> AppConfig {
    let exe = env!("CARGO_BIN_EXE_mh-test-fixture").to_string();
    let mut cfg = AppConfig::default();
    let mut adapters = BTreeMap::new();
    for (id, name) in [
        ("codex", "Codex"),
        ("claude", "Claude Code"),
        ("antigravity", "Antigravity"),
    ] {
        adapters.insert(
            id.to_string(),
            AdapterConfig {
                extra_env: Default::default(),
                display_name: name.into(),
                accent_color: "#6366f1".into(),
                enabled: true,
                command: exe.clone(),
                args: vec!["mock-agent".into()],
                fallback_commands: Vec::new(),
                quota_provider: "manual".into(),
                exact_quota_probe_opt_in: false,
                profile_dir: None,
                prompt_cache_ttl_secs: None,
                profile_prompt_cache_ttl_secs: None,
                outbound_proxy: None,
                timezone: None,
                locale: None,
                characteristics: Default::default(),
            },
        );
    }
    cfg.adapters = adapters;
    cfg.switch.background_work_quiet_secs = 0;
    cfg.memory.curation_mode = "orchestrator_llm".into();
    cfg
}

async fn start_test_server(
    auth_required: bool,
) -> (
    String,
    Arc<SwitchEngine>,
    AuthConfig,
    tokio::task::JoinHandle<()>,
) {
    start_server_with_root(auth_required, None).await
}

#[tokio::test]
async fn pull_fast_forwards_only_the_clean_project_checkout() {
    let (base, switch, _, server) = start_test_server(false).await;
    let temp = tempfile::tempdir().unwrap();
    let upstream = temp.path().join("upstream");
    let checkout = temp.path().join("checkout");
    let session = temp.path().join("session");
    std::fs::create_dir(&upstream).unwrap();
    std::fs::write(upstream.join("tracked"), "original").unwrap();
    init_git_repo(&upstream).await.unwrap();
    recovery_fixture_git(
        temp.path(),
        &["clone", "--origin", "custom", "upstream", "checkout"],
    )
    .await;
    recovery_fixture_git(&checkout, &["worktree", "add", "--detach", "../session"]).await;
    let original = recovery_fixture_git(&checkout, &["rev-parse", "HEAD"]).await;
    let project = switch
        .store
        .upsert_project("Checkout", checkout.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let pull = || {
        http.post(format!("{base}/api/projects/{}/git-pull", project.id))
            .send()
    };
    let branch = recovery_fixture_git(&checkout, &["branch", "--show-current"]).await;
    let remote = recovery_fixture_git(
        &checkout,
        &["config", "--get", &format!("branch.{branch}.merge")],
    )
    .await;
    recovery_fixture_git(&checkout, &["branch", "--unset-upstream"]).await;
    let response = pull().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::CONFLICT);
    assert!(response.text().await.unwrap().contains("Set an upstream"));
    recovery_fixture_git(
        &checkout,
        &["config", &format!("branch.{branch}.remote"), "custom"],
    )
    .await;
    recovery_fixture_git(
        &checkout,
        &["config", &format!("branch.{branch}.merge"), &remote],
    )
    .await;

    std::fs::write(upstream.join("tracked"), "upstream change").unwrap();
    recovery_fixture_git(&upstream, &["commit", "-am", "Advance upstream"]).await;
    std::fs::write(checkout.join("untracked"), "local data").unwrap();
    let response = pull().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::CONFLICT);
    assert!(
        response
            .text()
            .await
            .unwrap()
            .contains("uncommitted changes")
    );
    assert_eq!(
        recovery_fixture_git(&checkout, &["rev-parse", "HEAD"]).await,
        original
    );
    std::fs::remove_file(checkout.join("untracked")).unwrap();

    assert!(pull().await.unwrap().status().is_success());
    assert_eq!(
        std::fs::read_to_string(checkout.join("tracked")).unwrap(),
        "upstream change"
    );
    assert_eq!(
        recovery_fixture_git(&session, &["rev-parse", "HEAD"]).await,
        original
    );
    assert!(
        pull()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .contains("up to date")
    );

    recovery_fixture_git(
        &checkout,
        &["commit", "--allow-empty", "-m", "Local commit"],
    )
    .await;
    let local = recovery_fixture_git(&checkout, &["rev-parse", "HEAD"]).await;
    assert!(
        pull()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .contains("ahead of its upstream")
    );
    recovery_fixture_git(
        &upstream,
        &["commit", "--allow-empty", "-m", "Remote commit"],
    )
    .await;
    let response = pull().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::CONFLICT);
    assert!(response.text().await.unwrap().contains("have diverged"));
    assert_eq!(
        recovery_fixture_git(&checkout, &["rev-parse", "HEAD"]).await,
        local
    );
    server.abort();
}

#[tokio::test]
async fn internal_mcp_uses_the_current_turn_role_and_session_scope() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let repo = temp.path().join("scope-project");
    std::fs::create_dir(&repo).unwrap();
    init_git_repo(&repo).await.unwrap();
    let project = engine
        .store
        .upsert_project("Scope", repo.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let create_session = |path: String, mode: &str| {
        http.post(format!("{base}/api/{path}")).json(&json!({
            "isolation_mode": mode, "orchestrator_member": "codex",
        }))
    };
    let mut sessions = Vec::new();
    let project_sessions = format!("projects/{}/sessions", project.id);
    for (path, mode) in [
        (project_sessions.clone(), "worktree_per_member"),
        (project_sessions, "shared_cwd"),
        ("sessions".into(), "shared_cwd"),
    ] {
        let created: Value = create_session(path, mode)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        sessions.push(created["session"]["id"].as_str().unwrap().to_owned());
    }

    let bridge = |session: &str, caller: &str, tool: Option<&str>| {
        http.post(format!("{base}/internal/mcp"))
            .bearer_auth(engine.member_bridge_token(session, caller))
            .json(&json!({
                "session_id":session, "caller":caller,
                "action": if tool.is_some() { "call" } else { "list" },
                "tool_name":tool, "arguments":{},
            }))
    };
    async fn response(req: reqwest::RequestBuilder) -> Value {
        req.send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
    let has = |catalog: &Value, name: &str| {
        catalog["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == name)
    };

    let isolated = &sessions[0];
    let executor = response(bridge(isolated, "claude", None)).await;
    assert!(has(&executor, "peer_consult"));
    assert!(has(&executor, "memory_recall"));
    for tool in [
        "orchestrator_dispatch",
        "memory_curate_job",
        "models_list_catalog",
    ] {
        assert!(!has(&executor, tool));
        assert_eq!(
            response(bridge(isolated, "claude", Some(tool))).await["isError"],
            true
        );
    }
    let shared = &sessions[1];
    assert!(!has(
        &response(bridge(shared, "codex", None)).await,
        "peer_consult"
    ));
    assert_eq!(
        response(bridge(shared, "codex", Some("peer_consult"))).await["isError"],
        true
    );
    let quick = &sessions[2];
    let quick_tools = response(bridge(quick, "codex", None)).await;
    assert!(has(&quick_tools, "orchestrator_dispatch"));
    for tool in ["memory_recall", "memory_record_fact", "memory_curate_job"] {
        assert!(!has(&quick_tools, tool));
        assert_eq!(
            response(bridge(quick, "codex", Some(tool))).await["isError"],
            true
        );
    }

    let idle = response(bridge(isolated, "codex", None)).await;
    assert!(has(&idle, "orchestrator_dispatch"));
    assert!(has(&idle, "memory_curate_job"));
    let mut events = engine.events_tx.subscribe();
    let turn = tokio::spawn({
        let engine = Arc::clone(&engine);
        let session = isolated.clone();
        async move {
            engine
                .execute_member_turn(
                    &session,
                    "catalog-check",
                    DispatchTaskSpec {
                        access: Default::default(),
                        target: "codex".into(),
                        model: None,
                        effort: None,
                        task_brief: "[MOCK:ASK_USER]".into(),
                        mode: "parallel".into(),
                    },
                    TurnPurpose::AgentDispatch,
                )
                .await
        }
    });
    let question = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let mh_core::WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.kind == MessageKind::UserQuestion
            {
                break message;
            }
        }
    })
    .await
    .unwrap();
    let catalog = response(bridge(isolated, "codex", None)).await;
    assert!(!has(&catalog, "orchestrator_dispatch"));
    assert!(!has(&catalog, "memory_curate_job"));
    assert!(has(&catalog, "memory_record_fact"));
    let denied = response(bridge(isolated, "codex", Some("orchestrator_dispatch"))).await;
    assert_eq!(denied["isError"], true);
    assert!(
        denied["error"]
            .as_str()
            .unwrap()
            .contains("Only the session orchestrator")
    );
    assert!(
        engine
            .store
            .get_member(isolated, "codex")
            .unwrap()
            .worktree_path
            .unwrap()
            .ends_with("_exec_codex")
    );
    response(
        http.post(format!(
            "{base}/api/sessions/{isolated}/questions/{}",
            question.id
        ))
        .json(&json!({"action":"decline"})),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(30), turn)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(has(
        &response(bridge(isolated, "codex", None)).await,
        "orchestrator_dispatch"
    ));
    engine.supervisor.shutdown_all().await;
    server.abort();
}

async fn start_server_with_root(
    auth_required: bool,
    root: Option<std::path::PathBuf>,
) -> (
    String,
    Arc<SwitchEngine>,
    AuthConfig,
    tokio::task::JoinHandle<()>,
) {
    start_server_for_mode(auth_required, root, false).await
}

async fn start_server_for_mode(
    auth_required: bool,
    root: Option<std::path::PathBuf>,
    desktop: bool,
) -> (
    String,
    Arc<SwitchEngine>,
    AuthConfig,
    tokio::task::JoinHandle<()>,
) {
    // Production resolves the selected mount before constructing the auth and switch state.
    // Windows runners can return a short-name alias for their temporary directory.
    let root = root.map(|path| dunce::canonicalize(path).unwrap());
    let cfg = mock_app_config();
    let store = Store::open_in_memory().unwrap();
    let supervisor = AcpSupervisor::new(300);
    let quota = Arc::new(QuotaTracker::new());
    let exe = std::path::PathBuf::from(env!("CARGO_BIN_EXE_mh-test-fixture"));
    let bridge_token = "test_bridge_secret_123".to_string();

    let switch = SwitchEngine::new_with_workspace_root(
        cfg,
        store,
        supervisor,
        quota,
        exe,
        String::new(),
        bridge_token,
        AppPaths::resolve(),
        root.clone(),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut auth = AuthConfig::for_listener(
        address,
        false,
        auth_required.then(mh_server::auth::generate_random_hex_token),
    )
    .unwrap();

    auth.workspace_root = root;
    if auth.workspace_root.is_some() {
        auth.restore_remembered_devices(switch.store.clone(), true)
            .unwrap();
    }
    auth.desktop_child = desktop;
    let state = AppState {
        switch: Arc::clone(&switch),
        auth: auth.clone(),
        harness_jobs: Default::default(),
        github: Default::default(),
        terminals: Default::default(),
    };

    let base_url = format!("http://{address}");
    switch
        .set_internal_mcp_url(format!("{base_url}/internal/mcp"))
        .await;

    let app = if auth_required {
        build_router(state)
    } else {
        build_router(state.clone()).merge(build_bridge_router(state))
    };
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    (base_url, switch, auth, handle)
}

#[tokio::test]
async fn shared_routes_and_mode_specific_routes_follow_server_deployment() {
    use reqwest::StatusCode;
    let tmp = tempfile::tempdir().unwrap();
    for (mode, root, desktop, paired) in [
        ("native_cli", None, false, false),
        ("native_cli", None, false, true),
        ("desktop", None, true, true),
        (
            "container",
            Some(dunce::canonicalize(tmp.path()).unwrap()),
            false,
            true,
        ),
    ] {
        let (base, _, auth, server) = start_server_for_mode(paired, root, desktop).await;
        let client = reqwest::Client::new();
        let get = |path: &str| {
            client
                .get(format!("{base}/api/{path}"))
                .bearer_auth(&auth.token)
        };
        let health: Value = get("health").send().await.unwrap().json().await.unwrap();
        assert_eq!(health["deployment"], mode);
        for path in ["projects", "sessions", "fs/list", "adapters?summary=true"] {
            assert_eq!(
                get(path).send().await.unwrap().status(),
                StatusCode::OK,
                "{mode} {path}"
            );
        }
        if mode != "container" {
            for path in [
                "auth/passkeys",
                "auth/devices",
                "settings/packages",
                "update?kind=container",
            ] {
                assert_eq!(
                    get(path).send().await.unwrap().status(),
                    StatusCode::FORBIDDEN,
                    "{mode} {path}"
                );
            }
        } else {
            for kind in ["upgrade", "upgrade_wrapper"] {
                let result = client
                    .post(format!("{base}/api/adapters/codex/operation"))
                    .bearer_auth(&auth.token)
                    .json(&json!({"kind":kind}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(result.status(), StatusCode::FORBIDDEN);
            }
        }
        if mode != "desktop" {
            assert_eq!(
                get("update?kind=desktop").send().await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        if mode != "native_cli" {
            assert_eq!(
                get("update?kind=cli").send().await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        server.abort();
    }
}

#[tokio::test]
async fn paired_browser_enrolls_and_logs_in_with_a_one_use_passkey_challenge() {
    use reqwest::{StatusCode, header};
    use webauthn_authenticator_rs::{prelude::WebauthnAuthenticator, softpasskey::SoftPasskey};

    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (base, _, auth, server) = start_server_with_root(true, Some(root.clone())).await;
    let origin = "https://workspace.example";
    let mut headers = header::HeaderMap::new();
    headers.insert(header::HOST, "workspace.example".parse().unwrap());
    headers.insert(header::ORIGIN, origin.parse().unwrap());
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap();
    let post = |path: &str| client.post(format!("{base}/api/auth/{path}"));
    let session_cookie = |resp: &reqwest::Response| {
        resp.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    };
    let enroll = "passkey/register/start";
    assert_eq!(
        post(enroll).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let paired = post("session")
        .json(&json!({"token":auth.token}))
        .send()
        .await
        .unwrap();
    let cookie = session_cookie(&paired);
    let options: Value = post(enroll)
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut device = SoftPasskey::new(true);
    let registration = device
        .do_registration(
            origin.parse().unwrap(),
            serde_json::from_value(options["options"].clone()).unwrap(),
        )
        .unwrap();
    let finish = json!({"id":options["id"], "credential":registration, "label":"Phone"});
    post("passkey/register/finish")
        .header(header::COOKIE, &cookie)
        .json(&finish)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let challenge: Value = post("passkey/login/start")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let assertion = device
        .do_authentication(
            origin.parse().unwrap(),
            serde_json::from_value(challenge["options"].clone()).unwrap(),
        )
        .unwrap();
    let proof = json!({"id":challenge["id"], "credential":assertion, "remember":true});
    let signed_in = post("passkey/login/finish")
        .json(&proof)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        signed_in.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=2592000")
    );
    let new_cookie = session_cookie(&signed_in);
    assert_ne!(cookie, new_cookie);
    assert_eq!(
        post("passkey/login/finish")
            .json(&proof)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let list = || {
        client
            .get(format!("{base}/api/fs/list"))
            .header(header::COOKIE, &new_cookie)
    };
    let folders: Value = list().send().await.unwrap().json().await.unwrap();
    assert_eq!(folders["entries"].as_array().unwrap().len(), 1);
    assert_eq!(folders["entries"][0]["path"], json!(root));
    let mkdir = || {
        client
            .post(format!("{base}/api/fs/mkdir"))
            .header(header::COOKIE, &new_cookie)
    };
    let created: Value = mkdir()
        .json(&json!({"parent":root,"name":"New project"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["path"], json!(root.join("New project")));
    assert!(root.join("New project").is_dir());
    for (parent, name, expected) in [
        (root.as_path(), "New project", StatusCode::CONFLICT),
        (root.as_path(), "../escape", StatusCode::BAD_REQUEST),
        (root.parent().unwrap(), "escape", StatusCode::FORBIDDEN),
    ] {
        let response = mkdir()
            .json(&json!({"parent":parent,"name":name}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    assert_eq!(
        list()
            .query(&[("path", root.parent().unwrap())])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let denied = client
        .post(format!("{base}/api/projects"))
        .header(header::COOKIE, &new_cookie)
        .json(&json!({"root_path":root.parent()}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let logout = post("logout")
        .header(header::COOKIE, &new_cookie)
        .send()
        .await
        .unwrap();
    assert!(
        logout.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert_eq!(
        list().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    post(enroll)
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let keys_url = format!("{base}/api/auth/passkeys");
    assert_eq!(
        client.get(&keys_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    // WebKit omits Origin on ordinary same-origin GETs.
    let listed: Value = reqwest::Client::new()
        .get(&keys_url)
        .header(header::HOST, "workspace.example")
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = &listed["passkeys"][0];
    assert_eq!(key["label"], "Phone");
    assert!(key["created_at"].is_number() && key["last_used_at"].is_number());
    assert!(key.get("credential").is_none());
    let id = key["id"].as_str().unwrap();
    let delete = || {
        client
            .delete(format!("{keys_url}/{id}"))
            .header(header::COOKIE, &cookie)
    };
    assert_eq!(
        delete()
            .json(&json!({"token":"incorrect"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .delete(format!("{keys_url}/{id}"))
            .bearer_auth(&auth.token)
            .header(header::HOST, "other.example")
            .header(header::ORIGIN, "https://other.example")
            .json(&json!({"token":auth.token}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    let outstanding: Value = post("passkey/login/start")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pending_assertion = device
        .do_authentication(
            origin.parse().unwrap(),
            serde_json::from_value(outstanding["options"].clone()).unwrap(),
        )
        .unwrap();
    let removal: Value = post(&format!("passkeys/{id}/remove/start"))
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let assertion = device
        .do_authentication(
            origin.parse().unwrap(),
            serde_json::from_value(removal["options"].clone()).unwrap(),
        )
        .unwrap();
    delete()
        .json(&json!({"id":removal["id"],"credential":assertion}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        post("passkey/login/finish")
            .json(&json!({"id":outstanding["id"],"credential":pending_assertion}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post("passkey/login/start").send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    server.abort();
}

#[tokio::test]
async fn lan_auth_guard_enforces_bearer_token() {
    let (base_url, switch, auth, srv) = start_test_server(true).await;
    let http = reqwest::Client::new();

    let unauth = http
        .get(format!("{base_url}/api/projects"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    let authed = http
        .get(format!("{base_url}/api/projects"))
        .bearer_auth(&auth.token)
        .send()
        .await
        .unwrap();
    assert_eq!(authed.status(), reqwest::StatusCode::OK);

    let projects_url = format!("{base_url}/api/projects");
    let query_only = http
        .get(&projects_url)
        .query(&[("token", &auth.token)])
        .send()
        .await
        .unwrap();
    assert_eq!(query_only.status(), reqwest::StatusCode::UNAUTHORIZED);

    let paired = http
        .post(format!("{base_url}/api/auth/session"))
        .header(
            reqwest::header::ORIGIN,
            base_url.replacen("http://", "https://", 1),
        )
        .json(&json!({"token": auth.token}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    assert_eq!(
        paired.headers()[reqwest::header::CACHE_CONTROL],
        "private, no-store"
    );
    let cookie = paired.headers()[reqwest::header::SET_COOKIE]
        .to_str()
        .unwrap();
    assert!(!cookie.contains(&auth.token));
    assert!(cookie.contains("Path=/api/; HttpOnly; SameSite=Strict; Secure"));
    let session_cookie = cookie.split(';').next().unwrap();
    let paired_projects = http
        .get(&projects_url)
        .header(reqwest::header::COOKIE, session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(paired_projects.status(), reqwest::StatusCode::OK);
    let bootstrap_url = format!("{base_url}/api/auth/status?view=workspace");
    let guest: Value = http
        .get(&bootstrap_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(guest["authenticated"], false);
    assert!(guest.get("workspace").is_none());
    let authenticated = http
        .get(&bootstrap_url)
        .header(reqwest::header::COOKIE, session_cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        authenticated.headers()[reqwest::header::CACHE_CONTROL],
        "private, no-store"
    );
    let bootstrap: Value = authenticated.json().await.unwrap();
    assert_eq!(bootstrap["authenticated"], true);
    assert!(bootstrap["workspace"]["projects"].is_array());
    assert!(bootstrap["workspace"]["sessions"].is_array());
    assert!(bootstrap["workspace"]["probes"].is_array());
    let health_url = format!("{base_url}/api/health?refresh_git=true");
    let guest_health = http.get(&health_url).send().await.unwrap();
    assert_eq!(guest_health.status(), reqwest::StatusCode::OK);
    assert_eq!(
        guest_health.json::<Value>().await.unwrap(),
        json!({"status":"ok"})
    );
    let owner_health: Value = http
        .get(&health_url)
        .header(reqwest::header::COOKIE, session_cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    for result in [&owner_health, &bootstrap["workspace"]] {
        assert!(result["git_available"].is_boolean());
        assert!(result["git_version"].is_string() || result["git_version"].is_null());
    }
    let blocked_origin = http
        .get(&projects_url)
        .header(reqwest::header::COOKIE, session_cookie)
        .header("Sec-Fetch-Site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(blocked_origin.status(), reqwest::StatusCode::FORBIDDEN);

    let bridge = http
        .post(format!("{base_url}/internal/mcp"))
        .json(&json!({"action":"list"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bridge.status(), reqwest::StatusCode::NOT_FOUND);

    switch.supervisor.shutdown_all().await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn preview_grants_and_mcp_credentials_are_scoped() {
    let (base_url, switch, srv, _tmp, paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base_url}/api/sessions"))
        .json(&json!({"isolation_mode":"shared_cwd"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let session = created["session"]["id"].as_str().unwrap();
    let workspace = paths.standalone_session_root(session);
    std::fs::create_dir_all(workspace.join("site")).unwrap();
    std::fs::write(workspace.join("site/index.html"), "<p>Preview fixture</p>").unwrap();
    std::fs::write(
        workspace.join("site/theme.css"),
        "p { color: rebeccapurple; }",
    )
    .unwrap();
    std::fs::write(workspace.join("notes.txt"), "Synthetic non-preview file").unwrap();
    let log_size = 1024 * 1024 + 1;
    std::fs::File::create(workspace.join("build.log"))
        .unwrap()
        .set_len(log_size)
        .unwrap();
    std::fs::write(
        workspace.join("site/test.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    )
    .unwrap();

    let file_url = format!("{base_url}/api/sessions/{session}/files");
    let log = format!("{file_url}/build.log");
    assert_eq!(
        http.get(format!("{log}?preview=true"))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::PAYLOAD_TOO_LARGE
    );
    let download = http
        .head(log)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        download.headers()[reqwest::header::CONTENT_LENGTH],
        log_size.to_string()
    );
    let entry = http
        .head(format!("{file_url}/site/index.html?preview=true"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let grant = entry.headers()["x-meta-harness-preview"].to_str().unwrap();
    let preview = format!("{base_url}/preview/{session}/{grant}");
    let css = http
        .get(format!("{preview}/site/theme.css"))
        .header(reqwest::header::ORIGIN, "null")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        css.headers()[reqwest::header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "null"
    );
    assert!(css.text().await.unwrap().contains("rebeccapurple"));
    let outside = http
        .get(format!("{preview}/notes.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(outside.status(), reqwest::StatusCode::NOT_FOUND);
    let svg = http
        .get(format!("{file_url}/site/test.svg?preview=true"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        svg.headers()[reqwest::header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .starts_with("sandbox;")
    );
    let download = http
        .get(format!("{file_url}/notes.txt"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        download.headers()[reqwest::header::CONTENT_DISPOSITION],
        "attachment"
    );

    let token = switch.member_bridge_token(session, "codex");
    let list_tools = |caller| {
        http.post(format!("{base_url}/internal/mcp"))
            .bearer_auth(&token)
            .json(&json!({"session_id": session, "caller": caller, "action":"list"}))
    };
    assert_eq!(
        list_tools("codex").send().await.unwrap().status(),
        reqwest::StatusCode::OK
    );
    assert_eq!(
        list_tools("claude").send().await.unwrap().status(),
        reqwest::StatusCode::UNAUTHORIZED
    );

    switch.supervisor.shutdown_all().await;
    srv.abort();
}

async fn wait_for_curated_executor(
    switch: &SwitchEngine,
    project: &str,
    session: &str,
    chain: &str,
    handle: &str,
) {
    let runtime = switch.runtime(session).await.unwrap();
    let completed = async {
        loop {
            let messages = switch.store.list_messages(session, None, 150).unwrap();
            let turn = messages
                .iter()
                .find(|m| {
                    m.chain_id == chain
                        && m.sender_id == handle
                        && m.kind == MessageKind::Text
                        && m.metadata["turn_complete"] == true
                })
                .and_then(|m| m.turn_id.as_deref());
            if let Some(turn_id) = turn {
                let trajectory = switch.store.get_trajectory(turn_id).unwrap();
                assert_eq!(
                    trajectory.status,
                    mh_core::TurnStatus::Completed,
                    "{trajectory:?}"
                );
                if switch
                    .store
                    .recall_jobs(project, None, 50)
                    .unwrap()
                    .iter()
                    .any(|job| {
                        job.turn_id.as_deref() == Some(turn_id)
                            && job.member_handle == handle
                            && job.curated_by == "antigravity"
                    })
                {
                    // The curation MCP call saves its job before the turn releases these locks.
                    let _checkout = runtime.integration_checkout.write().await;
                    drop(runtime.git_merge_lock.lock().await);
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    if tokio::time::timeout(FIXTURE_TIMEOUT, completed)
        .await
        .is_err()
    {
        let messages = switch.store.list_messages(session, None, 150).unwrap();
        let chain_messages: Vec<_> = messages.iter().filter(|m| m.chain_id == chain).collect();
        let trajectories = switch.store.list_trajectories(session, None, 20).unwrap();
        let jobs = switch.store.recall_jobs(project, None, 20).unwrap();
        let statuses = switch.get_member_statuses(session).await;
        panic!(
            "timed out waiting for @{handle} in chain {chain}\nmessages: {chain_messages:#?}\ntrajectories: {trajectories:#?}\njobs: {jobs:#?}\nstatuses: {statuses:#?}"
        );
    }
}

#[tokio::test]
async fn background_tool_status_keeps_one_continuous_narration() {
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    let created = successful_ssh_json(
        reqwest::Client::new()
            .post(format!("{base}/api/sessions"))
            .json(&json!({"title":"Streaming fixture","orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let session = created["session"]["id"].as_str().unwrap();
    let (turn, _) = engine
        .execute_member_turn(
            session,
            "status-narration",
            task_for("codex", "[MOCK:STATUS_DURING_NARRATION]"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let messages: Vec<_> = engine
        .store
        .list_messages(session, None, 20)
        .unwrap()
        .into_iter()
        .filter(|message| message.turn_id.as_deref() == Some(turn.as_str()))
        .collect();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(
        messages[0].content,
        "The remaining checks cover the production build and Rust behavior."
    );
    assert!(
        engine
            .store
            .list_trajectory_events(&turn)
            .unwrap()
            .iter()
            .any(|event| {
                event.payload["toolCallId"] == "background"
                    && event.payload["status"] == "completed"
            })
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn runtime_reaper_waits_for_the_mock_acp_client_to_hibernate() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let root = temp.path().join("runtime-project");
    std::fs::create_dir(&root).unwrap();
    let project = engine
        .store
        .upsert_project("Runtime reaping", root.to_str().unwrap(), false)
        .unwrap();
    let created: Value = reqwest::Client::new()
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"title":"Runtime reclamation","isolation_mode":"shared_cwd","members":[{"handle":"codex","adapter_id":"codex"}]}))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    engine
        .execute_member_turn(
            sid,
            "offline-reaper",
            task_for("codex", "Complete the turn"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    assert!(engine.supervisor.has_member_client(sid, "codex").await);
    assert_eq!(engine.reap_idle_runtimes().await, 0);
    assert!(engine.get_runtime(sid).await.is_some());
    assert!(engine.supervisor.hibernate_member(sid, "codex").await);
    assert_eq!(engine.reap_idle_runtimes().await, 1);
    assert!(engine.get_runtime(sid).await.is_none());
    server.abort();
}

#[tokio::test]
async fn workspace_tree_mutations_stay_in_the_active_checkout() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = temp.path().join("tree-mutations");
    std::fs::create_dir(&root).unwrap();
    let project = engine
        .store
        .upsert_project("Tree mutations", root.to_str().unwrap(), false)
        .unwrap();
    let http = reqwest::Client::new();
    let created = successful_ssh_json(http.post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"isolation_mode":"shared_cwd","members":[{"handle":"codex","adapter_id":"codex"}]}))
        .send().await.unwrap()).await;
    let sid = created["session"]["id"].as_str().unwrap();
    let mutate = |body: Value| {
        http.post(format!("{base}/api/sessions/{sid}/tree"))
            .json(&body)
            .send()
    };
    successful_ssh_json(
        mutate(json!({"operation":"new_folder","path":"docs"}))
            .await
            .unwrap(),
    )
    .await;
    successful_ssh_json(
        mutate(json!({"operation":"new_file","path":"docs/draft.md"}))
            .await
            .unwrap(),
    )
    .await;
    let renamed = successful_ssh_json(
        mutate(json!({"operation":"rename","path":"docs/draft.md","name":"readme.md"}))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(renamed["renamed_path"], "docs/readme.md");
    assert!(root.join("docs/readme.md").is_file());
    for operation in [
        json!({"operation":"new_file","path":"../outside.txt"}),
        json!({"operation":"rename","path":"docs/readme.md","name":".git"}),
        json!({"operation":"delete","path":"docs","directory":true}),
    ] {
        assert_eq!(
            mutate(operation).await.unwrap().status(),
            reqwest::StatusCode::CONFLICT
        );
    }
    assert!(root.join("docs/readme.md").is_file());
    successful_ssh_json(
        mutate(json!({"operation":"delete","path":"docs/readme.md","directory":false}))
            .await
            .unwrap(),
    )
    .await;
    successful_ssh_json(
        mutate(json!({"operation":"delete","path":"docs","directory":true}))
            .await
            .unwrap(),
    )
    .await;
    assert!(!root.join("docs").exists());
    server.abort();
}

#[tokio::test]
async fn shared_workspace_file_save_waits_for_a_running_agent() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let root = temp.path().join("shared-edit");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("notes.txt"), "before").unwrap();
    let project = engine
        .store
        .upsert_project("Shared edits", root.to_str().unwrap(), false)
        .unwrap();
    let http = reqwest::Client::new();
    let created = successful_ssh_json(http.post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"isolation_mode":"shared_cwd","members":[{"handle":"codex","adapter_id":"codex"}]}))
        .send().await.unwrap()).await;
    let sid = created["session"]["id"].as_str().unwrap();
    let file = format!("{base}/api/sessions/{sid}/files/notes.txt");
    let previous =
        successful_ssh_json(http.get(format!("{file}?edit=true")).send().await.unwrap()).await;
    let missing_etag = http
        .put(&file)
        .json(&json!({"content": "after"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        missing_etag.status(),
        reqwest::StatusCode::PRECONDITION_REQUIRED
    );
    let save = || {
        http.put(&file)
            .json(&json!({"content":"after", "expected_etag": previous["etag"]}))
            .send()
    };
    let runtime = engine.runtime(sid).await.unwrap();
    let gate = temp.path().join("release-shared-turn");
    let turn = tokio::spawn({
        let engine = Arc::clone(&engine);
        let sid = sid.to_owned();
        let task = task_for(
            "codex",
            &format!(r#"[MOCK:SLEEP ms="60000" until="{}"]"#, gate.display()),
        );
        async move {
            engine
                .execute_member_turn(&sid, "shared-edit", task, TurnPurpose::Normal)
                .await
        }
    });
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        while runtime.try_lock_shared_workspace().is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let busy = save().await.unwrap();
    assert_eq!(busy.status(), reqwest::StatusCode::CONFLICT);
    assert_eq!(
        std::fs::read_to_string(root.join("notes.txt")).unwrap(),
        "before"
    );
    std::fs::write(gate, "").unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, turn)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    successful_ssh_json(save().await.unwrap()).await;
    assert_eq!(
        std::fs::read_to_string(root.join("notes.txt")).unwrap(),
        "after"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn integration_writer_can_consult_readers_and_cancel_dropped_consults() {
    use mh_core::{MemberStatus, TurnStatus, WsEvent};
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = temp.path().join("consult-project");
    std::fs::create_dir(&root).unwrap();
    init_git_repo(&root).await.unwrap();
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let project = engine
        .store
        .upsert_project("Consult", root.to_str().unwrap(), true)
        .unwrap();
    let session: mh_core::Session = reqwest::Client::new()
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({
            "title":"Consult reservation", "orchestrator_member":"codex",
            "members":[
                {"handle":"codex","adapter_id":"codex"},
                {"handle":"claude","adapter_id":"claude","read_only":true},
                {"handle":"antigravity","adapter_id":"antigravity","read_only":true},
                {"handle":"worker","adapter_id":"codex"},
            ],
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .map(|response| serde_json::from_value(response["session"].clone()).unwrap())
        .unwrap();
    let sid = &session.id;
    let integration = std::path::Path::new(session.integration_wt_path.as_ref().unwrap());
    let temp_path = temp.path();
    let writer_gate = temp_path.join("release-writer");
    let reader_gate = temp_path.join("release-reader");
    let start = |handle: &'static str, brief: String, purpose| {
        let engine = Arc::clone(&engine);
        let sid = sid.clone();
        tokio::spawn(async move {
            engine
                .execute_member_turn(
                    &sid,
                    "consult-reservation",
                    task_for(handle, &brief),
                    purpose,
                )
                .await
        })
    };
    let consult = |caller: &'static str, target: &'static str, question: String| {
        let engine = Arc::clone(&engine);
        let sid = sid.clone();
        tokio::spawn(async move {
            execute_mcp_tool(
                &engine,
                &sid,
                caller,
                "peer_consult",
                json!({"target":target,"question":question}),
            )
            .await
        })
    };
    let wait_for_prompt = |handle: &'static str| {
        let engine = &engine;
        async move {
            tokio::time::timeout(FIXTURE_TIMEOUT, async {
                loop {
                    if let Some((MemberStatus::Thinking, Some(id))) =
                        engine.get_member_statuses(sid).await.get(handle)
                        && engine
                            .store
                            .read_trajectory_paginated(
                                id,
                                mh_core::TrajectoryDetailLevel::Full,
                                0,
                                16_384,
                            )
                            .unwrap()
                            .events
                            .iter()
                            .any(|event| event.payload["text"] == "Continuing work")
                    {
                        break id.clone();
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap()
        }
    };
    let writer = start(
        "codex",
        format!(
            "[MOCK:PROGRESS text=\"Writer started\"] [MOCK:SLEEP ms=\"60000\" until=\"{}\"]",
            writer_gate.display()
        ),
        TurnPurpose::OrchestratorTriage,
    );
    let writer_turn = wait_for_prompt("codex").await;
    let runtime = engine.runtime(sid).await.unwrap();
    assert!(runtime.integration_checkout.try_read().is_err());

    let mut events = engine.events_tx.subscribe();
    let worker = start(
        "worker",
        r#"[MOCK:WRITE path="worker.txt" content="merge after the writer"]"#.to_owned(),
        TurnPurpose::Normal,
    );
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                && message.sender_id == "worker"
                && message.metadata["turn_complete"] == true
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(!integration.join("worker.txt").exists());
    let busy = tokio::time::timeout(
        Duration::from_secs(4),
        consult("codex", "worker", "Wait for the pending merge".into()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap_err();
    assert!(busy.to_string().contains("chat_send_message"), "{busy}");

    let reader = consult(
        "codex",
        "claude",
        format!(
            "[MOCK:PROGRESS text=\"Reader started\"] [MOCK:SLEEP ms=\"60000\" until=\"{}\"]",
            reader_gate.display()
        ),
    );
    let reader_turn = wait_for_prompt("claude").await;
    let nested = tokio::time::timeout(
        FIXTURE_TIMEOUT,
        consult("claude", "antigravity", "Confirm the result".into()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert!(
        nested["answer"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    assert_eq!(
        engine
            .store
            .get_trajectory(nested["turn_id"].as_str().unwrap())
            .unwrap()
            .worktree_branch,
        session.integration_branch
    );
    assert!(runtime.integration_checkout.try_read().is_err());

    // The optional context supplied by a caller is not the turn that asked.
    let handoffs = || {
        engine
            .store
            .request_handoffs(sid, "consult-reservation")
            .unwrap()
    };
    let active = handoffs();
    assert_eq!(active.len(), 2);
    let reader_link = active
        .iter()
        .find(|link| link.helper_turn_id == reader_turn)
        .unwrap();
    assert_eq!(reader_link.caller_turn_id, writer_turn);
    assert!(reader_link.waits);
    assert!(reader_link.result.is_none());
    let nested_link = active
        .iter()
        .find(|link| link.helper_turn_id == nested["turn_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(nested_link.caller_turn_id, reader_turn);
    assert!(nested_link.waits);
    assert_eq!(nested_link.result.as_deref(), nested["answer"].as_str());
    assert_eq!(nested_link.status, TurnStatus::Completed);

    reader.abort();
    assert!(reader.await.unwrap_err().is_cancelled());
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let statuses = engine.get_member_statuses(sid).await;
            if engine.store.get_trajectory(&reader_turn).unwrap().status == TurnStatus::Cancelled
                && matches!(statuses.get("codex"), Some((MemberStatus::Thinking, _)))
                && matches!(statuses.get("claude"), Some((MemberStatus::Idle, _)))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let ended = handoffs();
    assert_eq!(ended.len(), 2);
    let cancelled = ended
        .iter()
        .find(|link| link.helper_turn_id == reader_turn)
        .unwrap();
    assert_eq!(cancelled.status, TurnStatus::Cancelled);
    assert!(
        cancelled
            .result
            .as_deref()
            .is_some_and(|text| !text.is_empty())
    );
    assert!(ended.contains(nested_link));
    let mut graph = runtime.wait_for_graph.lock().await;
    graph.try_acquire_edge("claude", "codex").unwrap();
    graph.release_edge("claude", "codex");
    drop(graph);
    assert!(
        engine
            .store
            .list_messages(sid, None, 30)
            .unwrap()
            .iter()
            .any(|message| {
                message.kind == MessageKind::ConsultThread
                    && message.sender_id == "codex"
                    && message.metadata["target"] == "claude"
                    && message.metadata["consult_status"] == "Cancelled"
            })
    );

    std::fs::write(writer_gate, "").unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, writer)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(integration.join("worker.txt").exists());
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn stopping_an_active_curator_does_not_record_a_fallback_job() {
    use mh_core::{MemberStatus, TurnStatus, WsEvent};

    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = temp.path().join("curation-cancel");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("fixture-hold-curation"), "").unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Curation cancellation", root.to_str().unwrap(), true)
        .unwrap();
    let created: Value = reqwest::Client::new()
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"title":"Cancel curation","orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    engine.config.write().await.memory.curation_mode = "orchestrator_llm".into();
    let mut events = engine.events_tx.subscribe();
    let (source, _) = engine
        .execute_member_turn(
            sid,
            "curation-cancel",
            task_for("claude", "Complete an analysis for project memory"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();

    let curator = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::TrajectoryEvent {
                session_id,
                turn_id,
                event,
            } = events.recv().await.unwrap()
                && session_id == sid
                && engine.store.get_trajectory(&turn_id).unwrap().member_handle == "codex"
                && event.payload["text"] == "Continuing work"
            {
                break turn_id;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        engine.store.get_trajectory(&source).unwrap().status,
        TurnStatus::Completed
    );
    assert_eq!(
        engine.store.get_trajectory(&curator).unwrap().status,
        TurnStatus::Running
    );
    assert!(!engine.store.has_job_for_turn(&source).unwrap());

    engine.cancel_all_in_session(sid).await;
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::MemberStatusChanged {
                session_id,
                handle,
                status: MemberStatus::Idle,
                ..
            } = events.recv().await.unwrap()
                && session_id == sid
                && handle == "codex"
            {
                break;
            }
        }
        let runtime = engine.runtime(sid).await.unwrap();
        let lock = Arc::clone(&runtime.member_locks.lock().await["codex"]);
        drop(lock.lock().await);
    })
    .await
    .unwrap();
    assert_eq!(
        engine.store.get_trajectory(&curator).unwrap().status,
        TurnStatus::Cancelled
    );
    assert!(!engine.store.has_job_for_turn(&source).unwrap());
    assert!(
        engine
            .store
            .recall_jobs(&project.id, None, 10)
            .unwrap()
            .is_empty()
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn read_only_orchestrator_preserves_dirty_integration_and_routes_its_handoff() {
    use mh_core::{TurnStatus, WsEvent};

    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = temp.path().join("read-only-orchestrator");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("tracked.txt"), "committed\n").unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Read-only orchestrator", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({
            "title":"Read-only handoff",
            "orchestrator_member":"codex",
            "members":[
                {"handle":"codex","adapter_id":"codex"},
                {"handle":"claude","adapter_id":"claude","read_only":true}
            ]
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    http.patch(format!("{base}/api/sessions/{sid}"))
        .json(&json!({"check_command_override":"echo unexpected check"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        engine
            .store
            .get_session(sid)
            .unwrap()
            .check_command_override
            .as_deref(),
        Some("echo unexpected check")
    );
    let integration =
        std::path::Path::new(created["session"]["integration_wt_path"].as_str().unwrap());
    let git = |args: &[&str]| {
        let result = std::process::Command::new("git")
            .args(args)
            .current_dir(integration)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    let head = mh_acp::get_head_sha(integration).await.unwrap();
    let tracked = integration.join("tracked.txt");
    let untracked = integration.join("notes.txt");
    std::fs::write(&tracked, "staged\n").unwrap();
    git(&["add", "--", "tracked.txt"]);
    std::fs::write(&tracked, "unstaged\n").unwrap();
    std::fs::write(&untracked, "user notes\n").unwrap();
    let before = git(&["status", "--porcelain=v1", "--untracked-files=all"]);
    assert_eq!(before, b"MM tracked.txt\n?? notes.txt\n");

    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let chain = "read-only-orchestrator";
    let mut task = task_for(
        "codex",
        r#"[MOCK:WRITE path="tracked.txt" content="unexpected"] [MOCK:MCP tool="chat_send_message" args={"to":["claude"],"content":"Review whether the user's staged changes and unstaged notes are ready for the next integration step."}]"#,
    );
    task.access.read_only = true;
    let mut events = engine.events_tx.subscribe();
    let (turn, _) = engine
        .execute_member_turn(sid, chain, task, TurnPurpose::OrchestratorTriage)
        .await
        .unwrap();
    let peer = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                && message.session_id == sid
                && message.chain_id == chain
                && message.sender_id == "claude"
                && message.metadata["turn_complete"] == true
                && let Some(turn_id) = message.turn_id
            {
                break engine.store.get_trajectory(&turn_id).unwrap();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(peer.status, TurnStatus::Completed);
    assert!(
        engine
            .store
            .list_messages(sid, None, 20)
            .unwrap()
            .iter()
            .any(|message| {
                message.chain_id == chain
                    && message.turn_id.as_deref() == Some(peer.turn_id.as_str())
            })
    );

    assert!(!engine.store.has_job_for_turn(&turn).unwrap());
    assert_eq!(
        mh_acp::get_head_sha(integration).await.as_deref(),
        Some(head.as_str())
    );
    assert_eq!(git(&["show", ":tracked.txt"]), b"staged\n");
    assert_eq!(
        git(&["status", "--porcelain=v1", "--untracked-files=all"]),
        before
    );
    assert_eq!(std::fs::read(tracked).unwrap(), b"unstaged\n");
    assert_eq!(std::fs::read(untracked).unwrap(), b"user notes\n");
    assert!(
        engine
            .store
            .get_session(sid)
            .unwrap()
            .last_check_status
            .is_none()
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_parallel_worktrees_consult_cycle_trajectory_orchestrator_and_promote() {
    let (base_url, switch, _auth, srv) = start_test_server(false).await;
    let http = reqwest::Client::new();

    let tmp_repo = tempfile::tempdir().unwrap();
    let repo_root = tmp_repo.path();
    std::fs::write(repo_root.join("README.md"), "# Test Repo\n").unwrap();
    init_git_repo(repo_root).await.unwrap();

    // 1. Create project & session via REST API
    let proj_resp: Value = http
        .post(format!("{base_url}/api/projects"))
        .json(&json!({ "root_path": repo_root.to_string_lossy() }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let project_id = proj_resp["project"]["id"].as_str().unwrap().to_string();

    let sess_resp: Value = http
        .post(format!("{base_url}/api/projects/{project_id}/sessions"))
        .json(&json!({
            "title": "E2E Switch Session",
            "orchestrator_member": "antigravity"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = sess_resp["session"]["id"].as_str().unwrap().to_string();
    let int_wt = sess_resp["session"]["integration_wt_path"]
        .as_str()
        .unwrap()
        .to_string();

    let original_claude = {
        let mut config = switch.config.write().await;
        let adapter = config.adapters.get_mut("claude").unwrap();
        std::mem::replace(
            &mut adapter.command,
            repo_root.join("missing-claude").display().to_string(),
        )
    };
    let missing = switch
        .submit_orchestrator_dispatch(
            &session_id,
            "antigravity",
            "Use Claude".into(),
            vec![DispatchTaskSpec {
                access: Default::default(),
                target: "@claude".into(),
                model: None,
                effort: None,
                task_brief: "Test".into(),
                mode: "parallel".into(),
            }],
        )
        .await
        .unwrap_err();
    assert!(
        missing
            .to_string()
            .contains("Unavailable harnesses: @claude")
    );
    assert!(missing.to_string().contains("@codex"));
    assert!(
        switch
            .handle_user_message(&session_id, "@claude test".into())
            .await
            .is_err()
    );
    assert!(
        switch
            .store
            .list_messages(&session_id, None, 10)
            .unwrap()
            .is_empty()
    );
    switch
        .config
        .write()
        .await
        .adapters
        .get_mut("claude")
        .unwrap()
        .command = original_claude;

    // 2. Parallel @codex + @claude disjoint edits -> clean zero-token auto-merge
    let req_a = http
        .post(format!("{base_url}/api/sessions/{session_id}/messages"))
        .json(&json!({
            "content": "@codex [MOCK:WRITE path=\"codex.txt\" content=\"hello from codex\\n\"]"
        }))
        .send();
    let req_b = http
        .post(format!("{base_url}/api/sessions/{session_id}/messages"))
        .json(&json!({
            "content": "@claude [MOCK:WRITE path=\"claude.txt\" content=\"hello from claude\\n\"]"
        }))
        .send();
    let (ra, rb) = tokio::join!(req_a, req_b);
    for (handle, response) in [("codex", ra), ("claude", rb)] {
        let request: Value = response
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let chain = request["message"]["chain_id"].as_str().unwrap();
        wait_for_curated_executor(&switch, &project_id, &session_id, chain, handle).await;
        assert!(
            std::path::Path::new(&int_wt)
                .join(format!("{handle}.txt"))
                .exists()
        );
    }
    // Main checkout must still be clean before Promote
    assert!(!repo_root.join("codex.txt").exists());

    // 3. Peer consult over the real MCP bridge protocol in the test subprocess.
    let consult: Value = http.post(format!("{base_url}/api/sessions/{session_id}/messages"))
        .json(&json!({
            "content": "@codex [MOCK:MCP tool=\"peer_consult\" args={\"target\":\"claude\",\"question\":\"Verify API shape\"}]"
        }))
        .send()
        .await
        .unwrap().error_for_status().unwrap().json().await.unwrap();
    let consult_chain = consult["message"]["chain_id"].as_str().unwrap();
    wait_for_curated_executor(&switch, &project_id, &session_id, consult_chain, "codex").await;

    // 4. Verify WaitForGraph cycle detection prevents deadlocks
    {
        let rt = switch.runtime(&session_id).await.unwrap();
        rt.wait_for_graph
            .lock()
            .await
            .try_acquire_edge("claude", "codex")
            .unwrap();
        let (_, reply) = switch.execute_member_turn(
            &session_id,
            consult_chain,
            task_for("codex", r#"[MOCK:MCP tool="peer_consult" args={"target":"claude","question":"Loop back?"}]"#),
            TurnPurpose::Normal,
        ).await.unwrap();
        assert!(reply.contains("consult cycle detected"), "{reply}");
        rt.wait_for_graph.lock().await.clear();
    }

    // 5. Verify trajectory_read appears in turn steps without a standalone chat row.
    let trajs = switch
        .store
        .list_trajectories(&session_id, Some("codex"), 10)
        .unwrap();
    let codex_turn = trajs.first().unwrap().turn_id.clone();
    let _ = execute_mcp_tool(
        &switch,
        &session_id,
        "claude",
        "trajectory_read",
        json!({ "turn_id": codex_turn, "detail": "diffs" }),
    )
    .await
    .unwrap();
    assert!(
        !switch
            .store
            .list_messages(&session_id, None, 100)
            .unwrap()
            .iter()
            .any(|message| message.kind == MessageKind::ActivityPill),
        "an idle bridge caller must not add an activity pill"
    );
    let read = format!(
        r#"[MOCK:MCP tool="trajectory_read" args={{"turn_id":{codex_turn:?},"detail":"diffs"}}]"#
    );
    switch
        .execute_member_turn(
            &session_id,
            "read-trajectory",
            task_for("claude", &read),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let msgs_after_read = switch.store.list_messages(&session_id, None, 100).unwrap();
    assert!(
        !msgs_after_read
            .iter()
            .any(|m| m.kind == MessageKind::ActivityPill)
    );
    let read_turn = switch
        .store
        .list_trajectories(&session_id, Some("claude"), 1)
        .unwrap()
        .remove(0);
    let events = switch
        .store
        .list_trajectory_events(&read_turn.turn_id)
        .unwrap();
    assert!(events.iter().any(|event| event.payload["title"]
        == "meta-harness-switch: trajectory_read"
        && event.payload["status"] == "completed"
        && event.payload["rawInput"]["arguments"]["turn_id"] == codex_turn));

    // 6. Test Orchestrator quota-aware dispatch + 429 cooldown avoidance + curated memory
    switch.quota.mark_rate_limited("codex", 600).await;
    switch
        .quota
        .configure_adapter("claude", Some("pro".into()), false, Some(95.0), Some(95.0))
        .await;
    switch
        .quota
        .configure_adapter(
            "antigravity",
            Some("pro".into()),
            false,
            Some(30.0),
            Some(60.0),
        )
        .await;

    let dispatched: Value = http
        .post(format!("{base_url}/api/sessions/{session_id}/messages"))
        .json(&json!({
            "content": "[MOCK:ORCH_AUTO] Build distributed cache architecture"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let dispatch_chain = dispatched["message"]["chain_id"].as_str().unwrap();
    wait_for_curated_executor(&switch, &project_id, &session_id, dispatch_chain, "claude").await;

    let messages = switch.store.list_messages(&session_id, None, 150).unwrap();
    let cards: Vec<_> = messages
        .iter()
        .filter(|m| m.kind == MessageKind::DispatchCard)
        .collect();
    assert_eq!(
        cards.len(),
        1,
        "Unexpected orchestrator dispatches: {cards:?}"
    );
    assert_eq!(cards[0].chain_id, dispatch_chain);
    assert_eq!(cards[0].recipients, ["claude"]);
    assert_eq!(cards[0].metadata["status"], "dispatched");
    let consults: Vec<_> = messages
        .iter()
        .filter(|m| m.kind == MessageKind::ConsultThread)
        .collect();
    assert_eq!(
        consults.len(),
        2,
        "Expected one consult question and one answer: {consults:?}"
    );
    let question = consults.iter().find(|m| m.parent_msg_id.is_none()).unwrap();
    let answer = consults
        .iter()
        .find(|m| m.parent_msg_id.as_deref() == Some(question.id.as_str()))
        .unwrap();
    assert_eq!(question.chain_id, consult_chain);
    assert_eq!(question.sender_id, "codex");
    assert_eq!(answer.chain_id, consult_chain);
    assert_eq!(answer.sender_id, "claude");

    // 7. Serve preview file from worktree & block traversal, then promote via Squash & verify diff resets
    let preview_ok = http
        .get(format!(
            "{base_url}/api/sessions/{session_id}/files/codex.txt"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(preview_ok.status(), reqwest::StatusCode::OK);
    assert!(
        preview_ok
            .text()
            .await
            .unwrap()
            .contains("hello from codex")
    );

    let preview_escape = http
        .get(format!(
            "{base_url}/api/sessions/{session_id}/files/..%2FREADME.md"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(preview_escape.status(), reqwest::StatusCode::NOT_FOUND);

    let reviewed: Value = http
        .get(format!("{base_url}/api/sessions/{session_id}/diff"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let target = reviewed["diff"]["project_checkout"]["head_sha"]
        .as_str()
        .unwrap();
    let header: Value = http
        .get(format!(
            "{base_url}/api/sessions/{session_id}/diff?summary=true"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(header["diff"]["diff_stat"], reviewed["diff"]["diff_stat"]);
    assert_eq!(
        header["diff"]["ahead_commits"],
        reviewed["diff"]["ahead_commits"]
    );
    assert!(header["diff"].get("unified_diff").is_none());
    assert!(header["diff"].get("project_checkout").is_none());
    assert_eq!(reviewed["diff"]["base_commit_sha"], target);
    assert!(reviewed["diff"]["project_checkout"]["blocked_reason"].is_null());
    let stale = http
        .post(format!("{base_url}/api/sessions/{session_id}/promote"))
        .json(&json!({"mode":"squash", "expected_target_sha":"stale-review"}))
        .send()
        .await
        .unwrap();
    let stale_status = stale.status();
    let stale_body = stale.text().await.unwrap();
    assert_eq!(stale_status, reqwest::StatusCode::CONFLICT, "{stale_body}");
    assert!(
        stale_body.contains("target branch changed after review"),
        "{stale_body}"
    );
    assert_eq!(
        mh_acp::get_head_sha(repo_root).await.as_deref(),
        Some(target)
    );
    let prom_resp = http
        .post(format!("{base_url}/api/sessions/{session_id}/promote"))
        .json(&json!({ "mode": PromoteMode::Squash, "expected_target_sha": target }))
        .send()
        .await
        .unwrap();
    let prom_status = prom_resp.status();
    if prom_status != reqwest::StatusCode::OK
        || !repo_root.join("codex.txt").exists()
        || !repo_root.join("claude.txt").exists()
    {
        let promote_body = prom_resp.text().await.unwrap();
        switch.supervisor.shutdown_all().await;
        srv.abort();
        panic!(
            "promote check failed (status={prom_status}, codex={}, claude={}); response: {promote_body}; stale request: {stale_body}",
            repo_root.join("codex.txt").exists(),
            repo_root.join("claude.txt").exists()
        );
    }

    let diff_after: Value = http
        .get(format!("{base_url}/api/sessions/{session_id}/diff"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(diff_after["diff"]["ahead_commits"], 0);
    assert_eq!(diff_after["diff"]["diff_stat"]["files_changed"], 0);

    // 8. Delete session -> worktrees pruned cleanly
    let del_resp = http
        .delete(format!("{base_url}/api/sessions/{session_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(switch.supervisor.active_process_count().await, 0);
    assert!(
        !repo_root
            .join(".meta-harness/worktrees")
            .join(&session_id)
            .exists()
    );

    switch.supervisor.shutdown_all().await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_new_session_title_auto_renames_context_defaults_and_web_shell() {
    let (base_url, switch, _auth, srv) = start_test_server(false).await;
    let http = reqwest::Client::new();

    let tmp_repo = tempfile::tempdir().unwrap();
    let repo_root = tmp_repo.path();
    std::fs::create_dir_all(repo_root.join("sub")).unwrap();
    std::fs::write(repo_root.join("sub/keep.txt"), "ok\n").unwrap();
    std::fs::write(repo_root.join("README.md"), "# Test Repo\n").unwrap();
    init_git_repo(repo_root).await.unwrap();

    // OS native picker & terminal disabled
    let pick: Value = http
        .post(format!("{base_url}/api/fs/pick-folder"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pick["supported"], false);

    // Save adapter model/effort defaults
    let def_resp = http
        .patch(format!("{base_url}/api/adapters/codex/defaults"))
        .json(&json!({ "default_model": "gpt-5.4-mini", "default_effort": "high" }))
        .send()
        .await
        .unwrap();
    assert_eq!(def_resp.status(), reqwest::StatusCode::OK);

    let proj_resp: Value = http
        .post(format!("{base_url}/api/projects"))
        .json(&json!({ "root_path": repo_root.to_string_lossy() }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let project_id = proj_resp["project"]["id"].as_str().unwrap().to_string();

    // Creating a session with omitted title uses "New session" and seeds adapter defaults
    let sess_resp: Value = http
        .post(format!("{base_url}/api/projects/{project_id}/sessions"))
        .json(&json!({ "orchestrator_member": "codex" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sess_resp["session"]["title"], "New session");
    let session_id = sess_resp["session"]["id"].as_str().unwrap().to_string();
    let codex_member = sess_resp["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["handle"] == "codex")
        .unwrap();
    assert_eq!(codex_member["active_model"], "gpt-5.4-mini");
    assert_eq!(codex_member["active_effort"], "high");

    // OS terminal endpoint returns 400
    let os_term = http
        .post(format!(
            "{base_url}/api/sessions/{session_id}/open-terminal"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(os_term.status(), reqwest::StatusCode::BAD_REQUEST);

    // Web shell supports cd inside workspace and rejects escaping
    let cd_ok: Value = http
        .post(format!("{base_url}/api/sessions/{session_id}/run-command"))
        .json(&json!({ "command": "cd sub" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cd_ok["exit_code"], 0);
    assert!(cd_ok["cwd"].as_str().unwrap().ends_with("sub"));
    let cd_main: Value = http
        .post(format!("{base_url}/api/sessions/{session_id}/run-command"))
        .json(&json!({ "command": format!("cd \"{}\"", repo_root.display()) }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cd_main["exit_code"], 1);

    let file = http
        .get(format!(
            "{base_url}/api/sessions/{session_id}/files/README.md"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(file.status(), reqwest::StatusCode::OK);
    assert!(
        file.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .starts_with("sandbox")
    );

    // Per-member model config update works
    let cfg_upd: Value = http
        .patch(format!(
            "{base_url}/api/sessions/{session_id}/members/codex/config"
        ))
        .json(&json!({ "active_model": "gpt-5.4" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg_upd["member"]["active_model"], "gpt-5.4");

    // Context usage endpoint returns breakdown
    let ctx_resp: Value = http
        .get(format!("{base_url}/api/sessions/{session_id}/context"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !ctx_resp["context"]["members"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // First user message triggers background LLM session auto-title replacement
    http.post(format!("{base_url}/api/sessions/{session_id}/messages"))
        .json(&json!({ "content": "Build distributed pelican tracker" }))
        .send()
        .await
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    loop {
        let s = switch.store.get_session(&session_id).unwrap();
        if s.title != "New session" {
            assert!(!s.title.trim().is_empty());
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for auto session title"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    switch.supervisor.shutdown_all().await;
    srv.abort();
}

async fn start_test_server_with_paths() -> (
    String,
    Arc<SwitchEngine>,
    tokio::task::JoinHandle<()>,
    tempfile::TempDir,
    AppPaths,
) {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let paths = AppPaths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        workspaces_dir: base.join("workspaces"),
    };
    let store = Store::open(&paths.db_path()).unwrap();
    let (base_url, switch, handle) = serve_test_store(paths.clone(), store).await;
    (base_url, switch, handle, tmp, paths)
}

async fn serve_test_store(
    paths: AppPaths,
    store: Store,
) -> (String, Arc<SwitchEngine>, tokio::task::JoinHandle<()>) {
    let cfg = mock_app_config();
    let supervisor = AcpSupervisor::new(300);
    let quota = Arc::new(QuotaTracker::new());
    let exe = std::path::PathBuf::from(env!("CARGO_BIN_EXE_mh-test-fixture"));
    let bridge_token = "test_bridge_secret_123".to_string();

    let switch = SwitchEngine::new_with_paths(
        cfg,
        store,
        supervisor,
        quota,
        exe,
        String::new(),
        bridge_token,
        paths.clone(),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let auth = AuthConfig::for_listener(address, false, None).unwrap();
    let state = AppState {
        switch: Arc::clone(&switch),
        auth,
        harness_jobs: Default::default(),
        github: Default::default(),
        terminals: Default::default(),
    };

    let base_url = format!("http://{address}");
    switch
        .set_internal_mcp_url(format!("{base_url}/internal/mcp"))
        .await;

    let app = build_router(state.clone()).merge(build_bridge_router(state));
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (base_url, switch, handle)
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn private_worker_git_cancel_and_restart_resume_only_the_retained_turn() {
    use interrupted_git::private_git;
    use mh_acp::worktree::{verify_managed_checkout, worker_git::WorkerGitStage};
    use mh_core::{
        AccessScopeSpec, IsolationMode, MemberRole, PermissionPolicy, SenderKind, WsEvent,
    };
    use mh_store::{CreateSessionParams, NewMessageParams, UpsertMemberParams};
    use std::path::Path;

    fn engine(paths: AppPaths, workspace: &Path) -> Arc<SwitchEngine> {
        let mut config = mock_app_config();
        config.git.auto_merge_clean_turns = false;
        config.memory.curation_mode = "deterministic".into();
        SwitchEngine::new_with_workspace_root(
            config,
            Store::open(&paths.db_path()).unwrap(),
            AcpSupervisor::new(300),
            Arc::new(QuotaTracker::new()),
            Path::new(env!("CARGO_BIN_EXE_mh-test-fixture")).into(),
            String::new(),
            "private-git-fixture".into(),
            paths,
            Some(workspace.to_path_buf()),
        )
    }

    for interrupted_at in ["stop", "running", "dirty-restart", "ref-published"] {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let paths = AppPaths {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            workspaces_dir: root.join("workspaces"),
        };
        let project_root = root.join("project");
        std::fs::create_dir(&project_root).unwrap();
        std::fs::write(
            project_root.join("baseline.txt"),
            "committed before the turn",
        )
        .unwrap();
        init_git_repo(&project_root).await.unwrap();
        let before = engine(paths.clone(), &root);
        let project = before
            .store
            .upsert_project("Private Git", project_root.to_str().unwrap(), true)
            .unwrap();
        let session = before
            .store
            .create_session(CreateSessionParams {
                id: None,
                project_id: Some(project.id),
                title: "Private Git turn".into(),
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
        before
            .store
            .upsert_member(UpsertMemberParams {
                session_id: session.id.clone(),
                handle: "codex".into(),
                adapter_id: "codex".into(),
                display_name: "Fixture".into(),
                role: MemberRole::Executor,
                persona_prompt: String::new(),
                worktree_branch: None,
                worktree_path: None,
                access: AccessScopeSpec {
                    writable_paths: vec!["accepted.txt".into()],
                    ..Default::default()
                },
            })
            .unwrap();
        if interrupted_at == "dirty-restart" {
            before.session_workspace(&session).await.unwrap();
            let refreshed = before.store.get_session(&session.id).unwrap();
            let checkout = before
                .ensure_executor_checkout(
                    &refreshed,
                    &project_root,
                    refreshed.integration_branch.as_deref().unwrap(),
                    "codex",
                )
                .await
                .unwrap();
            std::fs::write(
                checkout.path.join("baseline.txt"),
                "owner draft before turn",
            )
            .unwrap();
        }
        let gate = root.join("continue-private-turn");
        let brief = format!(
            r#"[MOCK:PROGRESS text="Private worker waiting"] [MOCK:SLEEP ms="60000" until="{}"] [MOCK:REPLY text="Private resume done"]"#,
            gate.display(),
        );
        let mut events = before.events_tx.subscribe();
        let running = tokio::spawn({
            let before = Arc::clone(&before);
            let id = session.id.clone();
            async move {
                before
                    .execute_member_turn(
                        &id,
                        "first-private",
                        task_for("codex", &brief),
                        TurnPurpose::Normal,
                    )
                    .await
            }
        });
        let original_turn = tokio::time::timeout(FIXTURE_TIMEOUT, async {
            let mut anchor: Option<mh_core::ChatMessage> = None;
            loop {
                let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap() else {
                    continue;
                };
                if message.chain_id != "first-private" || message.sender_id != "codex" {
                    continue;
                }
                if message.content.is_empty() && message.metadata["resume_private_git"].is_object()
                {
                    anchor = Some(message);
                } else if message.content == "Private worker waiting" {
                    let anchor =
                        anchor.expect("the private recovery anchor precedes the worker reply");
                    assert_eq!(message.id, anchor.id);
                    assert!(message.seq > anchor.seq);
                    assert_eq!(message.metadata["resume_anchor_seq"], anchor.seq);
                    assert_eq!(
                        message.metadata["resume_private_git"],
                        anchor.metadata["resume_private_git"]
                    );
                    assert_eq!(message.metadata["streaming"], true);
                    break message.turn_id.unwrap();
                }
            }
        })
        .await
        .unwrap();
        let initial_messages = before.store.list_messages(&session.id, None, 20).unwrap();
        let initial_message = initial_messages
            .iter()
            .find(|message| message.turn_id.as_deref() == Some(original_turn.as_str()))
            .unwrap();
        let recovery = &initial_message.metadata["resume_private_git"];
        assert_eq!(
            recovery["initially_dirty"],
            interrupted_at == "dirty-restart"
        );
        assert_eq!(
            recovery["clean_head"].is_string(),
            interrupted_at != "dirty-restart"
        );
        let checkout = mh_acp::member_worktree_path(&project_root, &session.id, "codex");
        let verified = verify_managed_checkout(&project_root, &checkout)
            .await
            .unwrap();
        let public_tip = verified.head().to_owned();
        let private = WorkerGitStage::retained_location(&paths.data_dir, &original_turn)
            .unwrap()
            .join("private");
        std::fs::write(
            checkout.join("accepted.txt"),
            "private until explicit resume",
        )
        .unwrap();
        private_git(
            &private,
            &checkout,
            verified.common_dir(),
            &["add", "--", "accepted.txt"],
        )
        .await;
        private_git(
            &private,
            &checkout,
            verified.common_dir(),
            &["commit", "-m", "Private accepted change"],
        )
        .await;
        let accepted = private_git(
            &private,
            &checkout,
            verified.common_dir(),
            &["rev-parse", "HEAD"],
        )
        .await;
        if interrupted_at == "dirty-restart" {
            std::fs::write(checkout.join("baseline.txt"), "newer draft at interruption").unwrap();
        }
        assert_ne!(accepted, public_tip);
        assert_eq!(
            mh_acp::get_head_sha(&checkout).await.as_deref(),
            Some(public_tip.as_str())
        );
        if interrupted_at == "stop" {
            before.cancel_all_in_session(&session.id).await;
            assert!(matches!(
                running.await.unwrap(),
                Err(SwitchError::Cancelled)
            ));
            private_git(
                &private,
                &checkout,
                verified.common_dir(),
                &["commit", "--allow-empty", "-m", "Late old worker change"],
            )
            .await;
            assert_ne!(
                private_git(
                    &private,
                    &checkout,
                    verified.common_dir(),
                    &["rev-parse", "HEAD"]
                )
                .await,
                accepted
            );
        } else {
            running.abort();
            assert!(running.await.unwrap_err().is_cancelled());
        }
        before.supervisor.shutdown_all().await;
        let interrupted_index = if interrupted_at == "ref-published" {
            let original = verified.git_dir().join("index");
            let old_index = std::fs::read(&original).unwrap();
            let id = format!("turn_{}", uuid::Uuid::new_v4().simple());
            let stage =
                WorkerGitStage::prepare(&verified, &paths.data_dir, &id, Some(&original_turn))
                    .await
                    .unwrap();
            let sealed = stage.seal().await.unwrap();
            let saved_dir = sealed
                .git_environment()
                .iter()
                .find(|(key, _)| key == "GIT_DIR")
                .map(|(_, path)| std::path::PathBuf::from(path))
                .unwrap();
            let intended_index = std::fs::read(saved_dir.join("index")).unwrap();
            let prepared = sealed.prepare_publication(&verified).await.unwrap();
            assert_eq!(prepared.candidate(), accepted);
            prepared.publish(&verified).await.unwrap();

            // Recreate an interruption after the ref CAS and before index installation.
            let retained = WorkerGitStage::retained_location(&paths.data_dir, &id).unwrap();
            assert!(retained.join("publication.json").is_file());
            std::fs::create_dir_all(&saved_dir).unwrap();
            std::fs::write(saved_dir.join("index"), &intended_index).unwrap();
            std::fs::write(original, &old_index).unwrap();
            std::fs::remove_file(retained.join("published")).unwrap();
            let mut metadata = initial_message.metadata.clone();
            metadata["resume_private_git"]["stage_id"] = json!(id);
            before
                .store
                .update_message(
                    &initial_message.id,
                    &initial_message.content,
                    Some(metadata),
                )
                .unwrap();
            Some(intended_index)
        } else {
            None
        };
        drop(before);
        let after = engine(paths, &root);
        after.store.reconcile_startup_state().unwrap();
        assert_eq!(
            mh_acp::get_head_sha(&checkout).await.as_deref(),
            Some(if interrupted_index.is_some() {
                accepted.as_str()
            } else {
                public_tip.as_str()
            })
        );
        let interrupted = after
            .store
            .list_messages(&session.id, None, 20)
            .unwrap()
            .into_iter()
            .find(|message| {
                message.turn_id.as_deref() == Some(original_turn.as_str())
                    && (message.metadata["cancelled"] == true
                        || message.metadata["interrupted"] == true)
            })
            .unwrap();
        if interrupted_at == "dirty-restart" {
            let error = after
                .resume_turn(&session.id, &interrupted.id)
                .await
                .unwrap_err()
                .to_string();
            let manifest = Path::new(recovery["recovery_material"].as_str().unwrap());
            assert!(error.contains(manifest.to_str().unwrap()), "{error}");
            assert!(
                error.contains(private.parent().unwrap().to_str().unwrap()),
                "{error}"
            );
            assert!(error.contains(checkout.to_str().unwrap()), "{error}");
            let saved: Value = serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
            let file = saved["paths"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["path"]["text"] == "baseline.txt")
                .unwrap();
            let stored = manifest
                .parent()
                .unwrap()
                .join(file["entry"]["saved"].as_str().unwrap());
            assert_eq!(
                std::fs::read_to_string(stored).unwrap(),
                "owner draft before turn"
            );
            assert_eq!(
                std::fs::read_to_string(checkout.join("baseline.txt")).unwrap(),
                "newer draft at interruption"
            );
            after.supervisor.shutdown_all().await;
            continue;
        }
        if interrupted_index.is_some() {
            // The accepted journal can be repaired even after the old task has
            // been superseded and its original adapter can no longer run.
            after
                .config
                .write()
                .await
                .adapters
                .get_mut("codex")
                .unwrap()
                .enabled = false;
            after
                .store
                .append_message(NewMessageParams {
                    id: None,
                    session_id: session.id.clone(),
                    chain_id: "superseding-private-task".into(),
                    parent_msg_id: None,
                    sender_kind: SenderKind::User,
                    sender_id: "user".into(),
                    recipients: vec![],
                    kind: MessageKind::Text,
                    content: "A later task superseded the interrupted turn.".into(),
                    turn_id: None,
                    metadata: json!({}),
                })
                .unwrap();
        } else {
            std::fs::write(gate, "").unwrap();
        }
        let mut events = after.events_tx.subscribe();
        let resumed = after
            .resume_turn(&session.id, &interrupted.id)
            .await
            .unwrap();
        if let Some(index) = interrupted_index {
            assert_eq!(resumed.metadata["recovered_git_commit"], accepted);
            assert_eq!(
                std::fs::read(verified.git_dir().join("index")).unwrap(),
                index
            );
            assert_eq!(
                after
                    .resume_turn(&session.id, &interrupted.id)
                    .await
                    .unwrap()
                    .id,
                resumed.id
            );
            assert_eq!(
                after
                    .store
                    .list_trajectories(&session.id, None, 20)
                    .unwrap()
                    .len(),
                1
            );
            after.supervisor.shutdown_all().await;
            continue;
        }
        let completed = tokio::time::timeout(FIXTURE_TIMEOUT, async {
            loop {
                if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                    && message.chain_id == resumed.chain_id
                    && message.metadata["turn_complete"] == true
                {
                    break message;
                }
            }
        })
        .await
        .unwrap();
        assert!(
            completed.content.contains("Private resume done"),
            "{completed:?}"
        );
        assert_eq!(
            mh_acp::get_head_sha(&checkout).await.as_deref(),
            Some(accepted.as_str())
        );
        assert_eq!(
            std::fs::read_to_string(checkout.join("accepted.txt")).unwrap(),
            "private until explicit resume"
        );
        after.supervisor.shutdown_all().await;
    }
}

#[tokio::test]
async fn inactivity_retires_silent_turns_but_allows_human_waits() {
    use mh_core::WsEvent;
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/sessions"))
        .json(&json!({
            "title":"Watchdog", "isolation_mode":"shared_cwd", "orchestrator_member":"codex",
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    engine
        .config
        .write()
        .await
        .switch
        .stream_inactivity_timeout_secs = 1;
    let silent = tokio::time::timeout(
        Duration::from_secs(25),
        engine.execute_member_turn(
            sid,
            "silent",
            task_for(
                "codex",
                r#"[MOCK:PROGRESS text="Partial progress"] [MOCK:SLEEP ms="60000"]"#,
            ),
            TurnPurpose::Normal,
        ),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(silent, SwitchError::Acp(mh_acp::AcpError::Timeout(detail)) if detail == "Harness stream stalled with no activity.")
    );
    assert!(
        engine
            .supervisor
            .get_discovered_options(sid, "codex")
            .await
            .is_empty()
    );
    let messages = engine.store.list_messages(sid, None, 20).unwrap();
    let error = messages
        .iter()
        .find(|message| message.metadata["error"] == true)
        .unwrap();
    assert_eq!(error.metadata["error_reason"], "timeout");
    assert!(error.metadata["resume_brief"].is_string());

    for (directive, is_permission) in [
        ("[MOCK:ASK_PERMISSION]", true),
        (
            r#"[MOCK:MCP tool="user_ask_question" args={"question":"Continue the fixture?"}]"#,
            false,
        ),
    ] {
        let mut events = engine.events_tx.subscribe();
        let worker = tokio::spawn({
            let engine = Arc::clone(&engine);
            let sid = sid.to_owned();
            async move {
                engine
                    .execute_member_turn(
                        &sid,
                        "waiting",
                        task_for("codex", directive),
                        TurnPurpose::Normal,
                    )
                    .await
            }
        });
        let path = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                match events.recv().await.unwrap() {
                    WsEvent::PermissionRequested { prompt } if is_permission => {
                        break format!("permissions/{}", prompt.request_id);
                    }
                    WsEvent::ChatMessageCreated { message }
                        if !is_permission && message.kind == MessageKind::UserQuestion =>
                    {
                        break format!("questions/{}", message.id);
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        assert!(!worker.is_finished(), "a human wait triggered the watchdog");
        let decision = if is_permission {
            json!({"option_id":"once"})
        } else {
            json!({"action":"decline"})
        };
        http.post(format!("{base}/api/sessions/{sid}/{path}"))
            .json(&decision)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(20), worker)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn cancellation_fences_late_mcp_mutations_and_git_updates() {
    use mh_core::WsEvent;
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let repo = temp.path().join("fence-project");
    std::fs::create_dir(&repo).unwrap();
    init_git_repo(&repo).await.unwrap();
    let project = engine
        .store
        .upsert_project("Fences", repo.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"title":"Fence", "orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let rt = engine.runtime(sid).await.unwrap();
    let git = rt.git_merge_lock.lock().await;
    let mut events = engine.events_tx.subscribe();
    let worker = tokio::spawn({
        let engine = Arc::clone(&engine);
        let sid = sid.to_owned();
        async move {
            engine
                .execute_member_turn(
                    &sid,
                    "git-fence",
                    task_for(
                        "claude",
                        r#"[MOCK:WRITE path="late.txt" content="uncommitted"]"#,
                    ),
                    TurnPurpose::Normal,
                )
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                && message.sender_id == "claude"
                && message.metadata["turn_complete"] == true
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    http.post(format!("{base}/api/sessions/{sid}/cancel"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    for (caller, tool, args) in [
        (
            "claude",
            "chat_send_message",
            json!({"content":"late send"}),
        ),
        (
            "codex",
            "orchestrator_dispatch",
            json!({"dispatches":[task_for("claude","late dispatch")]}),
        ),
    ] {
        let result: Value = http.post(format!("{base}/internal/mcp"))
            .bearer_auth(engine.member_bridge_token(sid, caller))
            .json(&json!({"session_id":sid, "caller":caller,"action":"call","tool_name":tool,"arguments":args}))
            .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(result["isError"], true);
        assert_eq!(result["error"], "operation cancelled");
    }
    drop(git);
    tokio::time::timeout(Duration::from_secs(20), worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let session = engine.store.get_session(sid).unwrap();
    let integration = std::path::PathBuf::from(session.integration_wt_path.unwrap());
    let executor = std::path::PathBuf::from(
        engine
            .store
            .get_member(sid, "claude")
            .unwrap()
            .worktree_path
            .unwrap(),
    );
    assert!(executor.join("late.txt").is_file());
    assert!(!integration.join("late.txt").exists());
    assert_eq!(
        mh_acp::get_head_sha(&executor).await,
        mh_acp::get_head_sha(&integration).await
    );
    assert!(
        engine
            .store
            .recall_jobs(&project.id, None, 10)
            .unwrap()
            .is_empty()
    );
    assert!(
        !engine
            .store
            .list_messages(sid, None, 20)
            .unwrap()
            .iter()
            .any(|message| message.content == "late send"
                || message.kind == MessageKind::DispatchCard)
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn hibernated_executor_reopens_the_same_checkout_and_acp_session() {
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    let client = reqwest::Client::new();
    let created: Value = client
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title":"Hibernate executor", "orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    engine
        .execute_member_turn(
            sid,
            "first",
            task_for("codex", r#"[MOCK:WRITE path="kept.txt" content="kept"]"#),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let initial = engine.store.get_member(sid, "codex").unwrap();
    let path = std::path::PathBuf::from(initial.worktree_path.as_deref().unwrap());
    assert!(path.join("kept.txt").is_file());
    assert!(engine.supervisor.hibernate_member(sid, "codex").await);
    assert!(
        !path.exists(),
        "clean integrated executor was not dehydrated"
    );
    assert_eq!(
        engine.store.get_member(sid, "codex").unwrap().worktree_path,
        initial.worktree_path
    );
    engine
        .execute_member_turn(
            sid,
            "second",
            task_for("codex", "Check the restored workspace"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let restored = engine.store.get_member(sid, "codex").unwrap();
    assert!(initial.acp_session_id.is_some());
    assert_eq!(restored.acp_session_id, initial.acp_session_id);
    assert_eq!(restored.worktree_path, initial.worktree_path);
    assert_eq!(
        std::fs::read_to_string(path.join("kept.txt")).unwrap(),
        "kept"
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn virtual_worktree_tracks_git_changes_through_the_loopback_fsmonitor() {
    async fn git_config(cwd: &std::path::Path, args: &[&str]) -> std::process::Output {
        let mut git = tokio::process::Command::new(which::which("git").unwrap());
        mh_acp::prepare_isolated_command(&mut git);
        let child = git
            .current_dir(cwd)
            .arg("config")
            .args(args)
            .kill_on_drop(true)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let _tree = mh_acp::ProcessTreeGuard::attach(&child);
        let output = child.wait_with_output().await.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let status: Value = http
        .get(format!("{base}/api/vfs/status"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let available = mh_acp::virtual_worktrees::probe_vfs_driver()
        .available_for_test()
        .unwrap();
    assert_eq!(status["status"]["available"], available);
    if !available {
        assert!(
            status["status"]["detail"]
                .as_str()
                .is_some_and(|detail| !detail.is_empty())
        );
        server.abort();
        return;
    }
    let root = temp.path().join("virtual-project");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("tracked.txt"), "primary").unwrap();
    std::fs::write(root.join("inline.txt"), "initial virtual text").unwrap();
    init_git_repo(&root).await.unwrap();
    git_config(&root, &["--local", "fsmonitor.allowRemote", "false"]).await;
    let project = engine
        .store
        .upsert_project("VFS", root.to_str().unwrap(), true)
        .unwrap();
    let project_url = format!("{base}/api/projects/{}", project.id);
    http.patch(&project_url)
        .json(&json!({"workspace_backend":"vfs"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let created = http
        .post(format!("{project_url}/sessions"))
        .json(&json!({"title":"Virtual worktree", "orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap();
    let status = created.status();
    let body = created.text().await.unwrap();
    assert!(
        status.is_success(),
        "virtual session creation returned {status}: {body}"
    );
    let created: Value = serde_json::from_str(&body).unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let checkout =
        std::path::PathBuf::from(created["session"]["integration_wt_path"].as_str().unwrap());
    assert!(mh_acp::virtual_worktrees::workspace(&checkout).is_some());
    let inline_file = format!("{base}/api/sessions/{sid}/files/inline.txt");
    let current = successful_ssh_json(
        http.get(format!("{inline_file}?edit=true"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let updated = successful_ssh_json(
        http.put(&inline_file)
            .json(&json!({"content": "virtual edit", "expected_etag": current["etag"]}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(updated["commit"].as_str().is_some());
    assert_eq!(
        tokio::fs::read_to_string(checkout.join("inline.txt"))
            .await
            .unwrap(),
        "virtual edit"
    );
    assert_eq!(
        tokio::fs::read_to_string(root.join("inline.txt"))
            .await
            .unwrap(),
        "initial virtual text"
    );

    let checkout_config =
        git_config(&checkout, &["--worktree", "--get", "fsmonitor.allowRemote"]).await;
    assert_eq!(
        String::from_utf8_lossy(&checkout_config.stdout).trim(),
        "true"
    );
    let project_config = git_config(&root, &["--local", "--get", "fsmonitor.allowRemote"]).await;
    assert_eq!(
        String::from_utf8_lossy(&project_config.stdout).trim(),
        "false"
    );
    let (hook, capability) = mh_acp::virtual_worktrees::monitor_hook(&checkout).unwrap();
    let mount_id = hook.split_whitespace().last().unwrap();
    let monitor = format!("{base}/internal/vfs/{mount_id}");
    let denied = http
        .post(&monitor)
        .json(&json!({"since":"invalid"}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), reqwest::StatusCode::UNAUTHORIZED);
    let initial = http
        .post(&monitor)
        .bearer_auth(&capability)
        .json(&json!({"since":"invalid"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let cursor = std::str::from_utf8(initial.split(|&byte| byte == 0).next().unwrap()).unwrap();
    let mut git = tokio::process::Command::new(which::which("git").unwrap());
    mh_acp::prepare_isolated_command(&mut git);
    let child = git
        .current_dir(&checkout)
        .args(["status", "--porcelain"])
        .env("MH_VFS_MONITOR_TOKEN", &capability)
        .env("GIT_TRACE", "1")
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let _tree = mh_acp::ProcessTreeGuard::attach(&child);
    let result = child.wait_with_output().await.unwrap();
    let trace = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{trace}");
    assert!(result.stdout.is_empty(), "{:?}", result.stdout);
    assert!(trace.contains("vfs-fsmonitor"), "{trace}");
    assert!(!trace.contains("failed to run"), "{trace}");
    assert!(!trace.contains("incompatible with fsmonitor"), "{trace}");

    {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::{connect_async, tungstenite::Message};

        let ws_base = base.replacen("http://", "ws://", 1);
        let (mut shell, _) = connect_async(format!("{ws_base}/api/sessions/{sid}/pty"))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            let mut output = String::new();
            while let Some(frame) = shell.next().await {
                let Message::Text(frame) = frame.unwrap() else {
                    continue;
                };
                let frame: Value = serde_json::from_str(&frame).unwrap();
                assert_ne!(frame["type"], "error");
                if frame["type"] == "cwd" {
                    let cmd = if cfg!(windows) {
                        "Write-Output $env:MH_VFS_MONITOR_TOKEN; Write-Output ('MONITOR_'+'DONE')\r"
                    } else {
                        "printf '%s\\n' \"$MH_VFS_MONITOR_TOKEN\" 'MONITOR_''DONE'\n"
                    };
                    shell
                        .send(Message::Text(
                            json!({"type":"input", "data":cmd}).to_string().into(),
                        ))
                        .await
                        .unwrap();
                }
                if let Some(data) = frame["data"].as_str() {
                    if data.contains("\x1b[6n") {
                        shell
                            .send(Message::Text(
                                json!({"type":"input", "data":"\x1b[1;1R"})
                                    .to_string()
                                    .into(),
                            ))
                            .await
                            .unwrap();
                    }
                    output.push_str(data);
                    if output.contains("MONITOR_DONE") {
                        assert!(
                            output.contains(&capability),
                            "the local shell did not receive its mount's capability"
                        );
                        return;
                    }
                }
            }
            panic!("the local shell did not complete the capability check");
        })
        .await
        .unwrap();
        shell
            .send(Message::Text(r#"{"type":"terminate"}"#.into()))
            .await
            .unwrap();
        tokio::time::timeout(FIXTURE_TIMEOUT, async {
            while shell.next().await.is_some() {}
            while engine.has_open_workspace_shell(sid) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    engine
        .execute_member_turn(
            sid,
            "vfs-edit",
            task_for(
                "codex",
                r#"[MOCK:WRITE path="tracked.txt" content="virtual edit"]"#,
            ),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    assert_eq!(
        tokio::fs::read_to_string(checkout.join("tracked.txt"))
            .await
            .unwrap(),
        "virtual edit"
    );
    assert_eq!(
        tokio::fs::read_to_string(root.join("tracked.txt"))
            .await
            .unwrap(),
        "primary"
    );
    let view = mh_acp::virtual_worktrees::workspace(&checkout).unwrap();
    let dirty_paths = view.dirty_paths();
    assert!(
        dirty_paths.is_empty(),
        "dirty paths {dirty_paths:?}, mounted revision {}, Git HEAD {:?}, messages {:?}",
        view.revision(),
        mh_acp::get_head_sha(&checkout).await,
        engine
            .store
            .list_messages(sid, None, 100)
            .unwrap()
            .into_iter()
            .map(|message| message.content)
            .collect::<Vec<_>>()
    );
    let delta = http
        .post(&monitor)
        .bearer_auth(&capability)
        .json(&json!({"since":cursor}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert!(
        delta
            .split(|&byte| byte == 0)
            .skip(1)
            .any(|path| path == b"tracked.txt")
    );
    let archived = http
        .patch(format!("{base}/api/sessions/{sid}"))
        .json(&json!({"archived":true}))
        .send()
        .await
        .unwrap();
    let status = archived.status();
    assert!(
        status.is_success(),
        "virtual session archive returned {status}: {}",
        archived.text().await.unwrap()
    );
    assert!(!checkout.exists());
    assert!(mh_acp::virtual_worktrees::workspace(&checkout).is_none());
    let registered = root.join(".git/worktrees");
    if registered.is_dir() {
        assert!(std::fs::read_dir(registered).unwrap().next().is_none());
    }
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn persona_scopes_disallow_broker_and_direct_writes() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = temp.path().join("scoped-project");
    std::fs::create_dir_all(root.join("crates")).unwrap();
    std::fs::create_dir_all(root.join("web")).unwrap();
    std::fs::write(root.join("crates/blocked.txt"), "original").unwrap();
    std::fs::write(root.join("web/allowed.txt"), "initial").unwrap();
    init_git_repo(&root).await.unwrap();
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let project = engine
        .store
        .upsert_project("Scoped writes", root.to_str().unwrap(), true)
        .unwrap();
    let http = reqwest::Client::new();
    let created: Value = http.post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"title":"Access scope fixture", "orchestrator_member":"codex", "permission_policy":"full_access",
            "members":[
                {"handle":"codex","adapter_id":"codex","read_only":true},
                {"handle":"claude","adapter_id":"claude","writable_paths":["web/**"],"read_only_paths":["crates/**"]}
            ]
        })).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let integration =
        std::path::PathBuf::from(created["session"]["integration_wt_path"].as_str().unwrap());
    let (_, read_only) = engine
        .execute_member_turn(
            sid,
            "read-only",
            task_for("codex", "[MOCK:SCOPE_PROBE]"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    assert!(
        read_only.contains("Broker blocked: true. Web write: false."),
        "{read_only}"
    );
    assert!(!mh_acp::member_worktree_path(&root, sid, "codex").exists());
    assert_eq!(
        std::fs::read_to_string(integration.join("crates/blocked.txt")).unwrap(),
        "original"
    );
    assert_eq!(
        std::fs::read_to_string(integration.join("web/allowed.txt")).unwrap(),
        "initial"
    );
    mh_acp::worktree::clean_worktree_head(&integration)
        .await
        .unwrap();

    let (_, scoped) = engine
        .execute_member_turn(
            sid,
            "scoped",
            task_for("claude", "[MOCK:SCOPE_PROBE]"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    assert!(
        scoped.contains("Broker blocked: true. Web write: true."),
        "{scoped}"
    );
    assert_eq!(
        std::fs::read_to_string(integration.join("crates/blocked.txt")).unwrap(),
        "original"
    );
    assert_eq!(
        std::fs::read_to_string(integration.join("web/allowed.txt")).unwrap(),
        "compliant write"
    );
    assert!(
        engine
            .store
            .list_messages(sid, None, 30)
            .unwrap()
            .iter()
            .any(|message| message.kind == MessageKind::MergeNotice
                && message.metadata["blocked_paths"] == json!(["crates/blocked.txt"]))
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn paused_and_opted_in_handoff_tasks_keep_their_access_scope() {
    use mh_core::{TurnStatus, WsEvent};
    let (base, engine, server, temp, paths) = start_test_server_with_paths().await;
    let root = temp.path().join("resume-scope");
    std::fs::create_dir_all(root.join("web")).unwrap();
    std::fs::write(root.join("web/allowed.txt"), "initial").unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Resume scope", root.to_str().unwrap(), true)
        .unwrap();
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let created: Value = reqwest::Client::new()
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({
            "title":"Resume and failover scope", "orchestrator_member":"codex",
            "members":[{"handle":"codex","adapter_id":"codex"},{"handle":"claude","adapter_id":"claude"}],
        })).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    engine
        .execute_member_turn(
            sid,
            "warm",
            task_for("claude", "Warm up the executor"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let executor = engine.store.get_member(sid, "claude").unwrap();
    let integration =
        std::path::Path::new(created["session"]["integration_wt_path"].as_str().unwrap());
    let gate = temp.path().join("release-resume");
    let mut task = task_for(
        "claude",
        &format!(
            "[MOCK:PROGRESS text=\"Read-only work\"] [MOCK:SLEEP ms=\"60000\" until=\"{}\"] [MOCK:SCOPE_PROBE]",
            gate.display()
        ),
    );
    task.access.read_only = true;
    task.access.writable_paths = vec!["web/**".into()];
    task.access.read_only_paths = vec!["web/protected.txt".into()];
    let expected_access = json!({
        "read_only":true, "writable_paths":["web/**"], "read_only_paths":["web/protected.txt"]
    });
    let mut events = engine.events_tx.subscribe();
    let original = tokio::spawn({
        let engine = Arc::clone(&engine);
        let sid = sid.to_owned();
        async move {
            engine
                .execute_member_turn(&sid, "scoped", task, TurnPurpose::Normal)
                .await
        }
    });
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.content == "Read-only work"
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    let during = engine.store.get_member(sid, "claude").unwrap();
    assert_eq!(during.worktree_path, executor.worktree_path);
    assert_eq!(during.worktree_branch, executor.worktree_branch);
    assert_eq!(during.acp_session_id, executor.acp_session_id);
    assert_eq!(
        engine.store.list_harness_conversations(sid).unwrap().len(),
        2
    );
    engine.cancel_all_in_session(sid).await;
    assert!(matches!(
        original.await.unwrap(),
        Err(SwitchError::Cancelled)
    ));
    let cancelled = engine
        .store
        .list_messages(sid, None, 30)
        .unwrap()
        .into_iter()
        .find(|message| message.chain_id == "scoped" && message.metadata["cancelled"] == true)
        .unwrap();
    assert_eq!(cancelled.metadata["resume_access"], expected_access);
    std::fs::write(gate, "").unwrap();
    let resumed = engine.resume_turn(sid, &cancelled.id).await.unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                && message.chain_id == resumed.chain_id
                && message.sender_id == "claude"
                && message.metadata["turn_complete"] == true
                && message.content.contains("Web write: false")
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    let reply = engine
        .store
        .list_messages(sid, None, 30)
        .unwrap()
        .into_iter()
        .find(|message| {
            message.chain_id == resumed.chain_id && message.content.contains("Web write: false")
        })
        .unwrap();
    assert_eq!(reply.metadata["resume_access"], expected_access);
    assert_eq!(
        engine
            .store
            .get_trajectory(reply.turn_id.as_deref().unwrap())
            .unwrap()
            .status,
        TurnStatus::Completed
    );
    assert_eq!(
        engine
            .store
            .get_member(sid, "claude")
            .unwrap()
            .worktree_path,
        executor.worktree_path
    );

    engine
        .quota
        .configure_adapter("claude", None, false, Some(95.0), Some(95.0))
        .await;
    let mut limited = task_for("codex", "[MOCK:429]");
    limited.access.read_only = true;
    limited.access.writable_paths = vec!["web/**".into()];
    limited.access.read_only_paths = vec!["web/protected.txt".into()];
    assert!(matches!(
        engine
            .execute_member_turn(
                sid,
                "default-paused",
                limited.clone(),
                TurnPurpose::AgentDispatch
            )
            .await,
        Err(SwitchError::Acp(mh_acp::AcpError::RateLimited(_))),
    ));
    engine.tick_turn_recovery().await.unwrap();
    let default_pause = engine
        .store
        .list_messages(sid, None, 50)
        .unwrap()
        .into_iter()
        .find(|message| {
            message.chain_id == "default-paused"
                && message.metadata["turn_recovery"]["state"] == "paused"
        })
        .unwrap();
    assert_eq!(
        default_pause.metadata["turn_recovery"]["auto_handoff"],
        false
    );
    assert!(engine.resume_turn(sid, &default_pause.id).await.is_err());
    let session = engine.store.get_session(sid).unwrap();
    engine
        .decide_recovery(
            &session,
            &default_pause.id,
            mh_switch::router::RecoveryAction::Stop,
        )
        .await
        .unwrap();

    engine
        .store
        .patch_session(
            sid,
            mh_store::PatchSessionParams {
                auto_handoff_on_rate_limit: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(matches!(
        engine
            .execute_member_turn(sid, "failover-scoped", limited, TurnPurpose::AgentDispatch)
            .await,
        Err(SwitchError::Acp(mh_acp::AcpError::RateLimited(_))),
    ));
    engine.tick_turn_recovery().await.unwrap();
    let fallback = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                && message.chain_id == "failover-scoped"
                && message.sender_id == "claude"
                && message.metadata["error_reason"] == "rate_limited"
            {
                break message;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(fallback.metadata["turn_recovery"]["auto_handoff"], false);
    assert_eq!(
        fallback.metadata["turn_recovery"]["already_handed_off"],
        true
    );
    assert_eq!(fallback.metadata["resume_access"], expected_access);
    assert_eq!(
        engine
            .store
            .get_trajectory(fallback.turn_id.as_deref().unwrap())
            .unwrap()
            .worktree_branch,
        created["session"]["integration_branch"]
            .as_str()
            .map(str::to_owned),
    );
    assert_eq!(
        std::fs::read_to_string(integration.join("web/allowed.txt")).unwrap(),
        "initial"
    );
    let uncertain = task_for("codex", "[MOCK:429_AFTER_EXECUTE]");
    assert!(matches!(
        engine
            .execute_member_turn(
                sid,
                "uncertain-execution",
                uncertain,
                TurnPurpose::AgentDispatch
            )
            .await,
        Err(SwitchError::Acp(mh_acp::AcpError::RateLimited(_))),
    ));
    engine.tick_turn_recovery().await.unwrap();
    let mut uncertain = engine
        .store
        .list_messages(sid, None, 50)
        .unwrap()
        .into_iter()
        .find(|message| {
            message.chain_id == "uncertain-execution"
                && message.metadata["turn_recovery"].is_object()
        })
        .unwrap();
    assert_eq!(uncertain.metadata["turn_recovery"]["state"], "paused");
    assert_eq!(uncertain.metadata["turn_recovery"]["auto_handoff"], false);
    assert!(
        !uncertain.metadata["turn_recovery"]["evidence"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let session = engine.store.get_session(sid).unwrap();
    uncertain = engine
        .decide_recovery(
            &session,
            &uncertain.id,
            mh_switch::router::RecoveryAction::Wait {
                resume_when_available: true,
                hours: Some(1),
            },
        )
        .await
        .unwrap();
    engine.tick_turn_recovery().await.unwrap();
    assert_eq!(
        engine.store.get_message(&uncertain.id).unwrap().metadata["turn_recovery"]["state"],
        "waiting"
    );
    engine
        .decide_recovery(
            &session,
            &uncertain.id,
            mh_switch::router::RecoveryAction::Stop,
        )
        .await
        .unwrap();

    engine.quota.clear_rate_limit("claude").await;
    let mut writable = task_for("codex", "[MOCK:READ_TOOL] [MOCK:429 model=mock-pro]");
    writable.model = Some("mock-pro".into());
    writable.access.writable_paths = vec!["web/**".into()];
    let writable_access = json!(writable.access);
    assert!(matches!(
        engine
            .execute_member_turn(
                sid,
                "writable-handoff",
                writable,
                TurnPurpose::AgentDispatch
            )
            .await,
        Err(SwitchError::Acp(mh_acp::AcpError::RateLimited(_))),
    ));
    let writable_pause = engine
        .store
        .list_messages(sid, None, 50)
        .unwrap()
        .into_iter()
        .find(|message| {
            message.chain_id == "writable-handoff" && message.metadata["turn_recovery"].is_object()
        })
        .unwrap();
    assert_eq!(writable_pause.metadata["turn_recovery"]["read_only"], false);
    assert_eq!(
        writable_pause.metadata["turn_recovery"]["evidence"],
        json!([])
    );
    assert_eq!(
        writable_pause.metadata["turn_recovery"]["auto_handoff"],
        true
    );
    engine.tick_turn_recovery().await.unwrap();
    let continuation = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                && message.chain_id == "writable-handoff"
                && message.sender_id == "claude"
                && message.metadata["turn_complete"] == true
            {
                break message;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(continuation.metadata["recovery_handoff"], writable_pause.id);
    assert_eq!(continuation.metadata["resume_access"], writable_access);
    assert_ne!(continuation.metadata["error"], true);

    let unknown = task_for("codex", "[MOCK:429]");
    engine
        .store
        .patch_session(
            sid,
            mh_store::PatchSessionParams {
                auto_handoff_on_rate_limit: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(matches!(
        engine
            .execute_member_turn(sid, "unknown-reset", unknown, TurnPurpose::Normal)
            .await,
        Err(SwitchError::Acp(mh_acp::AcpError::RateLimited(_))),
    ));
    let mut paused = engine
        .store
        .list_messages(sid, None, 50)
        .unwrap()
        .into_iter()
        .find(|message| {
            message.chain_id == "unknown-reset" && message.metadata["turn_recovery"].is_object()
        })
        .unwrap();
    assert!(paused.metadata["turn_recovery"]["reset_at"].is_null());
    paused = engine
        .decide_recovery(
            &session,
            &paused.id,
            mh_switch::router::RecoveryAction::Wait {
                resume_when_available: true,
                hours: Some(1),
            },
        )
        .await
        .unwrap();
    engine.tick_turn_recovery().await.unwrap();
    assert_eq!(
        engine.store.get_message(&paused.id).unwrap().metadata["turn_recovery"]["state"],
        "waiting"
    );
    // Move the stored deadline into the past without sleeping or advancing the system clock.
    paused.metadata["turn_recovery"]["expires_at"] = json!(1);
    engine
        .store
        .update_message(&paused.id, &paused.content, Some(paused.metadata))
        .unwrap();
    engine.tick_turn_recovery().await.unwrap();
    let expired = engine.store.get_message(&paused.id).unwrap();
    assert_eq!(expired.metadata["turn_recovery"]["state"], "expired");
    assert_eq!(
        engine.store.pending_turn_recovery().unwrap()[sid].0,
        expired.id
    );
    let wait = || mh_switch::router::RecoveryAction::Wait {
        resume_when_available: true,
        hours: Some(1),
    };
    engine
        .decide_recovery(&session, &expired.id, wait())
        .await
        .unwrap();
    let changed = integration.join("changed-while-waiting.txt");
    std::fs::write(&changed, "new checkout work").unwrap();
    engine.tick_turn_recovery().await.unwrap();
    assert_eq!(
        engine.store.get_message(&expired.id).unwrap().metadata["turn_recovery"]["state"],
        "confirm"
    );
    std::fs::remove_file(changed).unwrap();
    engine
        .decide_recovery(&session, &expired.id, wait())
        .await
        .unwrap();

    engine.supervisor.shutdown_all().await;
    server.abort();
    let reopened_store = mh_store::Store::open(&paths.db_path()).unwrap();
    let (_, restarted, restarted_server) = serve_test_store(paths, reopened_store).await;
    restarted.tick_turn_recovery().await.unwrap();
    let after_restart = restarted.store.get_message(&expired.id).unwrap();
    assert_eq!(after_restart.metadata["turn_recovery"]["state"], "confirm");
    restarted.supervisor.shutdown_all().await;
    restarted_server.abort();
}

#[tokio::test]
async fn first_read_only_task_keeps_writable_executor_unassigned_until_its_own_turn() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = temp.path().join("first-read-only");
    std::fs::create_dir(&root).unwrap();
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("First read only", root.to_str().unwrap(), true)
        .unwrap();
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let created: Value = reqwest::Client::new()
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({"title":"Temporary checkout", "orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let session = created["session"]["id"].as_str().unwrap();
    let executor = mh_acp::member_worktree_path(&root, session, "claude");
    let mut task = task_for("claude", "Inspect the integration checkout");
    task.access.read_only = true;
    let (read_turn, _) = engine
        .execute_member_turn(session, "first-read", task, TurnPurpose::Normal)
        .await
        .unwrap();
    let member = engine.store.get_member(session, "claude").unwrap();
    assert!(member.worktree_path.is_none());
    assert!(member.worktree_branch.is_none());
    assert!(member.acp_session_id.is_none());
    assert!(!executor.exists());
    assert_eq!(
        engine
            .store
            .get_trajectory(&read_turn)
            .unwrap()
            .worktree_branch
            .as_deref(),
        created["session"]["integration_branch"].as_str(),
    );
    let conversations = engine.store.list_harness_conversations(session).unwrap();
    assert_eq!(conversations.len(), 1);

    engine
        .execute_member_turn(
            session,
            "first-write",
            task_for(
                "claude",
                r#"[MOCK:WRITE path="executor.txt" content="executor checkout"]"#,
            ),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let member = engine.store.get_member(session, "claude").unwrap();
    assert_eq!(
        dunce::canonicalize(member.worktree_path.unwrap()).unwrap(),
        dunce::canonicalize(&executor).unwrap(),
    );
    assert!(
        member
            .worktree_branch
            .as_deref()
            .unwrap()
            .ends_with("/exec-claude")
    );
    assert_ne!(
        member.acp_session_id.as_deref(),
        Some(conversations[0].1.as_str())
    );
    assert_eq!(
        std::fs::read_to_string(executor.join("executor.txt")).unwrap(),
        "executor checkout"
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn confirmed_handoff_and_resume_intersect_all_allowlists_and_union_denials() {
    use mh_core::WsEvent;
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let root = temp.path().join("inherited-scope");
    std::fs::create_dir_all(root.join("web/src/selected")).unwrap();
    std::fs::create_dir_all(root.join("web/docs")).unwrap();
    let paths = [
        "web/src/selected/allowed.txt",
        "web/src/selected/source-denied.txt",
        "web/src/selected/task-denied.txt",
        "web/src/selected/fallback-denied.txt",
        "web/src/selected/fallback-denied-by-allowlist.md",
        "web/src/task-denied-by-allowlist.txt",
        "web/docs/source-denied-by-allowlist.txt",
    ];
    for path in paths {
        std::fs::write(root.join(path), "original").unwrap();
    }
    init_git_repo(&root).await.unwrap();
    let project = engine
        .store
        .upsert_project("Inherited scopes", root.to_str().unwrap(), true)
        .unwrap();
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    let source_scope = json!({"writable_paths":["web/src/**"],"read_only_paths":["web/src/selected/source-denied.txt"]});
    let fallback_scope = json!({"writable_paths":["web/**/*.txt"],"read_only_paths":["web/src/selected/fallback-denied.txt"]});
    let created: Value = reqwest::Client::new()
        .post(format!("{base}/api/projects/{}/sessions", project.id))
        .json(&json!({
            "title":"Intersect fallback scopes","orchestrator_member":"codex",
            "members":[
                {"handle":"codex","adapter_id":"codex","writable_paths":source_scope["writable_paths"],"read_only_paths":source_scope["read_only_paths"]},
                {"handle":"claude","adapter_id":"claude","writable_paths":fallback_scope["writable_paths"],"read_only_paths":fallback_scope["read_only_paths"]},
            ],
        })).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let session = created["session"]["id"].as_str().unwrap();
    let gate = temp.path().join("allow-resumed-writes");
    let mut task = task_for(
        "codex",
        &format!(
            r#"[MOCK:429 model="mock-pro"] [MOCK:PROGRESS text="Fallback running"] [MOCK:SLEEP ms="60000" until="{}"] [MOCK:WRITE_BATCH args={}]"#,
            gate.display(),
            json!({"paths":paths})
        ),
    );
    task.model = Some("mock-pro".into());
    task.access.writable_paths = vec!["web/src/selected/**".into(), "web/docs/**".into()];
    task.access.read_only_paths = vec!["web/src/selected/task-denied.txt".into()];
    engine
        .quota
        .configure_adapter("claude", None, false, Some(95.0), Some(95.0))
        .await;
    let task_access = json!(task.access);
    let mut events = engine.events_tx.subscribe();
    assert!(matches!(
        engine
            .execute_member_turn(session, "scoped-failover", task, TurnPurpose::AgentDispatch)
            .await,
        Err(SwitchError::Acp(mh_acp::AcpError::RateLimited(_)))
    ));
    let pause = engine
        .store
        .list_messages(session, None, 20)
        .unwrap()
        .into_iter()
        .find(|message| {
            message.chain_id == "scoped-failover"
                && message.metadata["turn_recovery"]["state"] == "paused"
        })
        .unwrap();
    let paused_session = engine.store.get_session(session).unwrap();
    let preview = engine
        .recovery_preview(&paused_session, &pause.id)
        .await
        .unwrap();
    let candidate = &preview["candidates"][0];
    assert_eq!(candidate["target"], "claude");
    assert_eq!(candidate["inherited_scope"], json!([source_scope.clone()]));
    engine
        .decide_recovery(
            &paused_session,
            &pause.id,
            mh_switch::router::RecoveryAction::HandOff {
                target: "claude".into(),
                preview: candidate["preview"].as_str().unwrap().into(),
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.sender_id == "claude"
                && message.content == "Fallback running"
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    engine.cancel_all_in_session(session).await;
    let cancelled = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                && message.sender_id == "claude"
                && message.metadata["cancelled"] == true
            {
                break message;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(cancelled.metadata["resume_access"], task_access);
    assert_eq!(
        cancelled.metadata["resume_inherited_access"],
        json!([source_scope, fallback_scope])
    );
    std::fs::write(gate, "").unwrap();
    let resumed = engine.resume_turn(session, &cancelled.id).await.unwrap();
    let finished = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                && message.chain_id == resumed.chain_id
                && message.metadata["turn_complete"] == true
            {
                break message;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        finished
            .content
            .contains(r#"Wrote ["web/src/selected/allowed.txt"]"#),
        "{finished:?}"
    );
    assert_eq!(finished.metadata["resume_access"], task_access);
    assert_eq!(
        finished.metadata["resume_inherited_access"],
        cancelled.metadata["resume_inherited_access"]
    );
    let executor = mh_acp::member_worktree_path(&root, session, "claude");
    assert_eq!(
        std::fs::read_to_string(executor.join(paths[0])).unwrap(),
        "fixture changed"
    );
    for path in paths.iter().skip(1) {
        assert_eq!(
            std::fs::read_to_string(executor.join(path)).unwrap(),
            "original",
            "{path}"
        );
    }
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn configured_post_merge_checks_gate_idle_sync_and_accept_a_fix_request() {
    use mh_core::{GitCheckOutcome, WsEvent};
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let client = reqwest::Client::new();
    let root = temp.path().join("check-project");
    std::fs::create_dir(&root).unwrap();
    init_git_repo(&root).await.unwrap();
    {
        let mut config = engine.config.write().await;
        config.memory.curation_mode = "deterministic".into();
        config.git.dehydrate_idle_executors = false;
    }
    let project = engine
        .store
        .upsert_project("Checks", root.to_str().unwrap(), true)
        .unwrap();
    let project_url = format!("{base}/api/projects/{}", project.id);
    let invalid = client
        .patch(&project_url)
        .json(&json!({"cow_seed_dirs":["../unsafe"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), reqwest::StatusCode::BAD_REQUEST);
    client
        .patch(&project_url)
        .json(&json!({"check_command":"exit 7", "cow_seed_dirs":[".venv"]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let created: Value = client
        .post(format!("{project_url}/sessions"))
        .json(&json!({"title":"Post-merge check", "orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let session_url = format!("{base}/api/sessions/{sid}");
    engine
        .execute_member_turn(
            sid,
            "idle-peer",
            task_for("claude", "Warm up"),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let peer = std::path::PathBuf::from(
        engine
            .store
            .get_member(sid, "claude")
            .unwrap()
            .worktree_path
            .unwrap(),
    );
    let peer_start = mh_acp::get_head_sha(&peer).await.unwrap();
    let mut events = engine.events_tx.subscribe();
    engine
        .execute_member_turn(
            sid,
            "change",
            task_for("codex", r#"[MOCK:WRITE path="check.txt" content="first"]"#),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let failed = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.metadata["kind"] == "post_merge_check_failed"
            {
                break message;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(failed.metadata["command"], "exit 7");
    assert_eq!(
        mh_acp::get_head_sha(&peer).await.as_deref(),
        Some(peer_start.as_str())
    );
    let failed_sha = failed.metadata["commit_sha"].as_str().unwrap();
    client
        .patch(&session_url)
        .json(&json!({"check_command_override":"exit 0"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let adapters = std::mem::take(&mut engine.config.write().await.adapters);
    let unavailable = client
        .post(format!("{session_url}/check-fix"))
        .json(&json!({"commit_sha":failed_sha}))
        .send()
        .await
        .unwrap();
    engine.config.write().await.adapters = adapters;
    assert_eq!(unavailable.status(), reqwest::StatusCode::BAD_REQUEST);
    // Hold a lookup needed by the fix submission, then drop the caller's
    // future after its initial poll, as a disconnected HTTP caller would.
    let config = engine.config.write().await;
    let mut abandoned = Box::pin(engine.request_check_fix(sid, failed_sha));
    let initial_poll = std::future::poll_fn(|context| {
        use std::future::Future;
        std::task::Poll::Ready(abandoned.as_mut().poll(context))
    })
    .await;
    assert!(initial_poll.is_pending());
    drop(abandoned);
    drop(config);
    let fix_chain = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.content.contains(&format!(
                    "Fix the failed post-merge check for commit {failed_sha}"
                ))
            {
                assert_eq!(message.recipients, ["codex"]);
                break message.chain_id;
            }
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                && message.chain_id == fix_chain
                && message.metadata["turn_complete"] == true
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            for member in engine.store.list_members(sid).unwrap() {
                engine
                    .supervisor
                    .hibernate_member(sid, &member.handle)
                    .await;
            }
            engine.reap_idle_runtimes().await;
            if engine.get_runtime(sid).await.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    let duplicate = client
        .post(format!("{session_url}/check-fix"))
        .json(&json!({"commit_sha":failed_sha}))
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), reqwest::StatusCode::BAD_REQUEST);
    engine
        .execute_member_turn(
            sid,
            "fix-change",
            task_for("codex", r#"[MOCK:WRITE path="check.txt" content="fixed"]"#),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let pass = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::GitCheckUpdated { check, .. } = events.recv().await.unwrap()
                && check.status == GitCheckOutcome::Passed
            {
                break check;
            }
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        while mh_acp::get_head_sha(&peer).await.as_deref() != Some(pass.commit_sha.as_str()) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(peer.join("check.txt")).unwrap(),
        "fixed"
    );
    let passed_notice = engine
        .store
        .list_messages(sid, None, 40)
        .unwrap()
        .into_iter()
        .find(|message| message.metadata["kind"] == "post_merge_check_passed")
        .expect("passing checks have a durable request outcome");
    assert_eq!(
        pass.chain_id.as_deref(),
        Some(passed_notice.chain_id.as_str())
    );
    assert_eq!(passed_notice.metadata["commit_sha"], pass.commit_sha);
    assert_eq!(
        passed_notice.metadata["command_sha256"],
        json!(pass.command_sha256)
    );
    client
        .patch(&session_url)
        .json(&json!({"check_command_override":"exit 8"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    engine
        .execute_member_turn(
            sid,
            "http-fix-change",
            task_for(
                "codex",
                r#"[MOCK:WRITE path="check.txt" content="recheck"]"#,
            ),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    let later_failure = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                && message.metadata["kind"] == "post_merge_check_failed"
                && message.metadata["command"] == "exit 8"
            {
                break message;
            }
        }
    })
    .await
    .unwrap();
    let fix: Value = client
        .post(format!("{session_url}/check-fix"))
        .json(&json!({"commit_sha":later_failure.metadata["commit_sha"]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fix["message"]["recipients"], json!(["codex"]));
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let WsEvent::ChatMessageCompleted { message } = events.recv().await.unwrap()
                && fix["message"]["chain_id"].as_str() == Some(message.chain_id.as_str())
                && message.metadata["turn_complete"] == true
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conflict_resolution_starts_with_the_executor_and_falls_back_when_needed() {
    use mh_core::WsEvent;
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    engine.config.write().await.memory.curation_mode = "deterministic".into();
    engine
        .config
        .write()
        .await
        .switch
        .max_agent_hops_per_user_turn = 1;
    for mode in ["executor", "orchestrator", "unresolved"] {
        let root = temp.path().join(mode);
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("fixture-resolution-mode"), mode).unwrap();
        if mode == "orchestrator" {
            std::fs::write(root.join("fixture-rate-limit-resolution"), "").unwrap();
        }
        std::fs::write(root.join("conflict.txt"), "original").unwrap();
        init_git_repo(&root).await.unwrap();
        let project = engine
            .store
            .upsert_project(mode, root.to_str().unwrap(), true)
            .unwrap();
        let session: Value = http
            .post(format!("{base}/api/projects/{}/sessions", project.id))
            .json(&json!({"title":"Conflict fixture", "orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let sid = session["session"]["id"].as_str().unwrap();
        let integration =
            std::path::PathBuf::from(session["session"]["integration_wt_path"].as_str().unwrap());
        if mode == "unresolved" {
            http.patch(format!("{base}/api/sessions/{sid}"))
                .json(&json!({"orchestrator_member":null}))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
        }
        let mut events = engine.events_tx.subscribe();
        let executor = tokio::spawn({
            let engine = Arc::clone(&engine);
            let session = sid.to_owned();
            async move {
                engine.execute_member_turn(&session, "conflicting", task_for("claude",
                    r#"[MOCK:WRITE path="conflict.txt" content="executor edits"] [MOCK:ASK_USER]"#), TurnPurpose::Normal).await
            }
        });
        let question = tokio::time::timeout(FIXTURE_TIMEOUT, async {
            loop {
                if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                    && message.session_id == sid
                    && message.kind == MessageKind::UserQuestion
                {
                    break message;
                }
            }
        })
        .await
        .unwrap();
        engine
            .execute_member_turn(
                sid,
                "baseline-edit",
                task_for(
                    "codex",
                    r#"[MOCK:WRITE path="conflict.txt" content="integrated edits"]"#,
                ),
                TurnPurpose::Normal,
            )
            .await
            .unwrap();
        http.post(format!(
            "{base}/api/sessions/{sid}/questions/{}",
            question.id
        ))
        .json(&json!({"action":"decline"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
        tokio::time::timeout(FIXTURE_TIMEOUT, executor)
            .await
            .unwrap()
            .unwrap()
            .unwrap();

        if mode == "executor" {
            let message = tokio::time::timeout(FIXTURE_TIMEOUT, async {
                loop {
                    if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                        && message.content == "Mock executor is resolving the conflict."
                    {
                        break message;
                    }
                }
            })
            .await
            .unwrap();
            let trajectory = engine
                .store
                .get_trajectory(message.turn_id.as_deref().unwrap())
                .unwrap();
            assert!(
                trajectory
                    .worktree_branch
                    .as_deref()
                    .unwrap()
                    .ends_with("/exec-claude")
            );
            tokio::time::timeout(
                FIXTURE_TIMEOUT,
                engine.execute_member_turn(
                    sid,
                    "unrelated",
                    task_for(
                        "antigravity",
                        r#"[MOCK:WRITE path="unrelated.txt" content="merged during resolution"]"#,
                    ),
                    TurnPurpose::Normal,
                ),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(integration.join("unrelated.txt").is_file());
            std::fs::write(integration.parent().unwrap().join("resolution.go"), "").unwrap();
        }
        if mode == "unresolved" {
            let notice = tokio::time::timeout(FIXTURE_TIMEOUT, async {
                loop {
                    if let WsEvent::ChatMessageCreated { message } = events.recv().await.unwrap()
                        && message.session_id == sid
                        && message.metadata["conflict_unresolved"] == true
                    {
                        break message;
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(notice.metadata["target"], "claude");
            assert!(
                engine
                    .store
                    .list_messages(sid, None, 30)
                    .unwrap()
                    .iter()
                    .any(|message| {
                        message.metadata["error_reason"] == "merge_unresolved"
                            && message
                                .content
                                .contains("The executor finished without merging")
                    })
            );
            assert_eq!(
                std::fs::read_to_string(integration.join("conflict.txt")).unwrap(),
                "integrated edits"
            );
        } else {
            if mode == "orchestrator" {
                let pending = tokio::time::timeout(FIXTURE_TIMEOUT, async {
                    loop {
                        if let WsEvent::SwitchHopLimitPaused {
                            session_id,
                            pending_targets,
                            ..
                        } = events.recv().await.unwrap()
                            && session_id == sid
                        {
                            break pending_targets;
                        }
                    }
                })
                .await
                .unwrap();
                assert_eq!(pending, ["codex"]);
                assert!(
                    !engine
                        .store
                        .list_messages(sid, None, 30)
                        .unwrap()
                        .iter()
                        .any(|message| { message.metadata["failover_from"] == "claude" })
                );
                engine.continue_chain(sid, "conflicting", 1).await.unwrap();
            }
            let expected = format!("{mode} resolved");
            tokio::time::timeout(FIXTURE_TIMEOUT, async {
                loop {
                    if std::fs::read_to_string(integration.join("conflict.txt"))
                        .ok()
                        .as_deref()
                        == Some(expected.as_str())
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(root.join("conflict.txt")).unwrap(),
            "original"
        );
        let attempts = engine
            .store
            .list_trajectories(sid, Some("claude"), 10)
            .unwrap();
        assert_eq!(attempts.len(), 2);
    }
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn timed_out_consult_retires_its_prompt_before_the_next_turn() {
    let (base_url, switch, srv, _tmp, _paths) = start_test_server_with_paths().await;
    let response: Value = reqwest::Client::new()
        .post(format!("{base_url}/api/sessions"))
        .json(&json!({"orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = response["session"]["id"].as_str().unwrap();
    let task = |brief: &str| DispatchTaskSpec {
        access: Default::default(),
        target: "codex".into(),
        model: None,
        effort: None,
        task_brief: brief.into(),
        mode: "parallel".into(),
    };
    switch
        .execute_member_turn(session_id, "warmup", task("Warm up"), TurnPurpose::Normal)
        .await
        .unwrap();

    let timed_out = switch
        .execute_member_turn(
            session_id,
            "consult",
            task("[MOCK:SLEEP ms=12000]"),
            TurnPurpose::PeerConsult {
                caller: "antigravity".into(),
                deadline: tokio::time::Instant::now() + Duration::from_secs(2),
            },
        )
        .await;
    assert!(matches!(
        timed_out,
        Err(SwitchError::Acp(mh_acp::AcpError::Timeout(_)))
    ));
    assert!(
        switch
            .supervisor
            .get_discovered_options(session_id, "codex")
            .await
            .is_empty(),
        "a timed-out client must not remain in the supervisor cache"
    );
    let turns = switch
        .store
        .list_trajectories(session_id, Some("codex"), 10)
        .unwrap();
    assert!(turns.iter().any(
        |turn| turn.summary.contains("Peer consultation expired") && turn.finished_at.is_some()
    ));

    let (_, answer) = tokio::time::timeout(
        FIXTURE_TIMEOUT,
        switch.execute_member_turn(
            session_id,
            "followup",
            task(r#"[MOCK:REPLY text="Fresh turn completed"]"#),
            TurnPurpose::Normal,
        ),
    )
    .await
    .expect("the fresh prompt should finish after the timed-out client is retired")
    .unwrap();
    assert_eq!(answer, "Fresh turn completed");
    switch.supervisor.shutdown_all().await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quick_workspace_deletion_keeps_prior_recovery_and_removes_clean_workspaces() {
    let (base, engine, server, _temp, paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    for interrupted in [true, false] {
        let created = successful_ssh_json(
            http.post(format!("{base}/api/sessions"))
                .json(&json!({"title":"Quick recovery", "orchestrator_member":"codex"}))
                .send()
                .await
                .unwrap(),
        )
        .await;
        let session = created["session"]["id"].as_str().unwrap();
        let root = paths.standalone_session_root(session);
        let url = format!("{base}/api/sessions/{session}");
        let mut saved = None;
        if interrupted {
            let worktree =
                std::path::Path::new(created["session"]["integration_wt_path"].as_str().unwrap());
            recovery_fixture_git(worktree, &["switch", "--detach"]).await;
            std::fs::write(worktree.join("draft.txt"), "keep my draft").unwrap();
            let archived = successful_ssh_json(
                http.patch(&url)
                    .json(&json!({"archived":true}))
                    .send()
                    .await
                    .unwrap(),
            )
            .await;
            assert!(
                archived["harness_warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|warning| warning
                        .as_str()
                        .is_some_and(|text| text.contains("mh-recovered")))
            );
            let prefix = format!("refs/heads/mh-recovered/{session}/");
            saved = Some(
                recovery_fixture_git(&root, &["for-each-ref", "--format=%(refname)", &prefix])
                    .await,
            );
        }
        let deleted = successful_ssh_json(http.delete(&url).send().await.unwrap()).await;
        assert!(!root.exists());
        let recovery = paths.workspaces_dir.join(".mh-recovered");
        let retained = std::fs::read_dir(&recovery)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .find(|entry| entry.file_name().to_string_lossy().starts_with(session));
        if let Some(reference) = saved {
            let retained = retained.unwrap().path();
            assert!(
                deleted["harness_warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|warning| warning
                        .as_str()
                        .is_some_and(|text| text.contains(".mh-recovered")))
            );
            assert_eq!(
                recovery_fixture_git(&retained, &["show", &format!("{reference}^3:draft.txt")])
                    .await,
                "keep my draft"
            );
        } else {
            assert!(retained.is_none());
        }
    }
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn quick_cleanup_preserves_hidden_root_drafts_and_reports_retained_bytes() {
    use std::io::Write;

    let (base, engine, server, _temp, paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let draft_bytes = vec![b'x'; 2 * 1024 * 1024];
    for archived in [false, true] {
        let created = successful_ssh_json(
            http.post(format!("{base}/api/sessions"))
                .json(&json!({"title":"Quick hidden draft", "orchestrator_member":"codex"}))
                .send()
                .await
                .unwrap(),
        )
        .await;
        let sid = created["session"]["id"].as_str().unwrap();
        let root = paths.standalone_session_root(sid);
        let url = format!("{base}/api/sessions/{sid}");
        recovery_fixture_git(&root, &["config", "status.showUntrackedFiles", "no"]).await;
        if archived {
            successful_ssh_json(
                http.patch(&url)
                    .json(&json!({"archived":true}))
                    .send()
                    .await
                    .unwrap(),
            )
            .await;
            let mut excludes = std::fs::OpenOptions::new()
                .append(true)
                .open(root.join(".git/info/exclude"))
                .unwrap();
            writeln!(excludes, "draft.txt").unwrap();
        }
        std::fs::write(root.join("draft.txt"), &draft_bytes).unwrap();
        if archived {
            // A broken backup inventory cannot prevent independent storage cleanup.
            std::fs::write(paths.data_dir.join("backups"), "fixture is not a directory").unwrap();
            let result = successful_ssh_json(
                http.post(format!("{base}/api/storage/cleanup"))
                    .json(&json!({"action":"delete_archived"}))
                    .send()
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(result["result"]["removed_sessions"], 1);
            assert_eq!(result["result"]["accounting_incomplete"], true);
            assert!(
                result["result"]["recovered_bytes"].as_u64().unwrap() >= draft_bytes.len() as u64,
                "cleanup omitted the recovered draft from its accounting: {result}"
            );
            assert!(
                result["storage"]["recovered_workspace_bytes"]
                    .as_u64()
                    .unwrap()
                    >= (draft_bytes.len() * 2) as u64
            );
        } else {
            successful_ssh_json(http.delete(&url).send().await.unwrap()).await;
        }
        assert!(!root.exists());
        let recovered = std::fs::read_dir(paths.workspaces_dir.join(".mh-recovered"))
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| entry.file_name().to_string_lossy().starts_with(sid))
            .unwrap();
        assert_eq!(
            std::fs::read(recovered.path().join("draft.txt")).unwrap(),
            draft_bytes
        );
        assert!(engine.store.get_session(sid).is_err());
    }
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn quick_delete_returns_recovery_location_if_database_removal_fails() {
    let (base, engine, server, _temp, paths) = start_test_server_with_paths().await;
    let client = reqwest::Client::new();
    let created = successful_ssh_json(
        client
            .post(format!("{base}/api/sessions"))
            .json(&json!({"title":"Recovery after database error", "orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let sid = created["session"]["id"].as_str().unwrap();
    let root = paths.standalone_session_root(sid);
    std::fs::write(root.join("draft.txt"), "recoverable").unwrap();
    let database = rusqlite::Connection::open(paths.db_path()).unwrap();
    database.execute_batch("CREATE TRIGGER fixture_deny_session_delete BEFORE DELETE ON sessions BEGIN SELECT RAISE(ABORT, 'fixture'); END;").unwrap();
    let response = client
        .delete(format!("{base}/api/sessions/{sid}"))
        .send()
        .await
        .unwrap();
    assert!(!response.status().is_success());
    let body: Value = response.json().await.unwrap();
    let recovered = std::fs::read_dir(paths.workspaces_dir.join(".mh-recovered"))
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.file_name().to_string_lossy().starts_with(sid))
        .unwrap();
    assert!(
        body["harness_warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| {
                warning.as_str().is_some_and(|warning| {
                    warning.contains(&recovered.file_name().to_string_lossy().into_owned())
                })
            })
    );
    assert_eq!(
        std::fs::read_to_string(recovered.path().join("draft.txt")).unwrap(),
        "recoverable"
    );
    assert!(engine.store.get_session(sid).is_ok());
    server.abort();
}

#[tokio::test]
async fn archive_and_delete_wait_for_the_canceled_turn_to_release_its_worktree() {
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    let client = reqwest::Client::new();
    let created = successful_ssh_json(
        client
            .post(format!("{base}/api/sessions"))
            .json(&json!({"title":"Finalizer recovery", "orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let session = created["session"]["id"].as_str().unwrap();
    let checkout =
        std::path::Path::new(created["session"]["integration_wt_path"].as_str().unwrap());
    let runtime = engine.runtime(session).await.unwrap();
    let member = Arc::clone(
        runtime
            .member_locks
            .lock()
            .await
            .entry("codex".into())
            .or_default(),
    );
    let finalizer = member.lock().await;
    let url = format!("{base}/api/sessions/{session}");
    for request in [
        client.patch(&url).json(&json!({"archived":true})),
        client.delete(&url),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::CONFLICT);
        let error: Value = response.json().await.unwrap();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("still finishing workspace changes")
        );
        assert!(checkout.join(".git").is_file());
        assert!(engine.store.get_session(session).is_ok());
    }
    drop(finalizer);
    successful_ssh_json(
        client
            .patch(&url)
            .json(&json!({"archived":true}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(!checkout.exists());
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn storage_reports_migration_backups_and_cache_cleanup_keeps_them() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: tmp.path().join("config"),
        data_dir: tmp.path().join("data"),
        workspaces_dir: tmp.path().join("workspaces"),
    };
    std::fs::create_dir(&paths.data_dir).unwrap();
    let db_path = paths.db_path();
    let legacy = rusqlite::Connection::open(&db_path).unwrap();
    legacy.execute_batch("CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY); INSERT INTO schema_migrations VALUES (1);").unwrap();
    drop(legacy);
    let store = Store::open(&db_path).unwrap();
    let inventory = store.backup_inventory().unwrap();
    assert_eq!(inventory.count, 1);
    let (base, engine, server) = serve_test_store(paths.clone(), store).await;
    let client = reqwest::Client::new();
    let response = client
        .get(format!("{base}/api/storage"))
        .send()
        .await
        .unwrap();
    let stats = successful_ssh_json(response).await;
    let live_database_bytes = || {
        ["", "-wal", "-shm"]
            .iter()
            .filter_map(|suffix| {
                let mut path = db_path.as_os_str().to_owned();
                path.push(suffix);
                std::fs::metadata(path).ok().map(|meta| meta.len())
            })
            .sum::<u64>()
    };
    assert_eq!(
        stats["storage"]["database_bytes"],
        live_database_bytes() + inventory.bytes
    );
    let cleaned = successful_ssh_json(
        client
            .post(format!("{base}/api/storage/cleanup"))
            .json(&json!({ "action": "clear_caches" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        cleaned["storage"]["database_bytes"],
        live_database_bytes() + inventory.bytes
    );
    assert_eq!(engine.store.backup_inventory().unwrap(), inventory);
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn session_deletion_discards_only_ignored_bundles_and_cleanup_removes_ignored_orphans() {
    let (base, _, server, tmp, paths) = start_test_server_with_paths().await;
    let client = reqwest::Client::new();
    let repo = tmp.path().join("recovery-project");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(repo.join(".gitignore"), "*.ignored\n").unwrap();
    init_git_repo(&repo).await.unwrap();
    let project = successful_ssh_json(
        client
            .post(format!("{base}/api/projects"))
            .json(&json!({"root_path": repo}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let project_id = project["project"]["id"].as_str().unwrap();
    let session = successful_ssh_json(
        client
            .post(format!("{base}/api/projects/{project_id}/sessions"))
            .json(&json!({"orchestrator_member":"codex","isolation_mode":"worktree_per_member"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let id = session["session"]["id"].as_str().unwrap();
    let checkout =
        std::path::Path::new(session["session"]["integration_wt_path"].as_str().unwrap());
    let data = b"private recovery payload";
    std::fs::write(checkout.join("output.ignored"), data).unwrap();
    let recovery = paths.data_dir.join("workspace-recovery");
    let bundle = |name: &str| {
        let path = recovery.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("recovery.json"), "{}").unwrap();
        std::fs::write(path.join("0"), data).unwrap();
        path
    };
    let deleted_chat = bundle(&format!("{id}-ignored-abcdef"));
    let orphan = bundle("s_orphan-ignored-abcdef");
    let known_edits = bundle(&format!("{id}-upper-abcdef"));
    let removed = successful_ssh_json(
        client
            .delete(format!("{base}/api/sessions/{id}"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(removed["deleted"], true);
    assert!(!checkout.exists());

    assert!(!deleted_chat.exists());
    assert!(orphan.exists());
    assert!(known_edits.exists());

    let archived = successful_ssh_json(
        client
            .post(format!("{base}/api/projects/{project_id}/sessions"))
            .json(&json!({"title": "Archived recovery fixture", "orchestrator_member": "codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let archived_id = archived["session"]["id"].as_str().unwrap();
    let archived_bundle = bundle(&format!("{archived_id}-ignored-abcdef"));
    successful_ssh_json(
        client
            .patch(format!("{base}/api/sessions/{archived_id}"))
            .json(&json!({"archived": true}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let bulk = successful_ssh_json(
        client
            .post(format!("{base}/api/storage/cleanup"))
            .json(&json!({"action": "delete_archived"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(bulk["result"]["removed_sessions"], 1);
    assert!(!archived_bundle.exists());
    assert!(orphan.exists());
    assert!(known_edits.exists());

    let cleaned = successful_ssh_json(
        client
            .post(format!("{base}/api/storage/cleanup"))
            .json(&json!({"action":"clear_caches"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let bundles = cleaned["storage"]["workspace_recovery_bundles"]
        .as_array()
        .unwrap();
    assert_eq!(bundles.len(), 1);
    assert_eq!(std::fs::read(known_edits.join("0")).unwrap(), data);
    assert!(!orphan.exists());
    assert!(cleaned["result"]["cache_freed_bytes"].as_u64().unwrap() >= data.len() as u64);
    let bundle_id = bundles[0]["id"].as_str().unwrap();
    let bundle_path = known_edits;
    let unrelated = bundle_path.with_file_name("unrecognized-ignored-abcdef");
    std::fs::create_dir(&unrelated).unwrap();
    let denied = client
        .delete(format!(
            "{base}/api/storage/recovery/unrecognized-ignored-abcdef"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), reqwest::StatusCode::NOT_FOUND);
    assert!(unrelated.exists());

    let discarded = successful_ssh_json(
        client
            .delete(format!("{base}/api/storage/recovery/{bundle_id}"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(discarded["discarded"], true);
    assert!(!bundle_path.exists());
    assert!(unrelated.exists());
    server.abort();
}

#[tokio::test]
async fn unreadable_recovery_inventory_does_not_block_cache_cleanup() {
    let (base, _, server, _tmp, paths) = start_test_server_with_paths().await;
    let recovery = paths.data_dir.join("workspace-recovery");
    std::fs::write(&recovery, "retained").unwrap();
    let cache = paths.data_dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("disposable"), "clear me").unwrap();
    let response = successful_ssh_json(
        reqwest::Client::new()
            .post(format!("{base}/api/storage/cleanup"))
            .json(&json!({"action":"clear_caches"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(response["result"]["accounting_incomplete"], true);
    assert_eq!(response["result"]["cache_freed_bytes"], 8);
    assert_eq!(std::fs::read(recovery).unwrap(), b"retained");
    assert!(!cache.join("disposable").exists());
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn standalone_archive_compact_and_storage_cleanup_lifecycle() {
    let (base_url, switch, srv, _tmp, paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();

    // 1. Standalone session creation with project_id == null & isolated workspace
    let sess_resp: Value = http
        .post(format!("{base_url}/api/sessions"))
        .json(&json!({ "title": "Archive and restore fixture", "orchestrator_member": "codex" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(sess_resp["session"]["project_id"].is_null());
    let sid = sess_resp["session"]["id"].as_str().unwrap().to_string();
    let ws_root = paths.standalone_session_root(&sid);
    let int_wt = std::path::PathBuf::from(
        sess_resp["session"]["integration_wt_path"]
            .as_str()
            .unwrap(),
    );
    assert!(ws_root.join(".git").exists());
    assert!(int_wt.exists());

    let listed: Value = http
        .get(format!("{base_url}/api/sessions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(listed["sessions"][0]["id"], sid);

    // 2. Reject Promote on standalone session
    let prom = http
        .post(format!("{base_url}/api/sessions/{sid}/promote"))
        .json(&json!({ "mode": PromoteMode::Squash }))
        .send()
        .await
        .unwrap();
    assert_eq!(prom.status(), reqwest::StatusCode::BAD_REQUEST);

    let int_branch = sess_resp["session"]["integration_branch"].as_str().unwrap();
    let shell_worktree = ensure_member_worktree(&ws_root, &sid, int_branch, "codex")
        .await
        .unwrap();
    std::fs::write(
        shell_worktree.path.join("shell-notes.txt"),
        "keep this work\n",
    )
    .unwrap();

    // 3. Archive prunes checkouts, hides from default list, unarchive restores checkout
    let arch_resp: Value = http
        .patch(format!("{base_url}/api/sessions/{sid}"))
        .json(&json!({ "archived": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(arch_resp["session"]["archived_at"].is_number());
    assert!(!int_wt.exists());

    let blocked = http
        .post(format!("{base_url}/api/sessions/{sid}/messages"))
        .json(&json!({ "content": "This session is archived" }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), reqwest::StatusCode::BAD_REQUEST);
    let shell = http
        .post(format!("{base_url}/api/sessions/{sid}/run-command"))
        .json(&json!({ "command": "cd" }))
        .send()
        .await
        .unwrap();
    assert_eq!(shell.status(), reqwest::StatusCode::CONFLICT);

    let branch_out = std::process::Command::new("git")
        .args(["branch", "--list", &format!("mh/{sid}/integration")])
        .current_dir(&ws_root)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&branch_out.stdout).contains(&format!("mh/{sid}/integration")));

    let list_active: Value = http
        .get(format!("{base_url}/api/sessions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(list_active["sessions"].as_array().unwrap().is_empty());

    let list_all: Value = http
        .get(format!("{base_url}/api/sessions?include_archived=true"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list_all["sessions"].as_array().unwrap().len(), 1);

    let unarch_resp: Value = http
        .patch(format!("{base_url}/api/sessions/{sid}"))
        .json(&json!({ "archived": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(unarch_resp["session"]["archived_at"].is_null());
    assert!(int_wt.exists());

    let restored = ensure_member_worktree(&ws_root, &sid, int_branch, "codex")
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(restored.path.join("shell-notes.txt"))
            .unwrap()
            .trim_end(),
        "keep this work"
    );

    // 4. Wait for the restored session's merge before compacting its context.
    let mut events = switch.events_tx.subscribe();
    http.post(format!("{base_url}/api/sessions/{sid}/messages"))
        .json(&json!({ "content": "@codex [MOCK:WRITE path=\"note.txt\" content=\"hi\\n\"]" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if let mh_core::WsEvent::GitBranchUpdated { session_id, .. } =
                events.recv().await.unwrap()
                && session_id == sid
            {
                break;
            }
        }
    })
    .await
    .expect("restored session did not publish the integrated edit");
    assert_eq!(
        std::fs::read_to_string(int_wt.join("note.txt"))
            .unwrap()
            .trim_end(),
        "hi"
    );

    let cmp_resp: Value = http
        .post(format!("{base_url}/api/sessions/{sid}/compact"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!cmp_resp["message"]["id"].as_str().unwrap().is_empty());
    let updated_sess = switch.store.get_session(&sid).unwrap();
    assert!(!updated_sess.working_summary.trim().is_empty());

    // 5. Storage stats + clear_caches (orphans) + delete_archived cleanup
    let orphan_dir = paths.workspaces_dir.join("s_a1b2c3d4e5");
    let unrelated = paths.workspaces_dir.join("personal-notes");
    std::fs::create_dir_all(&orphan_dir).unwrap();
    std::fs::create_dir_all(&unrelated).unwrap();
    std::fs::write(orphan_dir.join("junk.bin"), vec![42u8; 4096]).unwrap();

    let st_before: Value = http
        .get(format!("{base_url}/api/storage"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(st_before["storage"]["standalone_count"], 1);
    assert_eq!(st_before["storage"]["orphan_dirs_count"], 1);

    let clear_resp: Value = http
        .post(format!("{base_url}/api/storage/cleanup"))
        .json(&json!({ "action": "clear_caches" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(clear_resp["result"]["removed_dirs"], 1);
    assert!(!orphan_dir.exists());
    assert!(unrelated.is_dir());

    // Archive again then delete archived sessions via cleanup API
    http.patch(format!("{base_url}/api/sessions/{sid}"))
        .json(&json!({ "archived": true }))
        .send()
        .await
        .unwrap();
    let del_arch: Value = http
        .post(format!("{base_url}/api/storage/cleanup"))
        .json(&json!({ "action": "delete_archived" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del_arch["result"]["removed_sessions"], 1);
    assert!(!ws_root.exists());
    assert_eq!(del_arch["storage"]["archived_sessions_count"], 0);

    switch.supervisor.shutdown_all().await;
    srv.abort();
}

#[tokio::test]
async fn personas_share_an_adapter_with_independent_preferences_and_can_be_removed() {
    let (base_url, switch, srv, _tmp, paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base_url}/api/sessions"))
        .json(&json!({"title":"Persona test", "orchestrator_member":"codex"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let endpoint = format!("{base_url}/api/sessions/{sid}");
    for (handle, model, effort) in [
        ("reviewer", "gpt-5.4", "high"),
        ("writer", "gpt-5.4-mini", "low"),
    ] {
        let member: Value = http
            .post(format!("{endpoint}/members"))
            .json(&json!({"handle":handle, "adapter_id":"codex",
                "active_model":model, "active_effort":effort}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(member["member"]["adapter_id"], "codex");
        assert_eq!(member["member"]["active_model"], model);
        assert_eq!(member["member"]["active_effort"], effort);
    }
    http.patch(&endpoint)
        .json(&json!({"orchestrator_member":"reviewer"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    http.delete(format!("{endpoint}/members/reviewer"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(switch.store.get_member(sid, "reviewer").is_err());
    assert!(
        switch
            .store
            .get_session(sid)
            .unwrap()
            .orchestrator_member
            .is_none()
    );
    let writer = switch.store.get_member(sid, "writer").unwrap();
    assert_eq!(writer.active_model.as_deref(), Some("gpt-5.4-mini"));
    assert_eq!(writer.active_effort.as_deref(), Some("low"));

    {
        let mut config = switch.config.write().await;
        let added = config.adapters["codex"].clone();
        config.adapters.insert("later".into(), added);
    }
    for _ in 0..2 {
        http.delete(format!("{endpoint}/members/codex"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let detail: Value = http
            .get(&endpoint)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            !detail["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["handle"] == "codex")
        );
        assert!(
            detail["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["handle"] == "writer")
        );
        assert!(
            detail["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["handle"] == "later")
        );
        assert!(
            Store::open(&paths.db_path())
                .unwrap()
                .provision_default_member(sid, "codex", "Codex")
                .unwrap()
                .is_none()
        );
        http.post(format!("{endpoint}/members"))
            .json(&json!({"handle":"codex","adapter_id":"codex"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    switch.supervisor.shutdown_all().await;
    srv.abort();
}

#[tokio::test]
async fn settings_backup_and_global_personas_preserve_session_choices() {
    let (base_url, switch, srv, _tmp, _paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let settings_url = format!("{base_url}/api/settings");
    let sessions_url = format!("{base_url}/api/sessions");
    let create_session = |title: &'static str| {
        http.post(&sessions_url)
            .json(&json!({"title": title, "orchestrator_member": "codex"}))
    };

    let existing: Value = create_session("Existing session")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let existing_id = existing["session"]["id"].as_str().unwrap();

    let backup = json!({
        "version": 1,
        "theme": "daylight",
        "preferences": {
            "global_personas": [{
                "handle": "@Reviewer", "adapter_id": "claude", "display_name": "Reviewer",
                "persona_prompt": "Review diffs.",
                "active_model": "mock-sonnet", "active_effort": "low"
            }],
            "adapter_defaults": [{
                "adapter_id": "codex", "default_model": "mock-fast", "default_effort": "medium"
            }],
            "quota_preferences": [{
                "adapter_id": "codex", "plan_label": "Fixture", "exact_probe_opt_in": false,
                "manual_5h_pct": 25.0, "manual_weekly_pct": null
            }]
        }
    });
    let mut invalid = backup.clone();
    invalid["preferences"]["quota_preferences"][0]["manual_5h_pct"] = json!(150.0);
    assert_eq!(
        http.post(&settings_url)
            .json(&invalid)
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );
    assert!(switch.store.list_global_personas().unwrap().is_empty());

    let imported: Value = http
        .post(&settings_url)
        .json(&backup)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut expected = backup;
    expected["preferences"]["global_personas"][0]["handle"] = json!("reviewer");
    assert_eq!(imported, expected);

    let exported: Value = http
        .get(&settings_url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(exported["preferences"], imported["preferences"]);
    let notification_prefs = json!({ "approval_requests": true, "turn_completions": false });
    let notification_url = format!("{settings_url}/notifications");
    http.put(&notification_url)
        .json(&notification_prefs)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let restored: Value = http
        .post(&settings_url)
        .json(&expected)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        restored["preferences"]["notifications"],
        json!({ "enabled": true, "approval_requests": true, "turn_completions": false })
    );
    assert!(switch.store.get_member(existing_id, "reviewer").is_err());

    let add = || http.post(format!("{sessions_url}/{existing_id}/personas/reviewer"));
    add().send().await.unwrap().error_for_status().unwrap();
    assert_eq!(
        add().send().await.unwrap().status(),
        reqwest::StatusCode::CONFLICT
    );

    let created: Value = create_session("New session from backup")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let reviewer = switch.store.get_member(sid, "reviewer").unwrap();
    assert_eq!(reviewer.active_model.as_deref(), Some("mock-sonnet"));
    assert_eq!(reviewer.persona_prompt, "Review diffs.");
    assert_eq!(
        switch
            .store
            .get_member(sid, "codex")
            .unwrap()
            .active_model
            .as_deref(),
        Some("mock-fast")
    );

    http.post(format!("{sessions_url}/{sid}/messages"))
        .json(&json!({
            "content":"@codex and @reviewer[mentioned-model] summarize this.",
            "recipient_overrides":{
                "codex":{"model":"mock-strong","effort":"high"},
                "reviewer":{"model":"from-menu","effort":"medium"},
                "antigravity":{"model":"unaddressed"}
            }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let find_turn = |handle: &str| {
        switch
            .store
            .list_trajectories(sid, Some(handle), 1)
            .unwrap()
            .pop()
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let (Some(codex), Some(reviewer)) = (find_turn("codex"), find_turn("reviewer")) {
                assert_eq!(codex.model.as_deref(), Some("mock-strong"));
                assert_eq!(codex.effort.as_deref(), Some("high"));
                assert_eq!(reviewer.model.as_deref(), Some("mentioned-model"));
                assert_eq!(reviewer.effort.as_deref(), Some("medium"));
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    assert!(find_turn("antigravity").is_none());
    assert_eq!(
        switch
            .store
            .get_member(sid, "reviewer")
            .unwrap()
            .active_effort
            .as_deref(),
        Some("low")
    );

    http.delete(format!("{base_url}/api/personas/reviewer"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(switch.store.list_global_personas().unwrap().is_empty());
    assert!(switch.store.get_member(sid, "reviewer").is_ok());
    switch.supervisor.shutdown_all().await;
    srv.abort();
}

#[tokio::test]
async fn delegates_body_mentions_and_keeps_intent_routing_out_of_chat() {
    let (base_url, switch, srv, _tmp, _paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base_url}/api/sessions"))
        .json(&json!({ "title": "Routing regression", "orchestrator_member": "antigravity" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let endpoint = format!("{base_url}/api/sessions/{sid}/messages");

    let ambiguous: Value = http.post(&endpoint)
        .json(&json!({ "content": "Use @antigravity as background and ask @codex to review the task." }))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(ambiguous["message"]["recipients"], json!(["codex"]));
    let intent_chain = ambiguous["message"]["chain_id"].as_str().unwrap();

    let direct: Value = http.post(&endpoint)
        .json(&json!({ "content": "@codex say hello to @antigravity [MOCK:REPLY text=\"@antigravity and I agree.\"]" }))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(direct["message"]["recipients"], json!(["codex"]));
    let handoff_chain = direct["message"]["chain_id"].as_str().unwrap();
    let runtime = switch.runtime(sid).await.unwrap();

    let messages = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let messages = switch.store.list_messages(sid, None, 50).unwrap();
            let settled = {
                let chains = runtime.chains.lock().await;
                [intent_chain, handoff_chain].into_iter().all(|id| {
                    chains
                        .get(id)
                        .is_none_or(|chain| !chain.has_pending_turns())
                })
            };
            if settled
                && messages.iter().any(|message| {
                    message.chain_id == handoff_chain
                        && message.sender_id == "codex"
                        && message.metadata["turn_complete"] == true
                })
            {
                break messages;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();

    let intent_authors: Vec<_> = messages
        .iter()
        .filter(|message| message.chain_id == intent_chain)
        .map(|message| message.sender_id.as_str())
        .collect();
    assert_eq!(intent_authors, ["user", "codex"]);
    let handoff_authors: Vec<_> = messages
        .iter()
        .filter(|message| message.chain_id == handoff_chain)
        .map(|message| message.sender_id.as_str())
        .collect();
    assert_eq!(handoff_authors, ["user", "codex"]);
    assert_eq!(
        switch
            .store
            .list_trajectories(sid, Some("antigravity"), 10)
            .unwrap()
            .len(),
        0
    );
    switch.supervisor.shutdown_all().await;
    srv.abort();
}

#[tokio::test]
async fn busy_peer_batches_handoffs_and_keeps_its_chain_overrides() {
    let (base, engine, server, temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title": "Queued handoffs", "isolation_mode": "worktree_per_member"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let gate = temp.path().join("release-peers");
    let kickoff = engine.handle_user_message(sid, format!(
        r#"@codex[mock-pro:high] @claude [MOCK:PROGRESS text="Waiting for handoffs"] [MOCK:SLEEP ms="20000" until="{}"]"#,
        gate.display(),
    )).await.unwrap();
    let (codex_turn, claude_turn) = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let messages = engine.store.list_messages(sid, None, 30).unwrap();
            let waiting = |handle: &str| {
                messages.iter().find_map(|message| {
                    (message.chain_id == kickoff.chain_id
                        && message.sender_id == handle
                        && message.content == "Waiting for handoffs")
                        .then(|| message.turn_id.clone())
                        .flatten()
                })
            };
            if let (Some(codex), Some(claude)) = (waiting("codex"), waiting("claude")) {
                break (codex, claude);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let call = async |tool: &str, args: Value| -> Value {
        let result: Value = http.post(format!("{base}/internal/mcp"))
            .bearer_auth(engine.member_bridge_token(sid, "claude"))
            .json(&json!({"session_id":sid, "caller":"claude", "action":"call", "tool_name":tool,"arguments":args}))
            .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_ne!(result["isError"], true, "{result}");
        result
    };
    let peers = call("chat_list_peers", json!({})).await;
    let peer = peers["peers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|peer| peer["handle"] == "codex")
        .unwrap();
    assert_eq!(peer["current_turn_id"], codex_turn);
    assert_eq!(peer["active_model"], "mock-pro");
    assert_eq!(peer["active_effort"], "high");
    assert!(peer["default_effort"].is_null());

    let mut posted = Vec::new();
    for content in [
        r#"[MOCK:PROGRESS text="Handled first request"]"#,
        r#"[MOCK:REPLY text="Handled second request"]"#,
    ] {
        let sent = call(
            "chat_send_message",
            json!({"to":["codex"],"content":content}),
        )
        .await;
        let message = engine
            .store
            .get_message(sent["message_id"].as_str().unwrap())
            .unwrap();
        assert_eq!(message.turn_id.as_deref(), Some(claude_turn.as_str()));
        assert_eq!(message.recipients, ["codex"]);
        posted.push(message.id);
    }
    std::fs::write(gate, "").unwrap();
    let (first, second) = tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            let messages = engine.store.list_messages(sid, None, 30).unwrap();
            let find = |content: &str| {
                messages.iter().find_map(|message| {
                    (message.chain_id == kickoff.chain_id
                        && message.sender_id == "codex"
                        && message.content == content)
                        .then(|| message.turn_id.clone())
                        .flatten()
                })
            };
            if let (Some(first), Some(second)) = (
                find("Handled first request"),
                find("Handled second request"),
            ) {
                break (first, second);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(first, second);
    assert_ne!(first, codex_turn);
    let followup = engine.store.get_trajectory(&second).unwrap();
    assert_eq!(followup.model.as_deref(), Some("mock-pro"));
    assert_eq!(followup.effort.as_deref(), Some("high"));
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        while engine.store.get_trajectory(&second).unwrap().status == mh_core::TurnStatus::Running {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let links = engine
        .store
        .request_handoffs(sid, &kickoff.chain_id)
        .unwrap();
    assert_eq!(links.len(), 2);
    for (link, message_id) in links.iter().zip(posted) {
        assert_eq!(link.source_message_id.as_ref(), Some(&message_id));
        assert_eq!(link.caller_turn_id, claude_turn);
        assert_eq!(link.helper_turn_id, second);
        assert!(!link.waits);
        assert_eq!(link.status, mh_core::TurnStatus::Completed);
        assert!(link.result.as_ref().is_some_and(|value| !value.is_empty()));
    }
    assert_eq!(
        engine
            .store
            .list_trajectories(sid, Some("codex"), 10)
            .unwrap()
            .len(),
        2
    );
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn orchestrator_reports_during_work_and_queues_feedback_with_separate_persona_contexts() {
    let (base_url, switch, srv, tmp, _paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http.post(format!("{base_url}/api/sessions"))
        .json(&json!({
            "title": "Async monitoring fixture",
            "orchestrator_member": "antigravity",
            "members": [
                {"handle": "codex", "adapter_id": "codex"},
                {"handle": "antigravity", "adapter_id": "antigravity"},
                {"handle": "agy-monitor", "adapter_id": "antigravity", "persona_prompt": "Monitor project progress."}
            ],
        }))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let endpoint = format!("{base_url}/api/sessions/{sid}/messages");
    let release = tmp.path().join("release.flag");
    let post = async |content: &str| -> mh_core::ChatMessage {
        let body: Value = http
            .post(&endpoint)
            .json(&json!({ "content": content }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        serde_json::from_value(body["message"].clone()).unwrap()
    };

    let kickoff = post(&format!(
        "@codex [MOCK:PROGRESS text=\"Starting work on the cache\"] [MOCK:SLEEP ms=\"60000\" until=\"{}\"] [MOCK:REPLY text=\"Original complete: blue cache\"]",
        release.to_string_lossy().replace('\\', "/")
    )).await;
    let running_turn = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(turn_id) = switch
                .store
                .list_messages(sid, None, 50)
                .unwrap()
                .into_iter()
                .find(|message| message.content == "Starting work on the cache")
                .and_then(|message| message.turn_id)
            {
                break turn_id;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();

    let monitor =
        post("Report the current Codex task status. [MOCK:MCP tool=\"chat_list_peers\" permission=\"required\" args={}]")
            .await;
    assert_eq!(monitor.recipients, ["antigravity"]);
    let report = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let messages = switch.store.list_messages(sid, None, 50).unwrap();
            if let Some(report) = messages.into_iter().find(|message| {
                message.chain_id == monitor.chain_id
                    && message.sender_id == "antigravity"
                    && message.metadata["streaming"] == false
            }) {
                break report;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert!(report.content.contains("MCP chat_list_peers ok"));
    assert!(report.content.contains(&running_turn));
    let orchestrator = switch.store.get_member(sid, "antigravity").unwrap();
    let feedback_args = json!({
        "to": ["codex"],
        "content": "Use green cache. [MOCK:REPLY text=\"Feedback received: green cache\"]"
    });
    let guidance = post(&format!(
        "Forward my new report label to Codex. [MOCK:MCP tool=\"chat_send_message\" permission=\"required\" args={feedback_args}]"
    )).await;
    assert_eq!(guidance.recipients, ["antigravity"]);
    let handoff = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(handoff) = switch
                .store
                .list_messages(sid, None, 50)
                .unwrap()
                .into_iter()
                .find(|message| {
                    message.chain_id == guidance.chain_id
                        && message.metadata["via"] == "mcp_chat_send_message"
                })
            {
                break handoff;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(handoff.recipients, ["codex"]);
    let before_release = switch
        .store
        .list_trajectories(sid, Some("codex"), 10)
        .unwrap();
    assert_eq!(before_release.len(), 1);
    assert_eq!(before_release[0].turn_id, running_turn);
    assert_eq!(before_release[0].status, mh_core::TurnStatus::Running);
    std::fs::write(release, "").unwrap();

    let messages = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let messages = switch.store.list_messages(sid, None, 50).unwrap();
            if messages.iter().any(|message| {
                message.content == "Feedback received: green cache"
                    && message.sender_id == "codex"
                    && message.chain_id == guidance.chain_id
            }) {
                break messages;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let starting = messages
        .iter()
        .find(|message| message.content == "Starting work on the cache")
        .unwrap();
    let original_reply = messages
        .iter()
        .find(|message| message.content == "Original complete: blue cache")
        .unwrap();
    let feedback_reply = messages
        .iter()
        .find(|message| message.content == "Feedback received: green cache")
        .unwrap();
    assert_eq!(starting.chain_id, kickoff.chain_id);
    assert_eq!(original_reply.turn_id, starting.turn_id);
    assert!(starting.seq < monitor.seq && report.seq < guidance.seq);
    assert!(guidance.seq < handoff.seq && handoff.seq < original_reply.seq);
    // The orchestrator's acknowledgement and the original executor's reply are concurrent.
    assert!(original_reply.seq < feedback_reply.seq);
    let after_release = switch
        .store
        .list_trajectories(sid, Some("codex"), 10)
        .unwrap();
    assert_eq!(after_release.len(), 2);
    let original = after_release
        .iter()
        .find(|turn| turn.turn_id == running_turn)
        .unwrap();
    let followup = after_release
        .iter()
        .find(|turn| turn.turn_id != running_turn)
        .unwrap();
    assert!(handoff.created_at <= original.finished_at.unwrap());
    assert!(original.finished_at.unwrap() <= followup.started_at);

    let second_persona =
        post("@agy-monitor [MOCK:MCP tool=\"chat_list_peers\" permission=\"required\" args={}]")
            .await;
    assert_eq!(second_persona.recipients, ["agy-monitor"]);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let messages = switch.store.list_messages(sid, None, 50).unwrap();
            assert!(
                !messages
                    .iter()
                    .any(|message| message.chain_id == second_persona.chain_id
                        && message.kind == MessageKind::PermissionCard)
            );
            if messages.iter().any(|message| {
                message.sender_id == "agy-monitor"
                    && message.content.starts_with("MCP chat_list_peers ok")
                    && message.chain_id == second_persona.chain_id
                    && message.metadata["turn_complete"] == true
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let monitor = switch.store.get_member(sid, "agy-monitor").unwrap();
    let current_orchestrator = switch.store.get_member(sid, "antigravity").unwrap();
    assert_eq!(monitor.adapter_id, current_orchestrator.adapter_id);
    assert!(monitor.acp_session_id.is_some());
    assert!(orchestrator.acp_session_id.is_some());
    assert_ne!(monitor.acp_session_id, current_orchestrator.acp_session_id);
    assert_eq!(
        orchestrator.acp_session_id,
        current_orchestrator.acp_session_id
    );
    assert_ne!(monitor.worktree_path, current_orchestrator.worktree_path);
    assert!(monitor.last_seen_msg_seq > current_orchestrator.last_seen_msg_seq);

    switch.supervisor.shutdown_all().await;
    srv.abort();
}

#[tokio::test]
async fn brokered_agent_commands_receive_the_effective_preview_ports() {
    let (base, switch, server, _temp, paths) = start_test_server_with_paths().await;
    switch.configure_preview_ports("5173,8000-8010".into());
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title":"Brokered preview ports", "isolation_mode":"shared_cwd", "permission_policy":"full_access"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let command = if cfg!(windows) {
        "echo %MH_PORT_PREVIEW_PORTS%>preview-ports.txt"
    } else {
        "echo $MH_PORT_PREVIEW_PORTS > preview-ports.txt"
    };
    let task = task_for("codex", &format!("[MOCK:SH cmd=\"{command}\"]"));
    tokio::time::timeout(
        FIXTURE_TIMEOUT,
        switch.execute_member_turn(sid, "preview-port-fixture", task, TurnPurpose::Normal),
    )
    .await
    .unwrap()
    .unwrap();
    let output = paths.standalone_session_root(sid).join("preview-ports.txt");
    assert_eq!(
        tokio::fs::read_to_string(&output).await.unwrap().trim(),
        "5173,8000-8010"
    );
    switch.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_skills_builtin_install_mcp_access_and_slash_preload() {
    let (base_url, switch, srv, _tmp, paths) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();

    // 1. Preinstalled Meta-Harness Docs skill is automatically present and enabled
    let list_res: Value = http
        .get(format!("{base_url}/api/skills"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let skills = list_res["skills"].as_array().unwrap();
    let builtin = skills
        .iter()
        .find(|s| s["id"] == "meta-harness-docs")
        .expect("preinstalled meta-harness-docs skill should be listed");
    assert_eq!(builtin["enabled"], true);
    assert_eq!(builtin["source"], "builtin");
    assert_eq!(builtin["builtin_modified"], false);
    let detail: Value = http
        .get(format!("{base_url}/api/skills/meta-harness-docs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        detail["detail"]["content"]
            .as_str()
            .unwrap()
            .contains(concat!("version: ", env!("CARGO_PKG_VERSION")))
    );
    let rejected = http
        .put(format!("{base_url}/api/skills/meta-harness-docs/content"))
        .json(&json!({"file":"SKILL.md","content":"edited"}))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status().as_u16(), 403);

    let ref_detail: Value = http
        .get(format!(
            "{base_url}/api/skills/meta-harness-docs?file=references/usage-and-workflows.md"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        ref_detail["detail"]["content"]
            .as_str()
            .unwrap()
            .contains("MCP Collaboration Tools")
    );

    // 2. Create custom inline skill & install local folder skill + repo-local .agents/skills/
    let custom_resp: Value = http
        .post(format!("{base_url}/api/skills"))
        .json(&json!({
            "id": "custom-audit",
            "name": "Custom Audit",
            "description": "Verify invariants.",
            "content": "# Custom Audit\nCheck invariants carefully.\n"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(custom_resp["skill"]["id"], "custom-audit");
    assert_eq!(custom_resp["skill"]["source"], "custom");

    let local_pkg = tempfile::tempdir().unwrap();
    std::fs::write(
        local_pkg.path().join("SKILL.md"),
        "---\nname: local-helper\ntitle: Local Helper\ndescription: Helps with local utilities.\n---\n# Local Helper\nBody\n",
    )
    .unwrap();
    let folder_resp: Value = http
        .post(format!("{base_url}/api/skills/install-folder"))
        .json(&json!({ "path": local_pkg.path().to_string_lossy() }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(folder_resp["installed"][0]["id"], "local-helper");

    let conflicting_bundle = tempfile::tempdir().unwrap();
    for slug in ["another-helper", "custom-audit"] {
        let dir = conflicting_bundle.path().join(slug);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {slug}\n---\nReplacement\n"),
        )
        .unwrap();
    }
    let duplicate = http
        .post(format!("{base_url}/api/skills/install-folder"))
        .json(&json!({"path": conflicting_bundle.path().to_string_lossy()}))
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), reqwest::StatusCode::CONFLICT);
    let original: Value = http
        .get(format!("{base_url}/api/skills/custom-audit"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(original["detail"]["skill"]["source"], "custom");
    assert!(
        original["detail"]["content"]
            .as_str()
            .unwrap()
            .contains("Check invariants carefully.")
    );
    let other = http
        .get(format!("{base_url}/api/skills/another-helper"))
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), reqwest::StatusCode::NOT_FOUND);

    let oversized = http.post(format!("{base_url}/api/skills"))
        .json(&json!({"id":"retry-skill", "name":"Retry Skill", "description":"Test size validation.", "content":"x".repeat(512 * 1024)}))
        .send().await.unwrap();
    assert_eq!(oversized.status(), reqwest::StatusCode::BAD_REQUEST);
    let retry = http.post(format!("{base_url}/api/skills"))
        .json(&json!({"id":"retry-skill", "name":"Retry Skill", "description":"Test size validation.", "content":"# Valid skill"}))
        .send().await.unwrap();
    assert_eq!(retry.status(), reqwest::StatusCode::OK);

    let repo_dir = tempfile::tempdir().unwrap();
    std::fs::write(repo_dir.path().join("README.md"), "# Repo\n").unwrap();
    let repo_skill = repo_dir.path().join(".agents/skills/repo-conventions");
    std::fs::create_dir_all(&repo_skill).unwrap();
    std::fs::write(
        repo_skill.join("SKILL.md"),
        "---\nname: repo-conventions\ntitle: Repo Conventions\ndescription: Repo rules.\n---\n# Repo\nFollow repo conventions.\n",
    )
    .unwrap();
    init_git_repo(repo_dir.path()).await.unwrap();

    let proj_resp: Value = http
        .post(format!("{base_url}/api/projects"))
        .json(&json!({ "root_path": repo_dir.path().to_string_lossy() }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let project_id = proj_resp["project"]["id"].as_str().unwrap().to_string();

    let proj_skills: Value = http
        .get(format!("{base_url}/api/skills?project_id={project_id}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        proj_skills["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "repo-conventions" && s["source"] == "project")
    );

    // A non-orchestrator can use registered switch MCP tools and records skill use on its turn.
    let sess_resp: Value = http
        .post(format!("{base_url}/api/projects/{project_id}/sessions"))
        .json(&json!({
            "title": "Skill Test Session",
            "orchestrator_member": "antigravity"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess_resp["session"]["id"].as_str().unwrap().to_string();

    let skill_args = json!({
        "skill": "meta-harness-docs",
        "path": "references/architecture-and-crates.md"
    });
    http.post(format!("{base_url}/api/sessions/{sid}/messages"))
        .json(&json!({
            "content": format!("@codex [MOCK:MCP tool=\"skill_read\" permission=\"required\" args={skill_args}]")
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let msgs = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let list = switch.store.list_messages(&sid, None, 50).unwrap();
            if list.iter().any(|m| {
                m.sender_id == "codex"
                    && m.metadata["streaming"] == false
                    && m.content.contains("MCP skill_read ok")
            }) {
                break list;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let turn_id = msgs
        .iter()
        .find(|m| m.sender_id == "codex" && m.content.contains("MCP skill_read ok"))
        .and_then(|message| message.turn_id.as_deref())
        .unwrap();
    assert!(
        switch
            .store
            .list_trajectory_events(turn_id)
            .unwrap()
            .iter()
            .any(|event| {
                event.event_kind == mh_core::TrajectoryEventKind::Skill
                    && event.payload["skill_id"] == "meta-harness-docs"
            })
    );
    assert!(
        !msgs
            .iter()
            .any(|message| message.kind == MessageKind::ActivityPill
                && message.metadata["skill_id"].is_string())
    );
    assert!(
        msgs.iter()
            .any(|m| m.sender_id == "codex" && m.content.contains("Rust Crate Dependency DAG")),
        "expected skill_read result to include architecture-and-crates content"
    );

    // Model stale member status after a prompt closes while its activity is still displayed.
    use mh_core::MemberStatus;
    tokio::time::timeout(FIXTURE_TIMEOUT, async {
        loop {
            if matches!(
                switch.get_member_statuses(&sid).await.get("codex"),
                Some((MemberStatus::Idle, _))
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let runtime = switch.runtime(&sid).await.unwrap();
    runtime.member_statuses.write().await.insert(
        "codex".into(),
        (MemberStatus::Thinking, Some(turn_id.to_owned())),
    );
    let detail = execute_mcp_tool(
        &switch,
        &sid,
        "codex",
        "skill_read",
        json!({"skill":"custom-audit"}),
    )
    .await
    .unwrap();
    runtime
        .member_statuses
        .write()
        .await
        .insert("codex".into(), (MemberStatus::Idle, None));
    assert_eq!(detail["skill"]["id"], "custom-audit");
    assert!(
        !switch
            .store
            .list_trajectory_events(turn_id)
            .unwrap()
            .iter()
            .any(|event| event.payload["skill_id"] == "custom-audit")
    );

    // The slash command routes to @claude and records the skill on that turn as well.
    http.post(format!("{base_url}/api/sessions/{sid}/messages"))
        .json(&json!({
            "content": "/meta-harness-docs @claude [MOCK:REPLY text=\"Skill preloaded ok\"]"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let list = switch.store.list_messages(&sid, None, 50).unwrap();
            if let Some(turn_id) = list
                .iter()
                .find(|m| m.sender_id == "claude" && m.content == "Skill preloaded ok")
                .and_then(|message| message.turn_id.as_deref())
            {
                assert!(
                    switch
                        .store
                        .list_trajectory_events(turn_id)
                        .unwrap()
                        .iter()
                        .any(|event| {
                            event.event_kind == mh_core::TrajectoryEventKind::Skill
                                && event.payload["skill_id"] == "meta-harness-docs"
                        })
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();

    http.post(format!("{base_url}/api/sessions/{sid}/messages"))
        .json(&json!({"content": "@codex [MOCK:MCP tool=\"chat_list_peers\" permission=\"required\" args={}]"}))
        .send().await.unwrap().error_for_status().unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let messages = switch.store.list_messages(&sid, None, 50).unwrap();
            assert!(
                !messages
                    .iter()
                    .any(|message| message.kind == MessageKind::PermissionCard)
            );
            if messages.iter().any(|message| {
                message.sender_id == "codex" && message.content.contains("MCP chat_list_peers ok")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();

    // 5. Disable custom skill -> MCP skill_read rejects it cleanly, then uninstall
    http.patch(format!("{base_url}/api/skills/custom-audit"))
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let err = execute_mcp_tool(
        &switch,
        &sid,
        "codex",
        "skill_read",
        json!({ "skill": "custom-audit" }),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, SwitchError::Validation(_)));

    let database = rusqlite::Connection::open(paths.db_path()).unwrap();
    database
        .execute_batch(
            "CREATE TRIGGER fixture_deny_skill_state_delete BEFORE DELETE ON skill_states
             WHEN OLD.state_key = 'custom-audit' BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
        )
        .unwrap();
    let uninstall = || http.delete(format!("{base_url}/api/skills/custom-audit"));
    let failed = uninstall().send().await.unwrap();
    assert_eq!(failed.status(), reqwest::StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!paths.skills_dir().join("custom-audit").exists());
    assert!(
        switch
            .store
            .get_skill_state("custom-audit")
            .unwrap()
            .is_some()
    );
    database
        .execute_batch("DROP TRIGGER fixture_deny_skill_state_delete;")
        .unwrap();
    uninstall()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        switch
            .store
            .get_skill_state("custom-audit")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        uninstall().send().await.unwrap().status(),
        reqwest::StatusCode::NOT_FOUND
    );

    switch.supervisor.shutdown_all().await;
    srv.abort();
}

#[tokio::test]
async fn remote_device_management_and_sign_in_cooldown() {
    use reqwest::{StatusCode, header};
    let tmp = tempfile::tempdir().unwrap();
    let (base, _, auth, server) =
        start_server_with_root(true, Some(tmp.path().to_path_buf())).await;
    let mut headers = header::HeaderMap::new();
    headers.insert(header::HOST, "workspace.example".parse().unwrap());
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap();
    let pair = || client.post(format!("{base}/api/auth/session"));
    let devices = format!("{base}/api/auth/devices");
    let mut cookies = Vec::new();
    for remember in [false, true] {
        let response = pair()
            .json(&json!({"token":auth.token, "remember":remember, "time_zone":"Europe/Paris"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        assert_eq!(cookie.contains("Max-Age="), remember);
        cookies.push(cookie.split(';').next().unwrap().to_owned());
    }
    let get_devices = |i: usize| client.get(&devices).header(header::COOKIE, &cookies[i]);
    let listed: Value = get_devices(0).send().await.unwrap().json().await.unwrap();
    let entries = listed["devices"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["current"], true);
    let other = &entries[1];
    assert_eq!(other["location"], "Europe/Paris (time zone)");
    assert!(other.get("token_hash").is_none());
    let revoke = format!("{devices}/{}", other["id"].as_str().unwrap());
    std::fs::write(tmp.path().join("fixture.html"), "<p>Fixture</p>").unwrap();
    let project: Value = client
        .post(format!("{base}/api/projects"))
        .header(header::COOKIE, &cookies[1])
        .json(&json!({"root_path":tmp.path()}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let project_id = project["project"]["id"].as_str().unwrap();
    let session: Value = client
        .post(format!("{base}/api/projects/{project_id}/sessions"))
        .header(header::COOKIE, &cookies[1])
        .json(&json!({"members":[],"isolation_mode":"shared_cwd"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = session["session"]["id"].as_str().unwrap();
    let file = client
        .head(format!(
            "{base}/api/sessions/{sid}/files/fixture.html?preview=true"
        ))
        .header(header::COOKIE, &cookies[1])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let preview = format!(
        "{base}/preview/{sid}/{}/fixture.html",
        file.headers()["x-meta-harness-preview"].to_str().unwrap()
    );
    client
        .get(&preview)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    client
        .delete(revoke)
        .header(header::COOKIE, &cookies[0])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        get_devices(1).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client.get(preview).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    for n in 1..=5 {
        let res = pair()
            .json(&json!({"token":"incorrect"}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            if n == 5 {
                StatusCode::TOO_MANY_REQUESTS
            } else {
                StatusCode::UNAUTHORIZED
            }
        );
    }
    let cooldown = pair()
        .json(&json!({"token":auth.token}))
        .send()
        .await
        .unwrap();
    assert_eq!(cooldown.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(cooldown.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(
        client
            .get(&devices)
            .bearer_auth(&auth.token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        client
            .post(format!("{base}/api/auth/passkey/login/start"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    get_devices(0)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn migrated_projects_obey_the_configured_remote_root() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("mounted");
    let previous = dir.path().join("previous");
    std::fs::create_dir(&allowed).unwrap();
    std::fs::create_dir(&previous).unwrap();
    let allowed = dunce::canonicalize(allowed).unwrap();
    let (base, switch, auth, server) = start_server_with_root(true, Some(allowed.clone())).await;
    let current = switch
        .store
        .upsert_project("Current", allowed.to_str().unwrap(), false)
        .unwrap();
    let old = switch
        .store
        .upsert_project("Old", previous.to_str().unwrap(), false)
        .unwrap();
    let http = reqwest::Client::new();
    let list: Value = http
        .get(format!("{base}/api/projects?include_hidden=true"))
        .bearer_auth(&auth.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["projects"].as_array().unwrap().len(), 1);
    assert_eq!(list["projects"][0]["id"], current.id);
    assert!(switch.project_directory(&old.root_path).is_err());
    assert_eq!(switch.store.get_project(&old.id).unwrap().name, "Old");
    server.abort();
}

#[tokio::test]
async fn trajectory_workspace_pages_and_subscribes_only_expanded_turns() {
    use futures_util::SinkExt;
    use mh_core::{TrajectoryEventKind, WsEvent};
    use tokio_tungstenite::{connect_async, tungstenite::Message};

    let (base, switch, server, _temp, _) = start_test_server_with_paths().await;
    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/sessions"))
        .json(&json!({"title":"Steps fixture","isolation_mode":"shared_cwd"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let start = || {
        switch
            .store
            .start_trajectory(mh_store::StartTrajectoryParams {
                request_id: switch
                    .store
                    .open_request(sid, "fixture-activity", mh_store::RequestBudget::new(6))
                    .unwrap()
                    .id,
                source: Default::default(),
                turn_id: None,
                session_id: sid.to_owned(),
                member_handle: "codex".to_owned(),
                adapter_id: "codex".to_owned(),
                model: None,
                effort: None,
                worktree_branch: None,
            })
            .unwrap()
    };
    let first = start();
    let second = start();
    let hidden = start();
    let steps = vec![
        (
            TrajectoryEventKind::Thought,
            json!({"text":"Internal step"})
        );
        500
    ];
    let persisted = switch
        .store
        .append_trajectory_events(&first.turn_id, &steps)
        .unwrap();

    let read_json = |url: String| async {
        reqwest::get(url)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let session = read_json(format!("{base}/api/sessions/{sid}?view=chat")).await;
    assert_eq!(session["session"]["id"], sid);
    assert!(!session.to_string().contains("Internal step"));
    let startup = read_json(format!("{base}/api/auth/status?view=workspace")).await;
    assert_eq!(startup["workspace"]["chat"]["session"]["id"], sid);
    assert!(!startup.to_string().contains("Internal step"));
    let list = read_json(format!("{base}/api/trajectories?session_id={sid}")).await;
    let summary = list["trajectories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["turn_id"] == first.turn_id)
        .unwrap();
    assert!(summary.get("events").is_none());
    assert!(
        summary["latest_activity"]["text"]
            .as_str()
            .is_some_and(|text| text.chars().count() <= 160)
    );

    let detail_url = format!("{base}/api/trajectories/{}", first.turn_id);
    let tail = read_json(detail_url.clone()).await;
    assert_eq!(tail["events"].as_array().unwrap().len(), 150);
    assert_eq!(tail["total_events"], 500);
    assert_eq!(tail["has_more"], true);
    let oldest = tail["oldest_id"].as_i64().unwrap();
    let before = read_json(format!("{detail_url}?before_id={oldest}&limit=2")).await;
    assert_eq!(before["events"][1]["id"], persisted[349].id);
    assert_eq!(before["events"].as_array().unwrap().len(), 2);
    let after = read_json(format!("{detail_url}?after_id={oldest}&limit=2")).await;
    assert_eq!(after["events"][0]["id"], persisted[351].id);
    assert_eq!(after["events"].as_array().unwrap().len(), 2);
    assert_eq!(after["total_events"], 500);
    let catch_up = read_json(format!(
        "{detail_url}?after_id={oldest}&limit=2&omit_total=true"
    ))
    .await;
    assert!(catch_up["total_events"].is_null());
    assert_eq!(after["events"], catch_up["events"]);
    assert_eq!(after["has_more"], catch_up["has_more"]);
    let invalid = http
        .get(format!("{detail_url}?before_id={oldest}&after_id={oldest}"))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), reqwest::StatusCode::BAD_REQUEST);
    let export = read_json(format!("{base}/api/sessions/{sid}/export")).await;
    let exported = export["trajectories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["turn"]["turn_id"] == first.turn_id)
        .unwrap();
    assert_eq!(exported["events"].as_array().unwrap().len(), 500);

    let ws_url = base.replacen("http://", "ws://", 1);
    let (mut socket, _) = connect_async(format!("{ws_url}/api/ws?session_id={sid}"))
        .await
        .unwrap();
    let send = |frame: Value| Message::text(frame.to_string());
    let apply = |turn_id: &str| {
        let mut event = persisted[499].clone();
        event.turn_id = turn_id.to_owned();
        switch
            .events_tx
            .send(WsEvent::TrajectoryEvent {
                session_id: sid.to_owned(),
                turn_id: turn_id.to_owned(),
                event,
            })
            .unwrap();
    };
    let counters = || {
        switch
            .events_tx
            .send(WsEvent::TrajectoryCounters {
                session_id: sid.to_owned(),
                turn_id: first.turn_id.clone(),
                tool_calls: 0,
                file_edits: 0,
                thoughts: 500,
                latest_activity: None,
            })
            .unwrap()
    };

    // The pong and counter frames are ordered barriers, so absence assertions need no sleep.
    socket.send(send(json!({"type":"ping"}))).await.unwrap();
    let event = next_test_ws_event(&mut socket).await;
    assert_eq!(event["type"], "pong");
    apply(&first.turn_id);
    counters();
    let event = next_test_ws_event(&mut socket).await;
    assert_eq!(event["type"], "trajectory.counters");

    socket.send(send(json!({"type":"subscribe_trajectory","turn_ids":[first.turn_id, second.turn_id],"request_id":9}))).await.unwrap();
    let event = next_test_ws_event(&mut socket).await;
    assert_eq!(
        event,
        json!({"type":"trajectory.subscription","request_id":9})
    );
    apply(&hidden.turn_id);
    apply(&first.turn_id);
    apply(&second.turn_id);
    for turn_id in [&first.turn_id, &second.turn_id] {
        let event = next_test_ws_event(&mut socket).await;
        assert_eq!(event["type"], "trajectory.event");
        assert_eq!(event["turn_id"].as_str(), Some(turn_id.as_str()));
    }

    socket
        .send(send(
            json!({"type":"subscribe_trajectory","turn_id":second.turn_id}),
        ))
        .await
        .unwrap();
    socket.send(send(json!({"type":"ping"}))).await.unwrap();
    let event = next_test_ws_event(&mut socket).await;
    assert_eq!(event["type"], "pong");
    apply(&first.turn_id);
    apply(&second.turn_id);
    let event = next_test_ws_event(&mut socket).await;
    assert_eq!(event["turn_id"], second.turn_id);
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn side_chat_uses_parent_checkout_and_reads_live_parent_activity() {
    let (base, engine, server, _temp, _) = start_test_server_with_paths().await;
    let client = reqwest::Client::new();
    let parent = successful_ssh_json(
        client
            .post(format!("{base}/api/sessions"))
            .json(&json!({"title":"Parent chat","orchestrator_member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let parent_id = parent["session"]["id"].as_str().unwrap();
    let child = successful_ssh_json(
        client
            .post(format!("{base}/api/sessions/{parent_id}/side-chats"))
            .json(&json!({"member":"codex"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let child_id = child["session"]["id"].as_str().unwrap();
    assert_eq!(child["session"]["side_chat_parent_id"], parent_id);
    assert!(child["session"]["integration_wt_path"].is_null());
    let parent_session = engine.store.get_session(parent_id).unwrap();
    let child_session = engine.store.get_session(child_id).unwrap();
    let workspace = engine.session_workspace(&parent_session).await.unwrap();
    assert_eq!(
        engine.session_workspace(&child_session).await.unwrap(),
        workspace
    );
    assert_eq!(engine.store.list_members(child_id).unwrap().len(), 1);
    assert!(
        engine
            .store
            .get_member(child_id, "codex")
            .unwrap()
            .access
            .read_only
    );
    let top_level = successful_ssh_json(
        client
            .get(format!("{base}/api/sessions"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(
        !top_level["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|session| session["id"] == child_id)
    );

    let attachment = mh_core::ChatAttachment {
        id: "att_parent_chat".into(),
        filename: "parent.txt".into(),
        mime_type: "text/plain".into(),
        bytes: b"abcde".to_vec(),
        text_excerpt: Some("abcde".into()),
    };
    let latest = engine
        .store
        .append_message_with_attachments(
            mh_store::NewMessageParams {
                id: None,
                session_id: parent_id.into(),
                chain_id: "side-parent".into(),
                parent_msg_id: None,
                sender_kind: mh_core::SenderKind::User,
                sender_id: "user".into(),
                recipients: Vec::new(),
                kind: mh_core::MessageKind::Text,
                content: "Added after the side chat opened".into(),
                turn_id: None,
                metadata: json!({}),
            },
            &[],
            &[(attachment, "digest".into())],
        )
        .unwrap();
    let trajectory = engine
        .store
        .start_trajectory(mh_store::StartTrajectoryParams {
            request_id: engine
                .store
                .open_request(parent_id, "side-parent", mh_store::RequestBudget::new(6))
                .unwrap()
                .id,
            source: Default::default(),
            turn_id: None,
            session_id: parent_id.into(),
            member_handle: "codex".into(),
            adapter_id: "codex".into(),
            model: None,
            effort: None,
            worktree_branch: None,
        })
        .unwrap();
    let listed = execute_mcp_tool(&engine, child_id, "codex", "chat_read_messages", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["messages"][0]["id"], latest.id);
    let listed = execute_mcp_tool(&engine, child_id, "codex", "trajectory_list", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["trajectories"][0]["turn_id"], trajectory.turn_id);
    let read = execute_mcp_tool(
        &engine,
        child_id,
        "codex",
        "trajectory_read",
        json!({"turn_id":trajectory.turn_id}),
    )
    .await
    .unwrap();
    assert_eq!(read["trajectory"]["session_id"], parent_id);
    assert!(
        execute_mcp_tool(&engine, child_id, "codex", "whiteboard_mutate", json!({}))
            .await
            .is_err()
    );
    assert!(
        execute_mcp_tool(&engine, child_id, "codex", "chat_send_message", json!({}))
            .await
            .is_err()
    );
    assert_eq!(
        client
            .post(format!("{base}/api/sessions/{child_id}/run-command"))
            .json(&json!({"command":"cd"}))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::CONFLICT
    );

    let (turn_id, _) = engine
        .execute_member_turn(
            child_id,
            "side-read-only",
            task_for(
                "codex",
                r#"[MOCK:WRITE path="denied-from-side.txt" content="outside scope"]"#,
            ),
            TurnPurpose::Normal,
        )
        .await
        .unwrap();
    assert!(!workspace.join("denied-from-side.txt").exists());
    let (_, reply) = engine.execute_member_turn(
        child_id,
        "side-parent-attachment",
        task_for("codex", r#"[MOCK:MCP tool="attachment_read" args={"attachment_id":"att_parent_chat","offset_bytes":1,"max_bytes":2}]"#),
        TurnPurpose::Normal,
    ).await.unwrap();
    assert!(reply.starts_with("MCP attachment_read ok: "), "{reply}");
    assert!(reply.contains("YmM="), "{reply}");
    assert_eq!(
        engine.store.get_trajectory(&turn_id).unwrap().session_id,
        child_id
    );
    let removed = successful_ssh_json(
        client
            .delete(format!("{base}/api/sessions/{child_id}"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(removed["deleted"], true);
    assert!(workspace.exists());
    assert!(engine.store.list_side_chats(parent_id).unwrap().is_empty());
    engine.supervisor.shutdown_all().await;
    server.abort();
}

#[tokio::test]
async fn whiteboard_rest_crud_conflict_restore_export_and_promote_fact() {
    use futures_util::SinkExt;
    use tokio_tungstenite::{connect_async, tungstenite::Message};

    let (base, switch, _auth, server) = start_test_server(false).await;
    let http = reqwest::Client::new();

    let temp = tempfile::tempdir().unwrap();
    let proj = switch
        .store
        .upsert_project("wb-srv", temp.path().to_str().unwrap(), false)
        .unwrap();
    let session = switch
        .store
        .create_session(mh_store::CreateSessionParams {
            id: None,
            project_id: Some(proj.id.clone()),
            title: "Server WB".into(),
            base_branch: None,
            base_commit_sha: None,
            integration_branch: None,
            integration_wt_path: None,
            isolation_mode: mh_core::IsolationMode::SharedCwd,
            orchestrator_member: None,
            confirm_before_dispatch: false,
            max_hops: 6,
            permission_policy: mh_core::PermissionPolicy::RequireApproval,
        })
        .unwrap();

    // Listing project whiteboards auto-initializes the default board
    let list_res: Value = http
        .get(format!("{base}/api/projects/{}/whiteboards", proj.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let list = list_res["whiteboards"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0]["is_default"].as_bool().unwrap());
    let session_list: Value = http
        .get(format!("{base}/api/sessions/{}/whiteboards", session.id))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session_list["whiteboards"], list_res["whiteboards"]);

    // Create a session-focused whiteboard
    let created: Value = http
        .post(format!("{base}/api/sessions/{}/whiteboards", session.id))
        .json(&json!({ "title": "Auth Design", "description": "Session auth flow", "set_active": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let board_id = created["whiteboard"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        switch
            .store
            .get_session(&session.id)
            .unwrap()
            .active_whiteboard_id
            .as_deref(),
        Some(board_id.as_str())
    );

    let ws_base = base.replacen("http://", "ws://", 1);
    let mut viewers = Vec::new();
    for _ in 0..2 {
        let (mut viewer, _) = connect_async(format!("{ws_base}/api/ws?session_id={}", session.id))
            .await
            .unwrap();
        viewer
            .send(Message::text(r#"{"type":"ping"}"#))
            .await
            .unwrap();
        assert_eq!(
            next_test_ws_event(&mut viewer).await,
            json!({"type":"pong"})
        );
        viewers.push(viewer);
    }

    // A session activity broadcast can reach both subscribed viewers before the mutation.
    switch.publish_session_activity(&session.id).await;

    // Mutate board
    let mutated: Value = http
        .post(format!("{base}/api/whiteboards/{board_id}/mutate"))
        .json(&json!({
            "expected_revision": 1,
            "ops": [
                { "op": "add_node", "id": "card_1", "kind": "note", "title": "Session Tokens", "body": "HttpOnly SameSite=Strict" },
                { "op": "add_node", "id": "card_2", "kind": "mermaid", "title": "Flow", "body": "flowchart LR\n  A-->B" },
                { "op": "add_edge", "from_node_id": "card_1", "to_node_id": "card_2", "label": "visualized by" }
            ]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mutated["whiteboard"]["revision"], 2);
    assert_eq!(mutated["whiteboard"]["node_count"], 2);
    for viewer in &mut viewers {
        let update = next_test_ws_event(viewer).await;
        assert_eq!(update["type"], "whiteboard.updated");
        assert_eq!(update["board"], mutated["whiteboard"]);
        assert_eq!(update["project_id"], proj.id);
    }

    // Stale expected_revision yields HTTP 409 Conflict
    let conflict = http
        .post(format!("{base}/api/whiteboards/{board_id}/mutate"))
        .json(&json!({
            "expected_revision": 1,
            "ops": [{ "op": "auto_arrange" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), reqwest::StatusCode::CONFLICT);

    // Export Markdown & JSON
    let md = http
        .get(format!(
            "{base}/api/whiteboards/{board_id}/export?format=markdown"
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(md.contains("# Auth Design"));
    assert!(md.contains("```mermaid"));

    let exported_json: Value = http
        .get(format!(
            "{base}/api/whiteboards/{board_id}/export?format=json"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(exported_json["id"], board_id);

    // Promote card to Project Fact
    let promoted: Value = http
        .post(format!(
            "{base}/api/whiteboards/{board_id}/nodes/card_1/promote-fact"
        ))
        .json(&json!({ "category": "security" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(promoted["fact"]["category"], "security");
    assert!(
        promoted["fact"]["summary"]
            .as_str()
            .unwrap()
            .contains("Session Tokens")
    );

    // List revisions and restore revision 1
    let revs: Value = http
        .get(format!("{base}/api/whiteboards/{board_id}/revisions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(revs["revisions"].as_array().unwrap().len(), 2);

    let restored: Value = http
        .post(format!("{base}/api/whiteboards/{board_id}/restore"))
        .json(&json!({ "revision": 1 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restored["whiteboard"]["revision"], 3);
    assert_eq!(restored["whiteboard"]["node_count"], 0);

    // Patch session active_whiteboard_id rejects unrelated Quick Session board
    let quick = switch
        .store
        .create_session(mh_store::CreateSessionParams {
            id: None,
            project_id: None,
            title: "Quick".into(),
            base_branch: None,
            base_commit_sha: None,
            integration_branch: None,
            integration_wt_path: None,
            isolation_mode: mh_core::IsolationMode::SharedCwd,
            orchestrator_member: None,
            confirm_before_dispatch: false,
            max_hops: 6,
            permission_policy: mh_core::PermissionPolicy::RequireApproval,
        })
        .unwrap();
    let bad_patch = http
        .patch(format!("{base}/api/sessions/{}", quick.id))
        .json(&json!({ "active_whiteboard_id": board_id }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_patch.status(), reqwest::StatusCode::BAD_REQUEST);

    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn project_files_browse_read_and_enforce_containment_without_sessions() {
    let (base, switch, server, temp, _) = start_test_server_with_paths().await;
    let outside = temp.path().join("secret.txt");
    std::fs::write(&outside, "top secret").unwrap();
    let proj_dir = temp.path().join("browse-proj");
    std::fs::create_dir_all(proj_dir.join("src")).unwrap();
    std::fs::write(proj_dir.join("README.md"), "# Bare Project\n").unwrap();
    std::fs::write(proj_dir.join("src/main.rs"), "fn main() {}\n").unwrap();

    let http = reqwest::Client::new();
    let created: Value = http
        .post(format!("{base}/api/projects"))
        .json(&json!({ "root_path": proj_dir.to_string_lossy(), "name": "Bare" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let project_id = created["project"]["id"].as_str().unwrap();

    let root_tree: Value = http
        .get(format!("{base}/api/projects/{project_id}/tree?path="))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<_> = root_tree["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["src", "README.md"]);

    let index: Value = http
        .get(format!(
            "{base}/api/projects/{project_id}/files-index?q=main"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(index["paths"], json!(["src/main.rs"]));

    let readme = http
        .get(format!(
            "{base}/api/projects/{project_id}/files/README.md?preview=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(readme.status(), reqwest::StatusCode::OK);
    assert_eq!(readme.text().await.unwrap(), "# Bare Project\n");

    let traversal = http
        .get(format!(
            "{base}/api/projects/{project_id}/files/%2e%2e%2Fsecret.txt?preview=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(traversal.status(), reqwest::StatusCode::NOT_FOUND);

    let bad_dir = http
        .get(format!("{base}/api/projects/{project_id}/tree?path=.."))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_dir.status(), reqwest::StatusCode::BAD_REQUEST);

    let ssh_proj = switch
        .store
        .upsert_ssh_project(
            "Remote",
            &temp.path().join("remote-vfs").to_string_lossy(),
            "user@example.test",
            "/repo",
        )
        .unwrap();
    let ssh_resp = http
        .get(format!("{base}/api/projects/{}/tree?path=", ssh_proj.id))
        .send()
        .await
        .unwrap();
    assert_eq!(ssh_resp.status(), reqwest::StatusCode::BAD_REQUEST);

    server.abort();
}
