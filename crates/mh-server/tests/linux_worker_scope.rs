#![cfg(target_os = "linux")]

use std::{path::Path, time::Duration};

use mh_acp::worker_scope::{ScopedIo, WorkerScope};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

#[path = "support/dependency_cache.rs"]
mod dependency_cache;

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
async fn launcher_startup_error_reaches_each_waiting_worker() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let launcher = fixture.path().join("startup-error.sh");
    std::fs::write(
        &launcher,
        "#!/bin/sh\nprintf '\\000Could not enter the worker signal scope: Permission denied (os error 13)'\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let scope = WorkerScope::start(&launcher).unwrap();
    let launch = || {
        scope.spawn(
            "/bin/true".as_ref(),
            Vec::new(),
            fixture.path().to_owned(),
            &[],
        )
    };
    let (first, second) = tokio::join!(launch(), launch());
    for result in [first, second] {
        let Err(error) = result else {
            panic!("Worker was launched after the scope reported a startup failure");
        };
        assert_eq!(
            error.to_string(),
            "Worker scope startup failed: Could not enter the worker signal scope: Permission denied (os error 13)"
        );
    }
}

#[tokio::test]
async fn packaged_development_tools_run_offline_in_a_worker_scope() {
    use mh_acp::FsIsolationPolicy;

    if std::env::var_os("MH_REQUIRE_WORKER_DEVELOPMENT").as_deref() != Some("1".as_ref()) {
        return;
    }
    assert!(
        linux_scope_available(),
        "MH_REQUIRE_WORKER_DEVELOPMENT=1 requires a non-root process and Landlock ABI 6 or later"
    );

    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let root = dunce::canonicalize(fixture.path()).unwrap();
    let checkout = root.join("checkout");
    let data = root.join("data");
    let cache = data.join("worker-caches/development-fixture");
    let protected = data.join("protected.txt");
    for path in [
        checkout.join("src"),
        checkout.join("npm-fixture"),
        cache.join("cargo"),
        cache.join("npm"),
    ] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(
        checkout.join("Cargo.toml"),
        "[package]\nname = \"mh-worker-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    std::fs::write(
        checkout.join("src/main.rs"),
        "fn main() {\n    println!(\"offline worker\");\n}\n",
    )
    .unwrap();
    std::fs::write(
        checkout.join("npm-fixture/package.json"),
        r#"{"name":"mh-worker-fixture","version":"1.0.0"}"#,
    )
    .unwrap();
    std::fs::write(&protected, b"untouched fixture").unwrap();
    let policy = FsIsolationPolicy {
        read_only_workspace: false,
        workspace_root: checkout.clone(),
        workspace_boundaries: vec![checkout.clone()],
        writable_worktree: Some(checkout.clone()),
        git_common_dir: None,
        harness_home: None,
        harness_scratch: None,
        allowed_profile_dir: None,
        ssh_config_dir: None,
        data_dir: data,
        worktree_git_dir: None,
        worker_git: None,
        github: None,
        tool_cache: Some(cache.clone()),
        shared_tool_cache: None,
    };
    let executable = Path::new(env!("CARGO_BIN_EXE_meta-harness"));
    // Reproduce a nested source snapshot inside the writable checkout, with
    // private Git variables inherited by the runner but not by its fixtures.
    let snapshot = checkout.join("target").join("nested-checkout-".repeat(7));
    std::fs::create_dir_all(snapshot.join("scripts")).unwrap();
    std::fs::create_dir_all(snapshot.join("target/debug")).unwrap();
    std::fs::write(snapshot.join(".gitignore"), "/target/\n/.sccache/\n").unwrap();
    for script in [
        "test-in-executor.sh",
        "probe-executor.py",
        "probe-browsers.mjs",
    ] {
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../scripts")
                .join(script),
            snapshot.join("scripts").join(script),
        )
        .unwrap();
    }
    std::fs::copy(executable, snapshot.join("target/debug/meta-harness")).unwrap();
    let scope = WorkerScope::start(executable).unwrap();
    let script = r#"
        test "$CARGO_HOME" = "$1/cargo"
        test "$npm_config_cache" = "$1/npm"
        export CARGO_TARGET_DIR="$PWD/target"
        cargo check --offline
        cargo fmt --check
        cargo clippy --offline -- -D warnings
        npm --offline --ignore-scripts pack ./npm-fixture
        npm --offline --ignore-scripts cache add ./mh-worker-fixture-1.0.0.tgz
        (
          cd "$3"
          git init -q
          git add .
          git -c user.name=Fixture -c user.email=fixture@example.invalid commit -qm "test: seed executor"
          export GIT_DIR="$PWD/.git" GIT_WORK_TREE="$PWD" GIT_INDEX_FILE="$PWD/.git/index"
          bash scripts/test-in-executor.sh --probe
        )
        node - "$2" <<'JS'
        const fs = require('node:fs');
        const assert = require('node:assert/strict');
        const protectedFile = process.argv[2];
        const denied = {code: /^(EACCES|EPERM|EXDEV)$/};
        fs.mkdirSync('rename-from');
        fs.writeFileSync('rename-from/output.txt', 'worker write\n');
        fs.renameSync('rename-from/output.txt', 'worker-output.txt');
        assert.throws(() => fs.readFileSync(protectedFile), denied);
        assert.throws(() => fs.renameSync('worker-output.txt', protectedFile), denied);
JS
    "#;
    let mut worker = scope
        .spawn_with_policy(
            "/bin/sh".as_ref(),
            vec![
                "-ec".into(),
                script.into(),
                "worker-development-smoke".into(),
                cache.to_str().unwrap().into(),
                protected.to_str().unwrap().into(),
                snapshot.to_str().unwrap().into(),
            ],
            checkout.clone(),
            &[],
            Some(&policy),
        )
        .await
        .expect("Required packaged development worker could not start with its Landlock policy");
    let mut stdout = String::new();
    let mut stderr = String::new();
    let (code, _, _) = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::try_join!(
            worker.child.wait(),
            worker.stdout.read_to_string(&mut stdout),
            worker.stderr.read_to_string(&mut stderr)
        )
    })
    .await
    .expect("Packaged development commands timed out")
    .expect("Could not collect packaged development worker results");
    assert_eq!(
        code, 0,
        "Packaged development commands failed in Landlock.\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(checkout.join("target").is_dir());
    for required in [
        "PASS nested worker",
        "PASS cache socket",
        "PASS executor HEAD",
    ] {
        assert!(stdout.contains(required), "{stdout}\n{stderr}");
    }
    println!("{stdout}");
    assert!(checkout.join("Cargo.lock").is_file());
    assert!(cache.join("npm/_cacache").is_dir());
    assert_eq!(
        std::fs::read(checkout.join("worker-output.txt")).unwrap(),
        b"worker write\n"
    );
    assert_eq!(std::fs::read(protected).unwrap(), b"untouched fixture");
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
        .worker_scope_for_member(&session.id, "mock", "mock", executable, None)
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
        .worker_scope_for_member(&session.id, "mock", "mock", executable, None)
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
async fn github_workers_have_read_only_auth_and_revoke_detached_processes() {
    use mh_acp::{
        AgentGitHubGrant, FsIsolationPolicy,
        worktree::{
            create_session_integration_worktree, init_git_repo, verify_managed_checkout,
            worker_git::WorkerGitStage,
        },
    };
    if !linux_scope_available() {
        return;
    }
    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let root = dunce::canonicalize(fixture.path()).unwrap();
    let workspace = root.join("workspace");
    let data = root.join("data");
    let profile = root.join("profile");
    let github = profile.join("gh");
    let cache = data.join("worker-caches/current");
    let sibling = data.join("worker-caches/sibling");
    for path in [&workspace, &github, &cache, &sibling] {
        std::fs::create_dir_all(path).unwrap();
    }
    for tool in ["cargo", "npm"] {
        std::fs::create_dir(cache.join(tool)).unwrap();
    }
    std::fs::write(github.join("hosts.yml"), b"fixture credential marker").unwrap();
    std::fs::write(sibling.join("private"), b"sibling cache").unwrap();
    let supervisor = mh_acp::AcpSupervisor::new(300);
    let executable = Path::new(env!("CARGO_BIN_EXE_meta-harness"));
    assert!(
        supervisor
            .worker_scope_for_member("a", "mock", "mock", executable, Some(1))
            .await
            .is_err()
    );
    supervisor.update_agent_github_generation(1).await;
    let authorized = supervisor
        .worker_scope_for_member("a", "mock", "mock", executable, Some(1))
        .await
        .unwrap();
    let unrelated = supervisor
        .worker_scope_for_member("b", "mock", "mock", executable, None)
        .await
        .unwrap();
    std::fs::write(workspace.join("tracked"), "fixture").unwrap();
    init_git_repo(&workspace).await.unwrap();
    let checkout = create_session_integration_worktree(&workspace, "retire-scope")
        .await
        .unwrap();
    let verified = verify_managed_checkout(&workspace, &checkout.path)
        .await
        .unwrap();
    let stage = WorkerGitStage::prepare(&verified, &data, "check-revoked", None)
        .await
        .unwrap();
    let retired_stage = WorkerGitStage::retained_location(&data, "check-revoked").unwrap();
    let policy = FsIsolationPolicy {
        read_only_workspace: false,
        workspace_root: workspace.clone(),
        workspace_boundaries: vec![],
        writable_worktree: Some(workspace.clone()),
        git_common_dir: None,
        harness_home: None,
        harness_scratch: None,
        allowed_profile_dir: Some(profile.clone()),
        ssh_config_dir: None,
        data_dir: data.clone(),
        worktree_git_dir: None,
        worker_git: Some(stage.launch_policy()),
        github: Some(AgentGitHubGrant {
            generation: 1,
            config: github.clone(),
        }),
        tool_cache: Some(cache.clone()),
        shared_tool_cache: None,
    };
    let mut child = authorized
        .spawn_with_policy(
            "/bin/sh".as_ref(),
            vec![
                "-ec".into(),
                concat!(
                    "test -z \"${GH_TOKEN-}${GH_ENTERPRISE_TOKEN-}\"; ",
                    "test \"$GIT_CONFIG_COUNT\" = 2; ",
                    "test \"$GH_CONFIG_DIR\" = \"$1\"; ",
                    "test \"$(cat \"$1/hosts.yml\")\" = 'fixture credential marker'; ",
                    "if echo forbidden >> \"$1/hosts.yml\"; then exit 1; fi; ",
                    "if cat \"$2/private\"; then exit 1; fi; ",
                    ": > \"$CARGO_HOME/lock\"; : > \"$npm_config_cache/lock\";",
                )
                .into(),
                "test".into(),
                github.display().to_string(),
                sibling.display().to_string(),
            ],
            workspace.clone(),
            &[
                ("GH_TOKEN".into(), "ambient fixture".into()),
                ("GH_ENTERPRISE_TOKEN".into(), "enterprise fixture".into()),
            ],
            Some(&policy),
        )
        .await
        .unwrap();
    assert_eq!(child.child.wait().await.unwrap(), 0);
    assert_eq!(
        std::fs::read(github.join("hosts.yml")).unwrap(),
        b"fixture credential marker"
    );
    assert!(cache.join("npm/lock").is_file());
    assert!(cache.join("cargo/lock").is_file());

    let (mut worker, pid) = start_background(&authorized).await;
    worker.child.stop();
    worker.child.wait().await.unwrap();
    assert!(alive(pid));
    let (_, unrelated_pid) = start_background(&unrelated).await;
    assert_eq!(
        supervisor.update_agent_github_generation(0).await,
        [("a".into(), "mock".into())]
    );
    supervisor.wait_for_agent_github_revocation().await;
    assert!(!supervisor.agent_github_revocation_pending().await);
    assert!(
        !retired_stage.exists(),
        "revocation finished before completed Git stages were removed"
    );
    wait_for_exit(pid).await;
    assert!(alive(unrelated_pid));
    assert!(
        supervisor
            .worker_scope_for_member("a", "mock", "mock", executable, Some(1))
            .await
            .is_err()
    );
    drop(unrelated);
    supervisor.shutdown_all().await;
    wait_for_exit(unrelated_pid).await;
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
        harness_home: None,
        harness_scratch: None,
        allowed_profile_dir: Some(mine.clone()),
        ssh_config_dir: None,
        data_dir: data.clone(),
        worktree_git_dir: None,
        worker_git: None,
        github: None,
        tool_cache: None,
        shared_tool_cache: None,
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
async fn shared_temporary_directories_allow_new_entries_and_reject_protected_children() {
    if !linux_scope_available() {
        return;
    }
    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let root = dunce::canonicalize(fixture.path()).unwrap();
    let workspace = root.join("projects/workspace");
    let sibling = root.join("projects/sibling");
    let paths = mh_core::AppPaths {
        config_dir: root.join("config"),
        data_dir: root.join("data"),
        workspaces_dir: root.join("workspaces"),
    };
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&sibling).unwrap();
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    std::fs::write(sibling.join("secret"), b"private").unwrap();
    std::fs::write(paths.data_dir.join("secret"), b"private").unwrap();
    let harness_home =
        mh_core::paths::managed_harness_directory(&paths.data_dir, "harness-homes", "claude")
            .unwrap();
    let policy = mh_acp::FsIsolationPolicy {
        read_only_workspace: true,
        workspace_root: workspace.clone(),
        workspace_boundaries: vec![root.join("projects")],
        writable_worktree: None,
        git_common_dir: None,
        allowed_profile_dir: None,
        harness_home: Some(harness_home.clone()),
        harness_scratch: None,
        ssh_config_dir: None,
        data_dir: paths.data_dir.clone(),
        worktree_git_dir: None,
        worker_git: None,
        github: None,
        tool_cache: None,
        shared_tool_cache: None,
    };
    let temp_profile = tempfile::tempdir_in("/tmp").unwrap();
    let mut overlapping = policy.clone();
    overlapping.allowed_profile_dir = Some(temp_profile.path().to_owned());
    let scope = WorkerScope::start(Path::new(env!("CARGO_BIN_EXE_meta-harness"))).unwrap();
    let launch = scope
        .spawn_with_policy(
            "/bin/true".as_ref(),
            vec![],
            workspace.clone(),
            &[],
            Some(&overlapping),
        )
        .await;
    let Err(error) = launch else {
        panic!("worker accepted a protected directory under /tmp")
    };
    assert!(
        error
            .to_string()
            .contains("overlaps shared temporary directory"),
        "{error}"
    );

    let mut worker = scope.spawn_with_policy(
        "/bin/sh".as_ref(),
        [
            "-ec",
            r#"one=$(mktemp /tmp/mh-worker.XXXXXX); two=$(mktemp /dev/shm/mh-worker.XXXXXX); rm "$one" "$two"; test "$HOME" = "$3"; test "$XDG_DATA_HOME" = "$HOME/.local/share"; mkdir -p "$XDG_CACHE_HOME"; echo ready > "$XDG_CACHE_HOME/check"; if cat "$1" || cat "$2"; then exit 1; fi"#,
            "fixture",
            &sibling.join("secret").to_string_lossy(),
            &paths.data_dir.join("secret").to_string_lossy(),
            &harness_home.to_string_lossy(),
        ].into_iter().map(str::to_owned).collect(),
        workspace, &[], Some(&policy),
    ).await.unwrap();
    let mut stderr = String::new();
    let (_, status) = tokio::try_join!(
        worker.stderr.read_to_string(&mut stderr),
        worker.child.wait()
    )
    .unwrap();
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(
        std::fs::read_to_string(harness_home.join(".cache/check")).unwrap(),
        "ready\n"
    );
    assert_eq!(stderr.matches("Permission denied").count(), 2);
}

#[tokio::test]
async fn remote_claude_catalog_can_create_its_first_temporary_directory() {
    if !linux_scope_available() {
        return;
    }
    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let paths = mh_core::AppPaths {
        config_dir: fixture.path().join("config"),
        data_dir: fixture.path().join("data"),
        workspaces_dir: fixture.path().join("workspaces"),
    };
    let scratch = paths.harness_scratch_dir("claude").unwrap();
    let mock = scratch.join("fixture");
    std::fs::copy(env!("CARGO_BIN_EXE_mh-test-fixture"), &mock).unwrap();
    let temp = std::path::PathBuf::from(format!("/tmp/mh-catalog-{}", uuid::Uuid::new_v4()));
    assert!(!temp.exists());
    let adapter = mh_core::AdapterConfig {
        enabled: true,
        command: mock.to_string_lossy().into_owned(),
        args: vec!["mock-agent".into()],
        quota_provider: "claude_local".into(),
        profile_dir: Some(fixture.path().join("claude-profile")),
        extra_env: [(
            "MH_TEST_REQUIRE_NEW_TEMP_DIR".into(),
            temp.to_string_lossy().into_owned(),
        )]
        .into(),
        ..Default::default()
    };
    let remote = mh_acp::supervisor::RemoteCatalogProbe {
        workspace_root: &paths.workspaces_dir,
        worker_executable: Path::new(env!("CARGO_BIN_EXE_meta-harness")),
    };
    let catalog = mh_acp::AcpSupervisor::new(300)
        .resolve_adapter_catalog("claude", &adapter, true, &paths, Some(remote))
        .await;
    assert!(temp.is_dir());
    std::fs::remove_dir(temp).unwrap();
    assert!(catalog.live_catalog);
    assert_eq!(catalog.models[0].value, "mock-fast");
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
            harness_home: None,
            harness_scratch: None,
            allowed_profile_dir: None,
            ssh_config_dir: transport.then(|| ssh.clone()),
            data_dir: root.join("data"),
            worktree_git_dir: None,
            worker_git: None,
            github: None,
            tool_cache: None,
            shared_tool_cache: None,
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

    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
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
        harness_home: None,
        harness_scratch: None,
        allowed_profile_dir: None,
        ssh_config_dir: None,
        data_dir: data.clone(),
        worktree_git_dir: Some(git_dir),
        worker_git: Some(stage.launch_policy()),
        github: None,
        tool_cache: None,
        shared_tool_cache: None,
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
    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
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
        harness_home: None,
        harness_scratch: None,
        allowed_profile_dir: None,
        ssh_config_dir: None,
        data_dir: data.clone(),
        worktree_git_dir: Some(git_dir),
        worker_git: Some(stage.launch_policy()),
        github: None,
        tool_cache: None,
        shared_tool_cache: None,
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
    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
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
        harness_home: None,
        harness_scratch: None,
        allowed_profile_dir: None,
        ssh_config_dir: None,
        data_dir: data.clone(),
        worktree_git_dir: Some(verified.git_dir().into()),
        worker_git: Some(stage.launch_policy()),
        github: None,
        tool_cache: None,
        shared_tool_cache: None,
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
    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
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
        harness_home: None,
        harness_scratch: None,
        allowed_profile_dir: None,
        ssh_config_dir: None,
        data_dir: fixture.path().join("data"),
        worktree_git_dir: None,
        worker_git: None,
        github: None,
        tool_cache: None,
        shared_tool_cache: None,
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

#[tokio::test]
async fn scoped_workers_inherit_only_allowlisted_environment_variables() {
    use mh_acp::FsIsolationPolicy;
    use std::os::unix::fs::PermissionsExt;

    if !linux_scope_available() {
        return;
    }
    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let root = dunce::canonicalize(fixture.path()).unwrap();
    let checkout = root.join("checkout");
    let data = root.join("data");
    let profile = data.join("profiles/claude");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::create_dir_all(&profile).unwrap();

    let wrapper = root.join("worker-scope-wrapper.sh");
    let executable = env!("CARGO_BIN_EXE_meta-harness");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexport PATH=\"${{PATH:-/usr/local/bin:/usr/bin:/bin}}\" HOME=\"${{HOME:-/tmp}}\" LANG=\"C.UTF-8\" MH_TEST_AMBIENT_SECRET=\"do-not-leak\"\nexec '{}' \"$@\"\n",
            executable.replace('\'', "'\\''")
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();

    let scope = WorkerScope::start(&wrapper).unwrap();
    let policy = FsIsolationPolicy {
        read_only_workspace: false,
        workspace_root: checkout.clone(),
        workspace_boundaries: vec![checkout.clone()],
        writable_worktree: Some(checkout.clone()),
        git_common_dir: None,
        harness_home: None,
        harness_scratch: None,
        allowed_profile_dir: Some(profile.clone()),
        ssh_config_dir: None,
        data_dir: data,
        worktree_git_dir: None,
        worker_git: None,
        github: None,
        tool_cache: None,
        shared_tool_cache: None,
    };
    let extra_env = vec![
        ("TZ".into(), "America/New_York".into()),
        ("HTTP_PROXY".into(), "socks5h://egress-proxy:7891".into()),
        (
            "CLAUDE_CONFIG_DIR".into(),
            profile.to_string_lossy().into_owned(),
        ),
    ];
    let mut worker = scope
        .spawn_with_policy(
            "/bin/sh".as_ref(),
            vec![
                "-ec".into(),
                "test -z \"${MH_TEST_AMBIENT_SECRET+x}\" && test -n \"$PATH\" && test -n \"$HOME\" && test \"$LANG\" = \"C.UTF-8\" && printf '%s|%s|%s' \"$TZ\" \"$HTTP_PROXY\" \"$CLAUDE_CONFIG_DIR\"".into(),
            ],
            checkout,
            &extra_env,
            Some(&policy),
        )
        .await
        .unwrap();
    let mut stdout = String::new();
    let mut stderr = String::new();
    let (code, _, _) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(
            worker.child.wait(),
            worker.stdout.read_to_string(&mut stdout),
            worker.stderr.read_to_string(&mut stderr),
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(code, 0, "stderr: {stderr}");
    assert_eq!(
        stdout,
        format!(
            "America/New_York|socks5h://egress-proxy:7891|{}",
            profile.display()
        )
    );
}

#[tokio::test]
async fn concurrent_cargo_fetches_share_objects_and_keep_login_private() {
    use mh_acp::{FsIsolationPolicy, SharedToolCache};
    use mh_core::dependency_cache::connect_cargo_cache;
    if !linux_scope_available() {
        return;
    }
    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let root = dunce::canonicalize(fixture.path()).unwrap();
    let data = root.join("data");
    let shared = data.join("worker-caches/shared/proj_fixture");
    let registry = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let registry_url = format!("sparse+http://{}/", registry.local_addr().unwrap());
    let registry_task = tokio::spawn(async move {
        async fn config() -> axum::Json<serde_json::Value> {
            axum::Json(serde_json::json!({
                "api": "http://127.0.0.1:9",
                "dl": "http://127.0.0.1:9/crates"
            }))
        }
        axum::serve(
            registry,
            axum::Router::new().route("/config.json", axum::routing::get(config)),
        )
        .await
        .unwrap();
    });
    let project = root.join("project");
    let package = project.join("package");
    for directory in [
        &shared.join("cargo/registry"),
        &shared.join("cargo/git"),
        &package.join("src"),
    ] {
        std::fs::create_dir_all(directory).unwrap();
    }
    std::fs::write(
        package.join("Cargo.toml"),
        "[package]\nname = \"shared-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    std::fs::write(package.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    async fn git(root: &Path, args: &[&str]) {
        let mut command = tokio::process::Command::new("git");
        command
            .current_dir(root)
            .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@local"])
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        mh_acp::prepare_isolated_command(&mut command);
        let child = command.spawn().unwrap();
        let _process = mh_acp::platform::ProcessTreeGuard::attach(&child);
        let output = child.wait_with_output().await.unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    git(&package, &["init", "-q"]).await;
    git(&package, &["add", "."]).await;
    git(&package, &["commit", "-qm", "Add fixture"]).await;
    let cargo = Path::new(env!("CARGO"));
    let cargo = dunce::canonicalize(cargo).unwrap();
    let toolchain = cargo.parent().unwrap().parent().unwrap();
    let mut workers = Vec::new();
    let executable = Path::new(env!("CARGO_BIN_EXE_meta-harness"));
    for name in ["first", "second"] {
        let checkout = project.join(name);
        let cache = data.join("worker-caches").join(name);
        let home = data.join("harness-homes").join(name);
        std::fs::create_dir_all(checkout.join("src")).unwrap();
        std::fs::create_dir_all(cache.join("cargo")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        connect_cargo_cache(&cache.join("cargo"), &shared.join("cargo")).unwrap();
        std::fs::write(checkout.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
        let package = reqwest::Url::from_file_path(&package).unwrap();
        std::fs::write(checkout.join("Cargo.toml"), format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nshared-fixture = {{ git = {package:?} }}\n",
            package = package.as_str()
        )).unwrap();
        let policy = FsIsolationPolicy {
            read_only_workspace: false,
            workspace_root: project.clone(),
            workspace_boundaries: vec![project.clone()],
            writable_worktree: Some(checkout.clone()),
            data_dir: data.clone(),
            git_common_dir: None,
            worktree_git_dir: None,
            allowed_profile_dir: (!toolchain.starts_with("/usr") && !toolchain.starts_with("/opt"))
                .then(|| toolchain.to_owned()),
            harness_home: Some(home),
            harness_scratch: None,
            ssh_config_dir: None,
            worker_git: None,
            github: None,
            tool_cache: Some(cache.clone()),
            shared_tool_cache: Some(SharedToolCache {
                root: shared.clone(),
                unverified: false,
                compiled: false,
            }),
        };
        let scope = WorkerScope::start(executable).unwrap();
        let script = r#"
            printf 'fixture-token\n' | "$1" login --registry fixture
            "$1" fetch
            "$1" fetch --locked --offline
            "$1" build --locked --offline
        "#;
        std::fs::write(
            cache.join("cargo/config.toml"),
            format!("[registries.fixture]\nindex = {registry_url:?}\n"),
        )
        .unwrap();
        let worker = scope
            .spawn_with_policy(
                "/bin/sh".as_ref(),
                vec![
                    "-ec".into(),
                    script.into(),
                    "fixture".into(),
                    cargo.to_str().unwrap().into(),
                ],
                checkout.clone(),
                &[(
                    "RUSTC".into(),
                    cargo.with_file_name("rustc").to_string_lossy().into_owned(),
                )],
                Some(&policy),
            )
            .await
            .unwrap();
        workers.push((scope, worker, cache, checkout));
    }
    for (_scope, mut worker, cache, checkout) in workers {
        let mut stderr = String::new();
        let (code, _) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::try_join!(
                worker.child.wait(),
                worker.stderr.read_to_string(&mut stderr)
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(code, 0, "{stderr}");
        assert!(checkout.join("Cargo.lock").is_file());
        assert!(checkout.join("target/debug").is_dir());
        assert!(
            std::fs::read_to_string(cache.join("cargo/credentials.toml"))
                .unwrap()
                .contains("fixture-token")
        );
    }
    assert_eq!(
        std::fs::read_dir(shared.join("cargo/git/db"))
            .unwrap()
            .count(),
        1
    );
    assert!(!shared.join("cargo/credentials.toml").exists());
    registry_task.abort();
}

#[tokio::test]
async fn shared_dependency_cache_is_writable_only_by_writable_workers() {
    use mh_acp::{FsIsolationPolicy, SharedToolCache};
    if !linux_scope_available() {
        return;
    }
    let fixture = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let root = dunce::canonicalize(fixture.path()).unwrap();
    let project = root.join("checkout");
    let data = root.join("data");
    let shared = data.join("worker-caches/shared/proj_fixture");
    let adjacent = data.join("worker-caches/shared/proj_other");
    for path in [
        &project,
        &shared.join("npm"),
        &shared.join("pip"),
        &shared.join("sccache"),
        &adjacent,
    ] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(project.join("package-lock.json"), "{}").unwrap();
    std::fs::write(adjacent.join("private"), "other project").unwrap();
    std::fs::write(shared.join("pip/unverified"), "other cache").unwrap();
    std::fs::write(shared.join("sccache/compiled"), "other cache").unwrap();
    let scope = WorkerScope::start(Path::new(env!("CARGO_BIN_EXE_meta-harness"))).unwrap();
    for read_only in [false, true] {
        let policy = FsIsolationPolicy {
            read_only_workspace: read_only,
            workspace_root: project.clone(),
            workspace_boundaries: vec![project.clone()],
            writable_worktree: (!read_only).then(|| project.clone()),
            data_dir: data.clone(),
            git_common_dir: None,
            worktree_git_dir: None,
            allowed_profile_dir: None,
            harness_home: None,
            harness_scratch: None,
            ssh_config_dir: None,
            worker_git: None,
            github: None,
            tool_cache: None,
            shared_tool_cache: Some(SharedToolCache {
                root: shared.clone(),
                unverified: false,
                compiled: false,
            }),
        };
        let script = r#"
            for protected in "$1" "$2" "$3"; do
                if cat "$protected"; then exit 1; fi
            done
            if [ "$4" = read ]; then
                test "$(cat "$npm_config_cache/download")" = data
                if (echo changed > "$npm_config_cache/download"); then exit 1; fi
            else
                echo data > "$npm_config_cache/download"
            fi
        "#;
        let mut worker = scope
            .spawn_with_policy(
                "/bin/sh".as_ref(),
                vec![
                    "-ec".into(),
                    script.into(),
                    "cache-worker".into(),
                    adjacent.join("private").to_string_lossy().into_owned(),
                    shared.join("pip/unverified").to_string_lossy().into_owned(),
                    shared
                        .join("sccache/compiled")
                        .to_string_lossy()
                        .into_owned(),
                    if read_only { "read" } else { "write" }.into(),
                ],
                project.clone(),
                &[],
                Some(&policy),
            )
            .await
            .unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), worker.child.wait())
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }
    assert_eq!(
        std::fs::read_to_string(shared.join("npm/download"))
            .unwrap()
            .trim(),
        "data"
    );
    let lock = mh_core::dependency_cache::open_shared_cache_lock(&data).unwrap();
    let pid_path = project.join("detached-cache-user");
    let mut worker = scope
        .spawn_with_policy(
            "/bin/sh".as_ref(),
            [
                "-ec",
                "setsid sh -c 'echo $$ > detached-cache-user; exec sleep 30' </dev/null >/dev/null 2>&1 &",
                "cache-worker",
            ]
                .map(String::from)
                .to_vec(),
            project.clone(),
            &[],
            Some(&FsIsolationPolicy {
                read_only_workspace: false,
                workspace_root: project.clone(),
                workspace_boundaries: vec![project.clone()],
                writable_worktree: Some(project.clone()),
                data_dir: data.clone(),
                git_common_dir: None,
                worktree_git_dir: None,
                allowed_profile_dir: None,
                harness_home: None,
                harness_scratch: None,
                ssh_config_dir: None,
                worker_git: None,
                github: None,
                tool_cache: None,
                shared_tool_cache: Some(SharedToolCache {
                    root: shared,
                    unverified: false,
                    compiled: false,
                }),
            }),
        )
        .await
        .unwrap();
    assert_eq!(worker.child.wait().await.unwrap(), 0);
    let detached = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(value) = std::fs::read_to_string(&pid_path)
                && let Ok(pid) = value.trim().parse::<u32>()
            {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        lock.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    let mut stop = launch(&scope, r#"kill "$1""#, Some(detached)).await;
    assert_eq!(stop.child.wait().await.unwrap(), 0);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("Cache lock could not be acquired: {error}"),
            }
        }
    })
    .await
    .unwrap();
    drop(scope);
}
