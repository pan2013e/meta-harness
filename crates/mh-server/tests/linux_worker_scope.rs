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

#[tokio::test]
async fn restarted_member_can_stop_its_background_process_without_crossing_scopes() {
    // SAFETY: this queries only the kernel ABI and the test process's user ID.
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0,
            1,
        )
    };
    if abi < 6 || unsafe { libc::geteuid() } == 0 {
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
async fn worker_filesystem_policy_hides_app_state_and_sibling_profiles() {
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
        branch_refs_dir: None,
        branch_log_file: None,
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
}

#[tokio::test]
async fn a_profile_directly_under_tmp_preserves_temp_writes_and_private_paths() {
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
        branch_refs_dir: None,
        branch_log_file: None,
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
            branch_refs_dir: None,
            branch_log_file: None,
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
    let ref_path = scoped_git_branch(&integration.path).await.unwrap();
    let reflog = common.join("logs").join(&ref_path);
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
        branch_refs_dir: ref_path.parent().map(|path| common.join(path)),
        branch_log_file: Some(reflog.clone()),
    };
    let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
    let command = format!(
        "set -e; export LC_ALL=C; git status --short; touch generated; \
         git -c maintenance.auto=false -c gc.auto=0 -c user.name=Fixture \
             -c user.email=fixture@local commit --allow-empty -m check; \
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
    assert!(
        std::fs::read_to_string(reflog)
            .unwrap()
            .contains("commit: check")
    );
}
