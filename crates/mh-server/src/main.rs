#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use clap::{Parser, Subcommand};
use tokio::net::TcpListener;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::{
    Layer,
    filter::{FilterExt, filter_fn},
    layer::SubscriberExt,
    util::SubscriberInitExt,
};

use mh_acp::{AcpSupervisor, QuotaTracker, open_url_in_browser};
use mh_core::{AppConfig, AppPaths};
use mh_server::auth::{AuthConfig, generate_random_hex_token, load_or_save_pairing_token};
use mh_server::mcp_bridge::run_mcp_bridge;
use mh_server::{AppState, build_bridge_router, build_router, diagnostics};
use mh_store::Store;
use mh_switch::SwitchEngine;
use tokio::sync::oneshot;

mod privilege;
mod retired_storage;
#[cfg(any(windows, target_os = "macos"))]
mod tray;

#[derive(Debug, Parser)]
#[command(
    name = "meta-harness",
    version,
    about = "Meta-Harness ACP Group Chat & Network Switch"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    #[arg(long, global = true)]
    bind: Option<String>,
    #[arg(long, global = true)]
    no_open: bool,
    #[arg(long, global = true)]
    auth_token: Option<String>,
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// Stop the backend if its resident memory exceeds this many MiB.
    #[arg(long, global = true)]
    max_backend_memory_mib: Option<NonZeroU32>,
    /// Server-side outbound proxy URL for Meta-Harness and its harnesses.
    #[arg(long, global = true)]
    proxy: Option<String>,
    /// PEM certificate chain for HTTPS. Required when listening on a LAN address.
    #[arg(long, global = true, requires = "tls_key")]
    tls_cert: Option<PathBuf>,
    /// PEM private key for the HTTPS certificate.
    #[arg(long, global = true, requires = "tls_cert")]
    tls_key: Option<PathBuf>,
    /// Run the server without a system tray icon.
    #[arg(long, global = true)]
    no_tray: bool,
    #[arg(long, global = true, hide = true)]
    desktop_child: bool,
}

#[derive(Debug, Subcommand)]
enum Commands {
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    WorkerScope,
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    PtyChild {
        #[arg(long)]
        guard_signals: bool,
        parent_pid: u32,
        #[arg(last = true, required = true)]
        arguments: Vec<std::ffi::OsString>,
    },
    /// Check the Docker kernel and test Landlock signal scoping.
    ContainerPreflight,
    /// Start the workspace server (the default when no subcommand is given).
    Serve,
    /// Issue a single-use, ten-minute passkey registration link on a stopped container Hub.
    RecoverPasskeys { origin: String },
    /// Re-enable pairing on a stopped container Hub and end all previous logins.
    DisablePasskeyOnly,
    McpBridge {
        #[arg(long)]
        url: String,
        #[arg(long)]
        session: String,
        #[arg(long)]
        caller: String,
    },
    #[command(hide = true)]
    VfsFsmonitor {
        #[arg(long)]
        url: String,
        #[arg(long)]
        mount: String,
        version: u8,
        since: String,
    },
    /// Check for and install the latest published standalone release.
    Update {
        /// Check the release feed without replacing the executable.
        #[arg(long)]
        check: bool,
    },
    /// Install this release binary in a user-owned bin directory.
    Install {
        #[arg(long)]
        bin_dir: Option<PathBuf>,
    },
    /// Remove the installed binary while keeping sessions and settings.
    Uninstall {
        #[arg(long)]
        bin_dir: Option<PathBuf>,
    },
    #[command(hide = true)]
    StageDesktopUpdate {
        #[arg(long)]
        version: String,
    },
}

fn main() -> anyhow::Result<()> {
    #[cfg(all(windows, not(debug_assertions)))]
    if std::env::args_os().any(|arg| {
        matches!(
            arg.to_str(),
            Some(
                "--help"
                    | "-h"
                    | "--version"
                    | "-V"
                    | "--no-tray"
                    | "update"
                    | "install"
                    | "uninstall"
            )
        )
    }) && !std::env::args_os().any(|arg| arg == "--desktop-child")
    {
        // The published binary uses the GUI subsystem to stay silent when launched from Explorer.
        // Attach only to an existing parent console when invoked as an interactive CLI.
        // SAFETY: `ATTACH_PARENT_PROCESS` is a constant sentinel and attaching does not transfer handle ownership.
        unsafe {
            windows_sys::Win32::System::Console::AttachConsole(
                windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
    }
    #[cfg(target_os = "linux")]
    {
        let args = std::env::args_os().skip(1).collect::<Vec<_>>();
        if args
            .first()
            .is_some_and(|argument| argument == "--mh-scoped-git")
            && matches!(privilege::elevated(), Ok(false))
        {
            return Err(mh_acp::scoped_git::exec(&args[1..]).into());
        }
    }
    let mut cli = Cli::parse();
    let refusal = match privilege::elevated() {
        Ok(false) => None,
        Ok(true) => Some(privilege::REFUSAL_MESSAGE.to_string()),
        Err(error) => Some(format!("Could not verify the process privileges: {error}")),
    };
    if let Some(message) = refusal {
        #[cfg(windows)]
        if !cli.desktop_child {
            privilege::show_if_no_stderr(&message);
        }
        eprintln!("{message}");
        std::process::exit(privilege::REFUSAL_EXIT_CODE);
    }
    #[cfg(target_os = "linux")]
    if matches!(cli.command, Some(Commands::WorkerScope)) {
        return mh_acp::worker_scope::supervise().map_err(Into::into);
    }
    #[cfg(target_os = "linux")]
    if let Some(Commands::PtyChild {
        guard_signals,
        parent_pid,
        arguments,
    }) = &cli.command
    {
        if *guard_signals {
            mh_acp::signal_scope::guard_current_process()?;
        }
        return mh_server::pty::exec_pty_shell(*parent_pid, arguments).map_err(Into::into);
    }
    if matches!(cli.command, Some(Commands::ContainerPreflight)) {
        return container_preflight();
    }
    let mut desktop_network_settings = None;
    if cli.desktop_child {
        anyhow::ensure!(cli.command.is_none(), "Invalid desktop launcher arguments");
        cli.auth_token = Some(std::env::var("MH_DESKTOP_TOKEN")?);
        desktop_network_settings =
            std::env::var_os("MH_DESKTOP_NETWORK_SETTINGS").map(PathBuf::from);
        // SAFETY: No async runtime or background threads have started. Keep the desktop
        // pairing token out of the environment inherited by agents and shells.
        unsafe {
            std::env::remove_var("MH_DESKTOP_TOKEN");
            std::env::remove_var("MH_DESKTOP_NETWORK_SETTINGS");
        }
    }
    if !matches!(
        cli.command,
        Some(Commands::McpBridge { .. } | Commands::VfsFsmonitor { .. })
    ) {
        mh_server::proxy_health::initialize(cli.proxy.as_deref(), desktop_network_settings)
            .map_err(anyhow::Error::msg)?;
    }
    let runtime = if matches!(cli.command, Some(Commands::VfsFsmonitor { .. })) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
    } else {
        tokio::runtime::Runtime::new()?
    };
    #[cfg(any(windows, target_os = "macos"))]
    if !cfg!(debug_assertions)
        && !cli.no_tray
        && !cli.desktop_child
        && matches!(cli.command, None | Some(Commands::Serve))
    {
        return Ok(tray::run(cli, runtime)?);
    }
    runtime.block_on(run(cli, None, None))
}

#[derive(Clone)]
struct BrowserLaunch {
    origin: reqwest::Url,
    auth: AuthConfig,
    one_time: bool,
}

impl BrowserLaunch {
    fn url(&self) -> anyhow::Result<String> {
        let mut url = self.origin.clone();
        if self.auth.passkey_only() {
            return Ok(url.to_string());
        }
        let code;
        let token = if self.one_time {
            code = self
                .auth
                .issue_launch_code()
                .context("Could not create a browser launch code")?;
            &code
        } else {
            &self.auth.token
        };
        url.query_pairs_mut().append_pair("token", token);
        let fragment = url.query().map(str::to_owned);
        url.set_query(None);
        url.set_fragment(fragment.as_deref());
        Ok(url.to_string())
    }
}

async fn run(
    cli: Cli,
    tray_shutdown: Option<oneshot::Receiver<()>>,
    tray_ready: Option<oneshot::Sender<BrowserLaunch>>,
) -> anyhow::Result<()> {
    if !matches!(
        cli.command,
        Some(
            Commands::McpBridge { .. }
                | Commands::RecoverPasskeys { .. }
                | Commands::DisablePasskeyOnly
                | Commands::VfsFsmonitor { .. }
                | Commands::Install { .. }
                | Commands::Uninstall { .. }
        )
    ) {
        mh_server::proxy_health::check_at_startup(cli.desktop_child).await;
    }
    match &cli.command {
        Some(Commands::VfsFsmonitor {
            url,
            mount,
            version,
            since,
        }) => {
            return mh_server::vfs_monitor::run(url, mount, *version, since)
                .await
                .map_err(Into::into);
        }
        Some(Commands::Update { check }) => {
            return Ok(mh_server::release::update_cli(*check).await?);
        }
        Some(Commands::Install { bin_dir }) => {
            return Ok(mh_server::release::install_cli(bin_dir.clone())?);
        }
        Some(Commands::Uninstall { bin_dir }) => {
            return Ok(mh_server::release::uninstall_cli(bin_dir.clone())?);
        }
        Some(Commands::StageDesktopUpdate { version }) => {
            let path = mh_server::release::stage_desktop_update(version).await?;
            println!("{}", serde_json::to_string(&path)?);
            return Ok(());
        }
        _ => {}
    }
    if let Some(Commands::McpBridge {
        url,
        session,
        caller,
    }) = cli.command
    {
        return Ok(run_mcp_bridge(url, session, caller).await?);
    }

    tracing_subscriber::registry()
        .with(diagnostics::layer())
        .with(
            tracing_subscriber::fmt::layer().with_filter(
                EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| EnvFilter::new("info"))
                    .and(filter_fn(|metadata| {
                        metadata.target() != diagnostics::TARGET
                    })),
            ),
        )
        .init();

    let memory_limit = backend_memory_limit(cli.max_backend_memory_mib)?;
    check_backend_memory(memory_limit)?;
    let mut paths = AppPaths::resolve();
    if let Some(dd) = cli.data_dir {
        paths.data_dir = dd;
    }

    let mut cfg = AppConfig::load_or_default(cli.config.as_deref(), &paths)?;
    mh_server::harness_jobs::restore_profiles(&mut cfg, &paths.data_dir);
    let bind = if cli.desktop_child {
        "127.0.0.1:0".to_owned()
    } else {
        cli.bind.unwrap_or_else(|| cfg.server.bind.clone())
    };
    let mut remote_root = None;
    if !cli.desktop_child
        && let Some(root) = std::env::var_os("MH_REMOTE_ROOT")
    {
        anyhow::ensure!(
            cfg!(target_os = "linux")
                && (std::path::Path::new("/.dockerenv").exists()
                    || std::path::Path::new("/run/.containerenv").exists()),
            "MH_REMOTE_ROOT requires an isolated Docker or Podman container"
        );
        let root = dunce::canonicalize(root)?;
        anyhow::ensure!(
            root.is_dir() && root.parent().is_some(),
            "Select a directory below the filesystem root for remote workspaces"
        );
        #[cfg(target_os = "linux")]
        mh_acp::signal_scope::enable_for_workers().context(
            "Remote worker signal isolation requires Linux Landlock ABI 6+ (Linux 6.12+), enabled and permitted by the container runtime"
        )?;
        remote_root = Some(root);
    }
    let login_command = matches!(
        &cli.command,
        Some(Commands::RecoverPasskeys { .. } | Commands::DisablePasskeyOnly)
    );
    if login_command {
        anyhow::ensure!(
            remote_root.is_some(),
            "Hub sign-in commands require the container deployment."
        );
        anyhow::ensure!(
            paths.db_path().is_file(),
            "Select an existing Hub data directory."
        );
    }
    let _hub_login_lock = if remote_root.is_some() {
        std::fs::create_dir_all(&paths.data_dir)?;
        Some(mh_server::auth::lock_hub_login(&paths.data_dir)?)
    } else {
        None
    };
    if login_command {
        let store = Store::open(&paths.db_path())?;
        if let Some(Commands::RecoverPasskeys { origin }) = &cli.command {
            let link = mh_server::auth::create_recovery_link(&store, origin)?;
            println!(
                "Restart the Hub and open this private link within ten minutes. It can register one passkey.\n{link}"
            );
        } else {
            store.disable_passkey_only()?;
            println!("Previous logins revoked. Restart the Hub to use pairing.");
        }
        return Ok(());
    }
    if remote_root.is_some() {
        mh_server::harness_jobs::container_profiles(&mut cfg, &paths.data_dir)?;
    }
    let open_browser = remote_root.is_none()
        && !cli.no_open
        && !cli.desktop_child
        && cfg.server.open_browser_on_start;
    let mut addresses = tokio::net::lookup_host(&bind).await?.collect::<Vec<_>>();
    if remote_root.is_none() {
        addresses.retain(|addr| addr.ip().is_loopback());
        anyhow::ensure!(
            !addresses.is_empty(),
            "Public listeners require an isolated remote container. See docs/REMOTE.md."
        );
    }
    let listener = TcpListener::bind(addresses.as_slice()).await?;
    let local_addr = listener.local_addr()?;
    let use_saved_token = cli.auth_token.is_none();
    let mut auth = AuthConfig::for_listener(local_addr, cli.tls_cert.is_some(), cli.auth_token)
        .map_err(anyhow::Error::msg)?;
    auth.desktop_child = cli.desktop_child;
    auth.required = true;
    if let Some(root) = remote_root {
        if use_saved_token
            && std::env::var("MH_PERSIST_PAIRING_TOKEN").is_ok_and(|value| value == "1")
        {
            auth.token = load_or_save_pairing_token(&paths.data_dir, auth.token)
                .context("Could not load or save the remote pairing token")?;
        }
        auth.required = true;
        auth.workspace_root = Some(root);
    }
    let tls = match (cli.tls_cert, cli.tls_key) {
        (Some(cert), Some(key)) => {
            Some(axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await?)
        }
        _ => None,
    };

    let retired_assets_root = paths.data_dir.clone();
    let database_path = paths.db_path();
    let (store, recovered) = tokio::task::spawn_blocking(move || {
        let store = Store::open(&database_path)?;
        if let Err(error) = retired_storage::remove_status_pages(&retired_assets_root) {
            tracing::warn!(%error, "Could not remove retired Status Page files");
        }
        store.recover_scheduled_runs()?;
        store.pause_interrupted_plans()?;
        let recovered = store.reconcile_startup_state()?;
        Ok::<_, mh_store::StoreError>((store, recovered))
    })
    .await??;
    if recovered != mh_store::StartupReconciliation::default() {
        diagnostics::record(diagnostics::EventCode::InterruptedTurnRecovery);
        tracing::info!(?recovered, "Reconciled interrupted sessions");
    }
    if auth.workspace_root.is_some() {
        let stable_token =
            !use_saved_token || std::env::var("MH_PERSIST_PAIRING_TOKEN").is_ok_and(|v| v == "1");
        auth.restore_remembered_devices(store.clone(), stable_token)?;
        auth.configure_login_proxies(&std::env::var("MH_TRUSTED_PROXIES").unwrap_or_default())
            .context("MH_TRUSTED_PROXIES must contain comma-separated proxy CIDRs")?;
    }
    let quota = Arc::new(QuotaTracker::new());
    for (id, acfg) in &cfg.adapters {
        quota.configure_launch_profile(id, acfg).await;
        quota
            .configure_adapter(id, None, acfg.exact_quota_probe_opt_in, None, None)
            .await;
    }
    for pref in store.list_adapter_quota_prefs()? {
        quota
            .configure_adapter(
                &pref.adapter_id,
                pref.plan_label,
                pref.exact_probe_opt_in,
                pref.manual_5h_pct,
                pref.manual_weekly_pct,
            )
            .await;
    }

    let supervisor = AcpSupervisor::new(cfg.switch.idle_process_ttl_secs);
    let self_exe = std::env::current_exe()?;
    let bridge_token = generate_random_hex_token();
    mh_server::proxy_health::register_adapter_proxies(&cfg);

    let switch = SwitchEngine::new_with_workspace_root(
        cfg,
        store,
        Arc::clone(&supervisor),
        quota,
        self_exe,
        String::new(),
        bridge_token,
        paths,
        auth.workspace_root.clone(),
    );
    switch.load_agent_github_access().await?;

    let proxy_health_task = tokio::spawn(mh_server::proxy_health::run_periodically());

    // The internal capability endpoint stays on a separate loopback listener.
    let bridge_listener = TcpListener::bind("127.0.0.1:0").await?;
    let bridge_addr = bridge_listener.local_addr()?;
    auth.configure_port_previews(local_addr.port(), bridge_addr.port())
        .map_err(anyhow::Error::msg)?;
    switch.configure_preview_ports(auth.preview_ports_environment());
    let state = AppState {
        switch: Arc::clone(&switch),
        auth: auth.clone(),
        harness_jobs: Default::default(),
        github: Default::default(),
        terminals: Default::default(),
    };
    let github = state.github.clone();

    let bridge_router = build_bridge_router(state.clone());
    let bridge_task = tokio::spawn(async move {
        if let Err(error) = axum::serve(bridge_listener, bridge_router).await {
            diagnostics::record(diagnostics::EventCode::BridgeListenerFailed);
            warn!(%error, "local MCP listener stopped");
        }
    });
    let internal_mcp_url = format!("http://{bridge_addr}/internal/mcp");
    switch.set_internal_mcp_url(internal_mcp_url).await;
    let job_shutdown = tokio_util::sync::CancellationToken::new();
    let mut job_scheduler = mh_server::start_scheduled_jobs(state.clone(), job_shutdown.clone());
    let mut base_monitor = {
        let engine = switch.clone();
        let shutdown = job_shutdown.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = interval.tick() => {
                        if let Err(error) = engine.poll_session_bases().await {
                            warn!(%error, "Could not check project base branches");
                        }
                        if let Err(error) = engine.retry_harness_conversation_cleanup().await {
                            warn!(%error, "Could not retry harness conversation cleanup");
                        }
                    },
                }
            }
        })
    };

    let scheme = if tls.is_some() { "https" } else { "http" };
    let authority = bind.rsplit_once(':').map_or_else(
        || local_addr.to_string(),
        |(host, _)| format!("{host}:{}", local_addr.port()),
    );
    let launch = BrowserLaunch {
        origin: reqwest::Url::parse(&format!("{scheme}://{authority}/"))?,
        one_time: auth.deployment() == mh_server::auth::Deployment::NativeCli && use_saved_token,
        auth,
    };

    check_backend_memory(memory_limit)?;
    diagnostics::record(diagnostics::EventCode::ServerStarted);
    info!("Meta-Harness listening on {scheme}://{local_addr}");
    if cli.desktop_child {
        use std::io::Write;
        println!("MH_READY {}", launch.url()?);
        std::io::stdout().flush()?;
    } else if let Some(ready) = tray_ready {
        let _ = ready.send(launch.clone());
        if open_browser && let Err(error) = open_url_in_browser(&launch.url()?) {
            warn!("could not open browser automatically: {error}");
        }
    } else if launch.auth.passkey_only() {
        println!("Passkey-only sign-in is enabled. Open the reviewed HTTPS address.");
    } else {
        let display_url = launch.url()?;
        let label = if launch.auth.deployment() == mh_server::auth::Deployment::Container {
            "Remote Pairing URL"
        } else {
            "Local Sign-in URL"
        };
        println!("\n  Meta-Harness {label}:\n    {display_url}\n");
        if open_browser && let Err(error) = open_url_in_browser(&display_url) {
            warn!("could not open browser automatically: {error}");
        }
    }

    let app = build_router(state).into_make_service_with_connect_info::<std::net::SocketAddr>();
    let stop_github = github.clone();
    let shutdown = async move {
        shutdown_signal(tray_shutdown, cli.desktop_child).await;
        stop_github.signal_shutdown();
    };
    let serving = async {
        if let Some(tls) = tls {
            let handle = axum_server::Handle::new();
            let server =
                axum_server::from_tcp_rustls(listener.into_std()?, tls)?.handle(handle.clone());
            let signal = tokio::spawn(async move {
                shutdown.await;
                handle.graceful_shutdown(Some(std::time::Duration::from_secs(5)));
            });
            let result = server.serve(app).await;
            signal.abort();
            result
        } else {
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown)
                .await
        }
    };
    let result = tokio::select! {
        result = serving => result.map_err(anyhow::Error::from),
        error = watch_backend_memory(memory_limit) => Err(error),
    };

    job_shutdown.cancel();
    if tokio::time::timeout(std::time::Duration::from_secs(65), &mut job_scheduler)
        .await
        .is_err()
    {
        job_scheduler.abort();
    }
    if tokio::time::timeout(std::time::Duration::from_secs(65), &mut base_monitor)
        .await
        .is_err()
    {
        base_monitor.abort();
    }
    info!("shutting down ACP child processes...");
    github.shutdown().await;
    supervisor.shutdown_all().await;
    mh_acp::virtual_worktrees::unmount_all().await;
    bridge_task.abort();
    proxy_health_task.abort();
    result
}

fn container_preflight() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")?;
        let requirement = "Use a Docker host or VM running Linux 6.12 or newer with Landlock enabled, and allow the Landlock syscalls in the container profile.";
        let abi = mh_acp::signal_scope::kernel_abi().with_context(|| {
            format!(
                "Linux {}: could not query Landlock ABI. {requirement}",
                kernel.trim()
            )
        })?;
        anyhow::ensure!(
            abi >= 6,
            "Linux {}: Landlock ABI {abi} detected. ABI 6 is required. {requirement}",
            kernel.trim()
        );
        mh_acp::signal_scope::enable_for_workers().with_context(|| {
            format!(
                "Linux {}: Landlock ABI {abi} cannot enforce signal isolation. {requirement}",
                kernel.trim()
            )
        })?;
        println!(
            "Linux {}: Landlock ABI {abi}, signal isolation verified.",
            kernel.trim()
        );
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    anyhow::bail!("Run the preflight inside the deployment's Linux Docker image.");
}

fn backend_memory_limit(cli: Option<NonZeroU32>) -> anyhow::Result<Option<NonZeroU32>> {
    if cli.is_some() {
        return Ok(cli);
    }
    match std::env::var("MH_MAX_BACKEND_MEMORY_MIB") {
        Ok(value) if value.trim().is_empty() => Ok(None),
        Ok(value) => {
            Ok(Some(value.trim().parse().context(
                "MH_MAX_BACKEND_MEMORY_MIB must be a positive integer",
            )?))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error).context("Could not read MH_MAX_BACKEND_MEMORY_MIB"),
    }
}

fn check_backend_memory(limit: Option<NonZeroU32>) -> anyhow::Result<()> {
    if let Some(limit) = limit {
        let bytes = memory_stats::memory_stats()
            .context("Could not measure backend resident memory")?
            .physical_mem as u64;
        let mib = u64::from(limit.get());
        anyhow::ensure!(
            bytes <= mib * 1024 * 1024,
            "Backend resident memory ({:.1} MiB) exceeded the configured {mib} MiB limit",
            bytes as f64 / (1024.0 * 1024.0)
        );
    }
    Ok(())
}

async fn watch_backend_memory(limit: Option<NonZeroU32>) -> anyhow::Error {
    if limit.is_none() {
        return std::future::pending().await;
    }
    let mut samples = tokio::time::interval(std::time::Duration::from_secs(1));
    samples.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        samples.tick().await;
        if let Err(error) = check_backend_memory(limit) {
            diagnostics::record(diagnostics::EventCode::MemoryGuardStoppedBackend);
            warn!(%error, "Stopping the backend under its RAM guard");
            return error;
        }
    }
}

async fn shutdown_signal(tray: Option<oneshot::Receiver<()>>, desktop_child: bool) {
    use tokio::io::AsyncReadExt;

    let terminate = async {
        #[cfg(unix)]
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
            return;
        }
        std::future::pending::<()>().await;
    };
    tokio::select! {
        _ = terminate => {}
        _ = async {
            if tokio::signal::ctrl_c().await.is_err() {
                std::future::pending::<()>().await;
            }
        } => {}
        _ = async {
            if let Some(tray) = tray {
                let _ = tray.await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {}
        _ = async {
            if desktop_child {
                let _ = tokio::io::stdin().read(&mut [0]).await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::Cli;
    use clap::Parser;
    use mh_server::proxy_health::proxy_reaches_internet;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    #[test]
    fn recovering_a_hub_and_disabling_passkey_only_are_separate_host_commands() {
        assert!(Cli::try_parse_from(["meta-harness", "recover-passkeys"]).is_err());
        assert!(matches!(
            Cli::try_parse_from(["meta-harness","recover-passkeys","https://hub.example"]).unwrap().command,
            Some(super::Commands::RecoverPasskeys{origin}) if origin == "https://hub.example"
        ));
        assert!(matches!(
            Cli::try_parse_from(["meta-harness", "disable-passkey-only"])
                .unwrap()
                .command,
            Some(super::Commands::DisablePasskeyOnly)
        ));
    }

    #[test]
    fn a_locked_hub_does_not_print_a_pairing_token_at_startup() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = "https://workspace.example";
        let store = mh_store::Store::open_in_memory().unwrap();
        store
            .register_passkey(origin, &[1], "fixture", None)
            .unwrap();
        store
            .require_passkeys(origin, 0, &["01".to_owned()])
            .unwrap();
        let mut auth = super::AuthConfig::for_listener(
            "127.0.0.1:4410".parse().unwrap(),
            false,
            Some(super::generate_random_hex_token()),
        )
        .unwrap();
        auth.workspace_root = Some(tmp.path().to_path_buf());
        auth.restore_remembered_devices(store, true).unwrap();
        let launch = super::BrowserLaunch {
            auth,
            origin: reqwest::Url::parse(origin).unwrap(),
            one_time: false,
        };
        assert_eq!(launch.url().unwrap(), "https://workspace.example/");
    }

    #[test]
    fn serve_uses_options_on_either_side_of_the_subcommand() {
        let cli = Cli::try_parse_from([
            "meta-harness",
            "--bind",
            "127.0.0.1:0",
            "--no-open",
            "--auth-token",
            "test-token",
            "--max-backend-memory-mib",
            "512",
            "serve",
            "--config",
            "custom.toml",
            "--data-dir",
            "data",
        ])
        .unwrap();
        assert_eq!(cli.bind.as_deref(), Some("127.0.0.1:0"));
        assert!(cli.no_open);
        assert_eq!(cli.auth_token.as_deref(), Some("test-token"));
        assert_eq!(
            cli.max_backend_memory_mib.map(std::num::NonZeroU32::get),
            Some(512)
        );
        assert_eq!(
            cli.config.as_deref(),
            Some(std::path::Path::new("custom.toml"))
        );
        assert_eq!(cli.data_dir.as_deref(), Some(std::path::Path::new("data")));
    }

    #[test]
    fn configured_ram_guard_rejects_an_exceeded_limit() {
        assert!(Cli::try_parse_from(["meta-harness", "--max-backend-memory-mib", "0"]).is_err());
        let limit = std::num::NonZeroU32::new(1);
        assert!(
            super::check_backend_memory(limit)
                .unwrap_err()
                .to_string()
                .contains("exceeded")
        );
        assert!(super::check_backend_memory(None).is_ok());
    }

    #[tokio::test]
    async fn a_reachable_proxy_without_internet_fails_health_check() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            let mut connection = loop {
                match listener.accept() {
                    Ok((connection, _)) => break connection,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("proxy did not receive the connectivity check: {error}"),
                }
            };
            connection.set_nonblocking(false).unwrap();
            connection
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = String::new();
            let mut reader = BufReader::new(&mut connection);
            reader.read_line(&mut request).unwrap();
            assert!(request.starts_with("CONNECT www.gstatic.com:443 "));
            connection
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });
        assert!(!proxy_reaches_internet(&format!("http://{address}")).await);
        server.join().unwrap();
    }
}
