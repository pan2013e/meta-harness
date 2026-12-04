#![cfg(target_os = "linux")]

use std::{path::Path, time::Duration};

use mh_acp::worker_scope::{ScopedIo, WorkerScope};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

async fn launch(scope: &WorkerScope, script: &str, argument: Option<u32>) -> ScopedIo {
    let mut args = vec!["-c".into(), script.into(), "scope-test".into()];
    args.extend(argument.map(|pid| pid.to_string()));
    scope
        .spawn(
            "/bin/sh".as_ref(),
            args,
            std::env::temp_dir(),
            &[("LC_ALL".into(), "C".into())],
        )
        .await
        .unwrap()
}

async fn start_background(scope: &WorkerScope) -> (ScopedIo, u32) {
    let mut worker = launch(
        scope,
        "setsid /bin/sh -c 'echo $$; exec /bin/sleep 300' </dev/null 2>/dev/null & exec /bin/sleep 300",
        None,
    )
    .await;
    let mut output = String::new();
    tokio::time::timeout(
        Duration::from_secs(3),
        BufReader::new(&mut worker.stdout).read_line(&mut output),
    )
    .await
    .unwrap()
    .unwrap();
    (worker, output.trim().parse().unwrap())
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 checks this test fixture's process, without sending a signal.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

async fn wait_for_exit(pid: u32) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while alive(pid) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn assert_not_signalable(scope: &WorkerScope, pid: u32) {
    let mut check = launch(scope, "kill -0 \"$1\"", Some(pid)).await;
    assert_ne!(check.child.wait().await.unwrap(), 0);
    let mut stderr = String::new();
    check.stderr.read_to_string(&mut stderr).await.unwrap();
    assert!(stderr.contains("Operation not permitted"), "{stderr}");
}

fn linux_scope_available() -> bool {
    // SAFETY: this queries only the kernel ABI and the test process's user ID.
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0,
            1,
        )
    };
    // SAFETY: geteuid has no arguments and returns this test process's effective user ID.
    let effective_uid = unsafe { libc::geteuid() };
    abi >= 6 && effective_uid != 0
}

#[tokio::test]
async fn restarted_member_can_stop_its_background_process_without_crossing_scopes() {
    if !linux_scope_available() {
        return;
    }

    let executable = Path::new(env!("CARGO_BIN_EXE_meta-harness"));
    let member = WorkerScope::start(executable).unwrap();
    let sibling = WorkerScope::start(executable).unwrap();
    let (mut old, detached) = start_background(&member).await;
    old.child.stop();
    tokio::time::timeout(Duration::from_secs(3), old.child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(alive(detached));
    assert_not_signalable(&sibling, detached).await;
    assert_not_signalable(&member, std::process::id()).await;

    let mut resumed = launch(&member, "kill -TERM \"$1\"", Some(detached)).await;
    assert_eq!(resumed.child.wait().await.unwrap(), 0);
    wait_for_exit(detached).await;

    let (_, last) = start_background(&member).await;
    drop(member);
    wait_for_exit(last).await;
}

#[tokio::test]
async fn reaped_switch_runtime_reuses_the_live_detached_worker_scope() {
    use mh_core::{AppConfig, AppPaths, IsolationMode, PermissionPolicy};
    use mh_store::{CreateSessionParams, Store};
    use std::sync::Arc;

    if !linux_scope_available() {
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let supervisor = mh_acp::AcpSupervisor::new(300);
    let executable = Path::new(env!("CARGO_BIN_EXE_meta-harness"));
    let switch = mh_switch::SwitchEngine::new_with_paths(
        AppConfig::default(),
        Store::open_in_memory().unwrap(),
        Arc::clone(&supervisor),
        Arc::new(mh_acp::QuotaTracker::new()),
        executable.to_owned(),
        String::new(),
        "test".into(),
        AppPaths {
            config_dir: fixture.path().join("config"),
            data_dir: fixture.path().join("data"),
            workspaces_dir: fixture.path().join("workspaces"),
        },
    );
    let session = switch
        .store
        .create_session(CreateSessionParams {
            id: None,
            project_id: None,
            title: "Detached scope".into(),
            base_branch: None,
            base_commit_sha: None,
            integration_branch: None,
            integration_wt_path: None,
            isolation_mode: IsolationMode::SharedCwd,
            orchestrator_member: None,
            confirm_before_dispatch: false,
            max_hops: 6,
            permission_policy: PermissionPolicy::RequireApproval,
        })
        .unwrap();
    let runtime = switch.runtime(&session.id).await.unwrap();
    let member = supervisor
        .worker_scope_for_member(&session.id, "mock", "mock", executable)
        .await
        .unwrap();
    let (mut worker, detached) = start_background(&member).await;
    worker.child.stop();
    worker.child.wait().await.unwrap();
    drop(runtime);
    assert_eq!(switch.reap_idle_runtimes().await, 1);
    assert!(switch.get_runtime(&session.id).await.is_none());
    assert!(alive(detached));

    let _next = switch.runtime(&session.id).await.unwrap();
    let reused = supervisor
        .worker_scope_for_member(&session.id, "mock", "mock", executable)
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&member, &reused));
    let mut check = launch(&reused, "kill -0 \"$1\"", Some(detached)).await;
    assert_eq!(check.child.wait().await.unwrap(), 0);
    drop((member, reused));
    supervisor.shutdown_session(&session.id).await;
    wait_for_exit(detached).await;
}

#[tokio::test]
async fn worker_filesystem_policy_hides_app_state_and_sibling_profiles() {
    if !linux_scope_available() {
        return;
    }
    use mh_acp::FsIsolationPolicy;
    let home = dirs::home_dir().unwrap();
    let fixture = tempfile::tempdir_in(home).unwrap();
    let root = dunce::canonicalize(fixture.path()).unwrap();
    let workspace = root.join("workspace");
    let data = root.join("data");
    let profiles = root.join("profiles");
    let mine = profiles.join("mine");
    let sibling = profiles.join("sibling");
    for path in [&workspace, &data, &mine, &sibling] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(workspace.join("readme"), "visible").unwrap();
    std::fs::write(data.join("pairing-token"), "hidden").unwrap();
    std::fs::write(sibling.join("oauth"), "hidden").unwrap();
    let executable = Path::new(env!("CARGO_BIN_EXE_meta-harness"));
    let scope = WorkerScope::start(executable).unwrap();
    let policy = FsIsolationPolicy {
        read_only_workspace: true,
        workspace_root: workspace.clone(),
        workspace_boundaries: Vec::new(),
        writable_worktree: None,
        git_common_dir: None,
        allowed_profile_dir: Some(mine.clone()),
        ssh_config_dir: None,
        data_dir: data.clone(),
        worktree_git_dir: None,
        worker_git: None,
    };
    let mut worker = scope.spawn_with_policy(
        "/bin/sh".as_ref(),
        vec![
            "-c".into(),
            "set -e; cat readme; printf profile > \"$1\"; ! cat \"$2\"; ! cat \"$3\"; ! touch blocked".into(),
            "fixture".into(),
            mine.join("allowed").to_string_lossy().into_owned(),
            data.join("pairing-token").to_string_lossy().into_owned(),
            sibling.join("oauth").to_string_lossy().into_owned(),
        ],
        workspace.clone(),
        &[("LC_ALL".into(), "C".into())],
        Some(&policy),
    ).await.unwrap();
    let mut out = String::new();
    let mut err = String::new();
    let (_, _, status) = tokio::try_join!(
        worker.stdout.read_to_string(&mut out),
        worker.stderr.read_to_string(&mut err),
        worker.child.wait(),
    )
    .unwrap();
    assert_eq!(status, 0, "{err}");
    assert_eq!(out, "visible");
    for name in ["pairing-token", "oauth", "blocked"] {
        assert!(
            err.lines()
                .any(|line| line.contains(name) && line.contains("Permission denied")),
            "{err}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(mine.join("allowed")).unwrap(),
        "profile"
    );
    assert!(!workspace.join("blocked").exists());

    let selected_inside_scratch = data.join("tmp/profile");
    std::fs::create_dir_all(&selected_inside_scratch).unwrap();
    let snapshot = selected_inside_scratch.join("rollback");
    std::fs::write(&snapshot, "private").unwrap();
    let mut overlapping = policy;
    overlapping.allowed_profile_dir = Some(selected_inside_scratch);
    let mut worker = scope
        .spawn_with_policy(
            "/bin/sh".as_ref(),
            vec![
                "-c".into(),
                "if cat \"$1\" || printf forbidden >> \"$1\"; then exit 1; fi".into(),
                "fixture".into(),
                snapshot.to_string_lossy().into_owned(),
            ],
            workspace,
            &[],
            Some(&overlapping),
        )
        .await
        .unwrap();
    assert_eq!(worker.child.wait().await.unwrap(), 0);
    assert_eq!(std::fs::read(snapshot).unwrap(), b"private");
}

#[tokio::test]
async fn a_profile_directly_under_tmp_preserves_temp_writes_and_private_paths() {
    if !linux_scope_available() {
        return;
    }
    use mh_acp::FsIsolationPolicy;

    let fixture = tempfile::tempdir_in("/tmp").unwrap();
    let profile = tempfile::tempdir_in("/tmp").unwrap();
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let root = fixture.path().join("projects");
    let current = root.join("current");
    let sibling = root.join("sibling");
    let data = fixture.path().join("data");
    for dir in [&current, &sibling, &data] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for dir in [&current, &sibling, &data] {
        std::fs::write(dir.join("marker"), "fixture").unwrap();
    }

    let policy = FsIsolationPolicy {
        read_only_workspace: true,
        workspace_root: current.clone(),
        workspace_boundaries: vec![root],
        writable_worktree: None,
        git_common_dir: None,
        allowed_profile_dir: Some(profile.path().into()),
        ssh_config_dir: None,
        data_dir: data.clone(),
        worktree_git_dir: None,
        worker_git: None,
    };
    let executable = Path::new(env!("CARGO_BIN_EXE_meta-harness"));
    let scope = WorkerScope::start(executable).unwrap();
    let mut worker = scope.spawn_with_policy(
        "/bin/sh".as_ref(),
        vec![
            "-c".into(),
            "set -e; cat marker; touch \"$1\" \"$2\"; if cat \"$3\" || cat \"$4\"; then exit 1; fi".into(),
            "fixture".into(),
            profile.path().join("profile").to_string_lossy().into_owned(),
            scratch.path().join("temp").to_string_lossy().into_owned(),
            data.join("marker").to_string_lossy().into_owned(),
            sibling.join("marker").to_string_lossy().into_owned(),
        ],
        current,
        &[],
        Some(&policy),
    ).await.unwrap();
    let mut stdout = String::new();
    let mut stderr = String::new();
    let (_, _, status) = tokio::try_join!(
        worker.stdout.read_to_string(&mut stdout),
        worker.stderr.read_to_string(&mut stderr),
        worker.child.wait(),
    )
    .unwrap();
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(stdout, "fixture");
    assert!(profile.path().join("profile").is_file());
    assert!(scratch.path().join("temp").is_file());
    assert_eq!(stderr.matches("Permission denied").count(), 2);
}

#[tokio::test]
async fn ssh_transport_reads_its_config_without_granting_it_to_other_workers() {
    if !linux_scope_available() {
        return;
    }
    use mh_acp::FsIsolationPolicy;

    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let root = fixture.path();
    let workspace = root.join("workspace");
    let ssh = root.join(".ssh");
    let known_hosts = ssh.join("known_hosts");
    for dir in [&workspace, &ssh] {
        std::fs::create_dir(dir).unwrap();
    }
    std::fs::write(&known_hosts, "test host").unwrap();
    let executable = Path::new(env!("CARGO_BIN_EXE_meta-harness"));
    let scope = WorkerScope::start(executable).unwrap();
    for transport in [false, true] {
        let policy = FsIsolationPolicy {
            read_only_workspace: true,
            workspace_root: workspace.clone(),
            workspace_boundaries: vec![root.to_path_buf()],
            writable_worktree: None,
            git_common_dir: None,
            allowed_profile_dir: None,
            ssh_config_dir: transport.then(|| ssh.clone()),
            data_dir: root.join("data"),
            worktree_git_dir: None,
            worker_git: None,
        };
        let script = if transport {
            "set -e; cat \"$1\"; if printf forbidden >> \"$1\"; then exit 1; fi"
        } else {
            "if cat \"$1\"; then exit 1; fi"
        };
        let mut worker = scope
            .spawn_with_policy(
                "/bin/sh".as_ref(),
                vec![
                    "-c".into(),
                    script.into(),
                    "fixture".into(),
                    known_hosts.to_string_lossy().into_owned(),
                ],
                workspace.clone(),
                &[("LC_ALL".into(), "C".into())],
                Some(&policy),
            )
            .await
            .unwrap();
        let mut stdout = String::new();
        let mut stderr = String::new();
        let (_, _, status) = tokio::try_join!(
            worker.stdout.read_to_string(&mut stdout),
            worker.stderr.read_to_string(&mut stderr),
            worker.child.wait(),
        )
        .unwrap();
        assert_eq!(status, 0, "{stderr}");
        assert_eq!(stdout, if transport { "test host" } else { "" });
        assert!(stderr.contains("Permission denied"), "{stderr}");
    }
    assert_eq!(std::fs::read(&known_hosts).unwrap(), b"test host");
}

#[tokio::test]
async fn post_merge_check_can_use_integration_git_and_cannot_read_private_state() {
    if !linux_scope_available() {
        return;
    }
    use mh_acp::{FsIsolationPolicy, run_post_merge_check, worktree::*};

    let fixture = tempfile::tempdir_in("/tmp").unwrap();
    let projects = fixture.path().join("projects");
    let project = projects.join("current");
    let sibling = projects.join("sibling");
    let data = fixture.path().join("data");
    for dir in [&project, &sibling, &data] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("marker"), "fixture").unwrap();
    }
    init_git_repo(&project).await.unwrap();
    let integration = create_session_integration_worktree(&project, "s_current")
        .await
        .unwrap();
    let another = create_session_integration_worktree(&project, "s_other")
        .await
        .unwrap();
    let (common, git_dir) = scoped_git_directories(&integration.path).await.unwrap();
    isolate_worker_git_branch(&integration.path, "s_current")
        .await
        .unwrap();
    let verified = verify_managed_checkout(&project, &integration.path)
        .await
        .unwrap();
    let stage = worker_git::WorkerGitStage::prepare(&verified, &data, "check-post-merge", None)
        .await
        .unwrap();
    let original_head = get_head_sha(&integration.path).await.unwrap();
    let other_ref = common.join("refs/heads").join(&another.branch);
    let other_log = common.join("logs/refs/heads").join(&another.branch);
    let policy = FsIsolationPolicy {
        read_only_workspace: false,
        workspace_root: integration.path.clone(),
        workspace_boundaries: vec![projects],
        writable_worktree: Some(integration.path.clone()),
        git_common_dir: Some(common.clone()),
        allowed_profile_dir: None,
        ssh_config_dir: None,
        data_dir: data.clone(),
        worktree_git_dir: Some(git_dir),
        worker_git: Some(stage.launch_policy()),
    };
    let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
    let command = format!(
        "set -e; export LC_ALL=C; git status --short; touch generated; \
         printf check-edit > marker; git add marker; \
         git -c maintenance.auto=false -c gc.auto=0 -c user.name=Fixture \
             -c user.email=fixture@local commit -m check; \
         if cat {} || cat {}; then exit 1; fi; \
         if printf forbidden >> {} || printf forbidden >> {}; then exit 2; fi",
        quote(&sibling.join("marker")),
        quote(&data.join("marker")),
        quote(&other_ref),
        quote(&other_log),
    );
    let (code, output) = run_post_merge_check(
        &integration.path,
        &command,
        Some((Path::new(env!("CARGO_BIN_EXE_meta-harness")), &policy)),
    )
    .await
    .unwrap();
    assert_eq!(code, 0, "{output}");
    for path in [
        sibling.join("marker"),
        data.join("marker"),
        other_ref,
        other_log,
    ] {
        assert!(
            output
                .lines()
                .any(|line| line.contains(path.to_str().unwrap())
                    && line.contains("Permission denied")),
            "{output}"
        );
    }
    assert!(integration.path.join("generated").is_file());
    assert_eq!(
        get_head_sha(&integration.path).await.as_deref(),
        Some(original_head.as_str())
    );
    assert!(
        output.contains("commit") || output.contains("] check"),
        "{output}"
    );
}

#[tokio::test]
async fn executor_can_commit_but_cannot_update_peer_refs_or_delete_shared_objects() {
    use mh_acp::{FsIsolationPolicy, run_post_merge_check, worktree::*};

    if !linux_scope_available() {
        return;
    }
    let fixture = tempfile::tempdir_in("/tmp").unwrap();
    let root = fixture.path().join("project");
    let marker = root.join("tracked.txt");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(&marker, "primary").unwrap();
    init_git_repo(&root).await.unwrap();
    let integration = create_session_integration_worktree(&root, "s_group")
        .await
        .unwrap();
    let executor = ensure_member_worktree(&root, "s_group", &integration.branch, "first")
        .await
        .unwrap();
    let peer = ensure_member_worktree(&root, "s_group", &integration.branch, "second")
        .await
        .unwrap();
    isolate_worker_git_branch(&executor.path, "s_group")
        .await
        .unwrap();
    let integration_ref = isolate_worker_git_branch(&integration.path, "s_group")
        .await
        .unwrap();
    let peer_ref = isolate_worker_git_branch(&peer.path, "s_group")
        .await
        .unwrap();
    let (common, git_dir) = scoped_git_directories(&executor.path).await.unwrap();
    let verified = verify_managed_checkout(&root, &executor.path)
        .await
        .unwrap();
    let data = fixture.path().join("data");
    let original_head = get_head_sha(&executor.path).await.unwrap();
    let integration_target = common.join(integration_ref);
    let peer_target = common.join(peer_ref);
    std::fs::write(integration.path.join("tracked.txt"), "integration").unwrap();
    for args in [
        vec!["add", "tracked.txt"],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@local",
            "commit",
            "-m",
            "integration",
        ],
    ] {
        let output = std::process::Command::new("git")
            .current_dir(&integration.path)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let previous_integration = std::fs::read(&integration_target).unwrap();
    let previous_peer = std::fs::read(&peer_target).unwrap();
    let stage = worker_git::WorkerGitStage::prepare(&verified, &data, "turn-executor", None)
        .await
        .unwrap();
    let object_id = std::process::Command::new("git")
        .current_dir(&root)
        .args(["rev-parse", "HEAD:tracked.txt"])
        .output()
        .unwrap();
    assert!(object_id.status.success());
    let object_id = String::from_utf8(object_id.stdout).unwrap();
    let (prefix, name) = object_id.trim().split_at(2);
    let objects = common.join("objects");
    let loose = objects.join(prefix).join(name);
    let original_object = std::fs::read(&loose).unwrap();
    let writable_object = objects.join("pack/fixture-writable");
    std::fs::write(&writable_object, "retained").unwrap();
    assert!(
        std::fs::OpenOptions::new()
            .write(true)
            .open(&writable_object)
            .is_ok()
    );
    let empty_dir = objects.join("fixture-empty");
    std::fs::create_dir(&empty_dir).unwrap();
    let policy = FsIsolationPolicy {
        read_only_workspace: false,
        workspace_root: root.clone(),
        workspace_boundaries: vec![fixture.path().to_owned()],
        writable_worktree: Some(executor.path.clone()),
        git_common_dir: Some(common.clone()),
        allowed_profile_dir: None,
        ssh_config_dir: None,
        data_dir: data.clone(),
        worktree_git_dir: Some(git_dir),
        worker_git: Some(stage.launch_policy()),
    };
    let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
    let command = format!(
        "set -e; export LC_ALL=C; printf executor > tracked.txt; git add tracked.txt; \
         git -c maintenance.auto=false -c gc.auto=0 -c user.name=Fixture \
             -c user.email=fixture@local commit -m executor; \
         if printf forbidden >> {} || printf forbidden >> {} || \
             env -u GIT_COMMON_DIR git --git-dir={} update-ref refs/heads/{} HEAD || \
             env -u GIT_COMMON_DIR git --git-dir={} update-ref refs/heads/{} HEAD; then exit 1; fi; \
         if printf forbidden >> {} || : > {} || rm -- {} || rmdir -- {}; then exit 2; fi; \
         if git -c user.name=Fixture -c user.email=fixture@local merge --no-edit {}; then exit 3; fi; \
         git rev-parse --verify MERGE_HEAD; printf resolved > tracked.txt; git add tracked.txt; \
         git -c maintenance.auto=false -c gc.auto=0 -c user.name=Fixture \
             -c user.email=fixture@local commit -m resolved; \
         git gc --quiet; printf staged > staged.txt; git add staged.txt; \
         git config core.hooksPath .",
        quote(&integration_target),
        quote(&peer_target),
        quote(&common),
        integration.branch,
        quote(&common),
        peer.branch,
        quote(&writable_object),
        quote(&writable_object),
        quote(&loose),
        quote(&empty_dir),
        integration.branch,
    );
    let (code, output) = run_post_merge_check(
        &executor.path,
        &command,
        Some((Path::new(env!("CARGO_BIN_EXE_meta-harness")), &policy)),
    )
    .await
    .unwrap();
    assert_eq!(code, 0, "{output}");
    assert_eq!(
        std::fs::read(integration_target).unwrap(),
        previous_integration
    );
    assert_eq!(std::fs::read(peer_target).unwrap(), previous_peer);
    assert_eq!(std::fs::read(loose).unwrap(), original_object);
    assert_eq!(std::fs::read(writable_object).unwrap(), b"retained");
    assert!(empty_dir.is_dir());
    assert_eq!(
        get_head_sha(&executor.path).await.as_deref(),
        Some(original_head.as_str())
    );
    let sealed = stage.seal().await.unwrap();
    let (late_code, late_output) = run_post_merge_check(
        &executor.path,
        "set -e; printf late > staged.txt; git add staged.txt; git -c user.name=Other -c user.email=other@local commit -m late",
        Some((Path::new(env!("CARGO_BIN_EXE_meta-harness")), &policy)),
    ).await.unwrap();
    assert_eq!(late_code, 0, "{late_output}");
    let prepared = sealed.prepare_publication(&verified).await.unwrap();
    let accepted = prepared.candidate().to_owned();
    assert_ne!(original_head, accepted);
    prepared.publish(&verified).await.unwrap();
    assert_eq!(
        get_head_sha(&executor.path).await.as_deref(),
        Some(accepted.as_str())
    );
    let staged = std::process::Command::new("git")
        .current_dir(&executor.path)
        .args(["show", ":staged.txt"])
        .output()
        .unwrap();
    assert!(staged.status.success());
    assert_eq!(staged.stdout, b"staged");
    assert_eq!(
        std::fs::read(executor.path.join("tracked.txt")).unwrap(),
        b"resolved"
    );
    let alias = std::process::Command::new("git")
        .current_dir(&root)
        .args(["rev-parse", &executor.branch])
        .output()
        .unwrap();
    assert!(alias.status.success());
    assert_eq!(
        get_head_sha(&executor.path).await.as_deref(),
        Some(String::from_utf8_lossy(&alias.stdout).trim())
    );
}

#[tokio::test]
async fn private_git_stage_retains_aborted_work_and_rejects_invalid_or_stale_publication() {
    use mh_acp::{FsIsolationPolicy, run_post_merge_check, worktree::*};

    if !linux_scope_available() {
        return;
    }
    let fixture = tempfile::tempdir_in("/tmp").unwrap();
    let root = fixture.path().join("project");
    let data = fixture.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("file"), "baseline").unwrap();
    init_git_repo(&root).await.unwrap();
    let checkout = create_session_integration_worktree(&root, "retained")
        .await
        .unwrap();
    isolate_worker_git_branch(&checkout.path, "retained")
        .await
        .unwrap();
    let verified = verify_managed_checkout(&root, &checkout.path)
        .await
        .unwrap();

    let pack_paths = || {
        std::fs::read_dir(verified.common_dir().join("objects/pack"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let initial_packs = pack_paths();
    let idle = worker_git::WorkerGitStage::prepare(&verified, &data, "idle", None)
        .await
        .unwrap();
    idle.seal()
        .await
        .unwrap()
        .prepare_publication(&verified)
        .await
        .unwrap()
        .publish(&verified)
        .await
        .unwrap();
    assert_eq!(pack_paths(), initial_packs);

    let policy = |stage: &worker_git::WorkerGitStage| FsIsolationPolicy {
        read_only_workspace: false,
        workspace_root: root.clone(),
        workspace_boundaries: vec![fixture.path().to_owned()],
        writable_worktree: Some(checkout.path.clone()),
        git_common_dir: Some(verified.common_dir().into()),
        allowed_profile_dir: None,
        ssh_config_dir: None,
        data_dir: data.clone(),
        worktree_git_dir: Some(verified.git_dir().into()),
        worker_git: Some(stage.launch_policy()),
    };
    let run = |stage, command| {
        let policy = policy(stage);
        let cwd = &checkout.path;
        async move {
            let (code, output) = run_post_merge_check(
                cwd,
                command,
                Some((Path::new(env!("CARGO_BIN_EXE_meta-harness")), &policy)),
            )
            .await
            .unwrap();
            assert_eq!(code, 0, "{output}");
        }
    };
    let source = worker_git::WorkerGitStage::prepare(&verified, &data, "aborted", None)
        .await
        .unwrap();
    run(&source, "set -e; printf source > file; git add file; git -c user.name=Fixture -c user.email=fixture@local commit -m source").await;
    assert_eq!(
        get_head_sha(&checkout.path).await.as_deref(),
        Some(verified.head())
    );
    assert!(worker_git::has_pending_stage(&verified, &data).unwrap());
    let resumed = worker_git::WorkerGitStage::prepare(&verified, &data, "resumed", Some("aborted"))
        .await
        .unwrap();
    let publication = resumed
        .seal()
        .await
        .unwrap()
        .prepare_publication(&verified)
        .await
        .unwrap();
    let candidate = publication.candidate().to_owned();
    publication.publish(&verified).await.unwrap();
    assert_eq!(
        get_head_sha(&checkout.path).await.as_deref(),
        Some(candidate.as_str())
    );
    assert!(!worker_git::has_pending_stage(&verified, &data).unwrap());

    let current = verify_managed_checkout(&root, &checkout.path)
        .await
        .unwrap();
    let corrupt = worker_git::WorkerGitStage::prepare(&current, &data, "corrupt", None)
        .await
        .unwrap();
    run(&corrupt, "set -e; reference=$(git symbolic-ref HEAD); mkdir -p \"$GIT_OBJECT_DIRECTORY/aa\"; printf invalid > \"$GIT_OBJECT_DIRECTORY/aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"; printf '%040d\\n' 0 | tr 0 a > \"$GIT_DIR/$reference\"").await;
    assert!(corrupt.seal().await.is_err());
    assert_eq!(
        get_head_sha(&checkout.path).await.as_deref(),
        Some(candidate.as_str())
    );
    assert!(
        worker_git::WorkerGitStage::retained_location(&data, "corrupt")
            .unwrap()
            .is_dir()
    );

    let stale = worker_git::WorkerGitStage::prepare(&current, &data, "stale", None)
        .await
        .unwrap();
    let publication = stale
        .seal()
        .await
        .unwrap()
        .prepare_publication(&current)
        .await
        .unwrap();
    let advance = std::process::Command::new("git")
        .current_dir(&checkout.path)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@local",
            "commit",
            "--allow-empty",
            "-m",
            "other",
        ])
        .output()
        .unwrap();
    assert!(
        advance.status.success(),
        "{}",
        String::from_utf8_lossy(&advance.stderr)
    );
    let new_head = get_head_sha(&checkout.path).await.unwrap();
    assert!(publication.publish(&current).await.is_err());
    assert_eq!(
        get_head_sha(&checkout.path).await.as_deref(),
        Some(new_head.as_str())
    );
}

#[tokio::test]
async fn a_shared_checkout_grants_no_native_writes_inside_dot_git() {
    use mh_acp::{FsIsolationPolicy, run_post_merge_check};

    if !linux_scope_available() {
        return;
    }
    let fixture = tempfile::tempdir_in("/tmp").unwrap();
    let root = fixture.path().join("shared");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("existing"), "old").unwrap();
    mh_acp::init_git_repo(&root).await.unwrap();
    let config = root.join(".git/config");
    let original = std::fs::read(&config).unwrap();
    let policy = FsIsolationPolicy {
        read_only_workspace: false,
        workspace_root: root.clone(),
        workspace_boundaries: Vec::new(),
        writable_worktree: Some(root.clone()),
        git_common_dir: None,
        allowed_profile_dir: None,
        ssh_config_dir: None,
        data_dir: fixture.path().join("data"),
        worktree_git_dir: None,
        worker_git: None,
    };
    let (code, output) = run_post_merge_check(
        &root,
        "set -e; printf updated > existing; printf created > src/new; if printf forbidden >> .git/config; then exit 1; fi",
        Some((Path::new(env!("CARGO_BIN_EXE_meta-harness")), &policy)),
    ).await.unwrap();
    assert_eq!(code, 0, "{output}");
    assert_eq!(std::fs::read(root.join("existing")).unwrap(), b"updated");
    assert_eq!(std::fs::read(root.join("src/new")).unwrap(), b"created");
    assert_eq!(std::fs::read(config).unwrap(), original);
}
