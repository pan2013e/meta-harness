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
