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
        writable_worktree: None,
        git_common_dir: None,
        allowed_profile_dir: Some(mine.clone()),
        data_dir: data.clone(),
        worktree_git_dir: None,
        branch_refs_dir: None,
        branch_logs_dir: None,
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
