use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use mh_acp::{AcpSupervisor, QuotaTracker};
use mh_core::{
    AdapterConfig, AppConfig, AppPaths,
    config::{MemoryConfig, SwitchConfig},
};
use mh_server::{AppState, auth::AuthConfig, build_bridge_router, build_router};
use mh_store::Store;
use mh_switch::SwitchEngine;
use serde_json::json;
use tokio::{io::AsyncReadExt, net::TcpListener};

use super::FixtureResult;

// Playwright strips these too. A direct fixture launch must also discover the
// temporary repository before its first Git command.
const REPOSITORY_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_COMMON_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_QUARANTINE_PATH",
    "GIT_NAMESPACE",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_PREFIX",
    "GIT_IMPLICIT_WORK_TREE",
];

pub(super) async fn serve() -> FixtureResult {
    if REPOSITORY_ENV
        .iter()
        .any(|name| std::env::var_os(name).is_some())
    {
        let mut command = tokio::process::Command::new(std::env::current_exe()?);
        command.arg("browser-server").kill_on_drop(true);
        for name in REPOSITORY_ENV {
            command.env_remove(name);
        }
        mh_acp::prepare_isolated_command(&mut command);
        let mut child = command.spawn()?;
        let _tree = mh_acp::ProcessTreeGuard::attach(&child);
        let status = child.wait().await?;
        return if status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("Browser fixture exited with {status}")).into())
        };
    }

    let scratch = tempfile::tempdir()?;
    let root = dunce::canonicalize(scratch.path())?;
    let project = root.join("project");
    std::fs::create_dir(&project)?;
    std::fs::write(project.join("README.md"), "# Browser test project\n")?;
    std::fs::write(
        project.join("preview.html"),
        "<!doctype html><title>Preview</title><h1>Browser test preview</h1>",
    )?;
    mh_acp::worktree::init_git_repo(&project).await?;
    let history = root.join("codex-profile/sessions");
    std::fs::create_dir_all(&history)?;
    let native_id = "c584a897-4c09-481b-b6ba-087532bd4501";
    let native_time = "2026-12-08T10:00:00Z";
    std::fs::write(
        history.join(format!("rollout-{native_id}.jsonl")),
        [
            json!({"type":"session_meta","timestamp":native_time,"payload":{"id":native_id,"cwd":project}}),
            json!({"type":"event_msg","timestamp":native_time,"payload":{"type":"user_message","message":"Review the native fixture"}}),
            json!({"type":"response_item","timestamp":native_time,"payload":{"type":"reasoning","summary":[{"type":"summary_text","text":"Read the fixture"}]}}),
            json!({"type":"response_item","timestamp":native_time,"payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Native fixture history is ready."}]}}),
        ].iter().map(serde_json::Value::to_string).collect::<Vec<_>>().join("\n"),
    )?;

    let paths = AppPaths {
        config_dir: root.join("config"),
        data_dir: root.join("data"),
        workspaces_dir: root.join("workspaces"),
    };
    let executable = dunce::canonicalize(std::env::current_exe()?)?;
    let config = AppConfig {
        adapters: BTreeMap::from([("codex", "Codex"), ("claude", "Claude")].map(
            |(id, display_name)| {
                (
                    id.into(),
                    AdapterConfig {
                        display_name: display_name.into(),
                        enabled: true,
                        command: executable.to_string_lossy().into_owned(),
                        args: vec!["mock-agent".into()],
                        quota_provider: "manual".into(),
                        extra_env: BTreeMap::from([if id == "codex" {
                            (
                                "CODEX_HOME".into(),
                                root.join("codex-profile").to_string_lossy().into_owned(),
                            )
                        } else {
                            (
                                "CLAUDE_CONFIG_DIR".into(),
                                root.join("claude-profile").to_string_lossy().into_owned(),
                            )
                        }]),
                        ..Default::default()
                    },
                )
            },
        )),
        switch: SwitchConfig {
            background_work_timeout_secs: std::env::var("MH_TEST_BACKGROUND_WORK_TIMEOUT_SECS")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(1800),
            background_work_quiet_secs: std::env::var("MH_TEST_BACKGROUND_WORK_QUIET_SECS")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            ..Default::default()
        },
        memory: MemoryConfig {
            curation_mode: "deterministic".into(),
        },
        ..Default::default()
    };
    let store = Store::open(&paths.db_path())?;
    if std::env::var_os("MH_TEST_CONVERSATION_FIXTURES").is_some() {
        let now = chrono::Utc::now().timestamp_millis();
        store.enqueue_conversation_cleanup(
            "claude",
            "fixture-orphan-one",
            "orphan",
            "delete",
            now,
        )?;
        store.enqueue_conversation_cleanup(
            "claude",
            "fixture-orphan-two",
            "orphan",
            "delete",
            now,
        )?;
    }
    let engine = SwitchEngine::new_with_paths(
        config,
        store,
        AcpSupervisor::new(300),
        Arc::new(QuotaTracker::new()),
        executable,
        String::new(),
        mh_server::auth::generate_random_hex_token(),
        paths,
    );
    // Windows may assign a browser-blocked port from its ephemeral range.
    // https://fetch.spec.whatwg.org/#port-blocking
    let listener = loop {
        let candidate = TcpListener::bind("127.0.0.1:0").await?;
        let port = candidate.local_addr()?.port();
        if port >= 1024
            && !matches!(
                port,
                1719 | 1720 | 1723 | 2049 | 3659 | 4045 | 4190 | 5060 | 5061 | 6000 | 6566 | 6665
                    ..=6669 | 6679 | 6685 | 6689 | 6697 | 6900 | 10080
            )
        {
            break candidate;
        }
    };
    let address = listener.local_addr()?;
    let url = format!("http://{address}");
    engine
        .set_internal_mcp_url(format!("{url}/internal/mcp"))
        .await;
    let state = AppState {
        switch: Arc::clone(&engine),
        auth: AuthConfig::for_listener(address, false, None)?,
        harness_jobs: Default::default(),
        github: Default::default(),
        terminals: Default::default(),
    };
    let app = build_router(state.clone()).merge(build_bridge_router(state));
    println!("{}", json!({ "url": url, "projectPath": project }));

    // Playwright closes the stdin pipe on teardown, including when its worker exits.
    let mut stdin = tokio::io::stdin();
    let mut input = [0];
    let result = tokio::select! {
        result = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()) => result,
        _ = stdin.read(&mut input) => Ok(()),
    };
    engine.supervisor.shutdown_all().await;
    result?;
    Ok(())
}
