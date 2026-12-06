use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use mh_acp::{AcpSupervisor, QuotaTracker};
use mh_core::{AdapterConfig, AppConfig, AppPaths, config::MemoryConfig};
use mh_server::{AppState, auth::AuthConfig, build_bridge_router, build_router};
use mh_store::Store;
use mh_switch::SwitchEngine;
use serde_json::json;
use tokio::{io::AsyncReadExt, net::TcpListener};

use super::FixtureResult;

pub(super) async fn serve() -> FixtureResult {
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
                        ..Default::default()
                    },
                )
            },
        )),
        memory: MemoryConfig {
            curation_mode: "deterministic".into(),
        },
        ..Default::default()
    };
    let store = Store::open(&paths.db_path())?;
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
    let listener = TcpListener::bind("127.0.0.1:0").await?;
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
