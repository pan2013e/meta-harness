use std::{
    collections::VecDeque,
    future::Future,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use mh_acp::quota::AdapterProbeStatus;
use mh_core::{StorageSummary, outbound_proxy::OutboundProxyStatus};
use serde::Serialize;
use tracing::{Event, Subscriber};
use tracing_subscriber::{Layer, Registry, filter::filter_fn, layer::Context};

use crate::{AppState, auth::Deployment};

pub(crate) const PATH: &str = "/api/diagnostics";
pub const TARGET: &str = "mh_diagnostics";
const EVENT_LIMIT: usize = 500;
const STORAGE_TIMEOUT: Duration = Duration::from_secs(2);
static STORAGE_SCAN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

// Both capture and emission are derived from this allowlist. The layer never visits fields,
// spans, or messages, even on events with an allowlisted name.
macro_rules! diagnostic_events {
    ($($code:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
        pub enum EventCode {
            $(#[serde(rename = $name)] $code),+
        }

        impl EventCode {
            fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$code),)+
                    _ => None,
                }
            }

            #[cfg(test)]
            const ALL: &[Self] = &[$(Self::$code),+];
        }

        pub fn record(code: EventCode) {
            match code {
                $(EventCode::$code => tracing::event!(name: $name, target: TARGET, tracing::Level::INFO, {})),+
            }
        }
    };
}

diagnostic_events! {
    ServerStarted => "server_started",
    InterruptedTurnRecovery => "interrupted_turn_recovery",
    BridgeListenerFailed => "bridge_listener_failed",
    MemoryGuardStoppedBackend => "memory_guard_stopped_backend",
    IdleRuntimesReclaimed => "idle_runtimes_reclaimed",
    WorkspaceMaintenanceFailed => "workspace_maintenance_failed",
    ProxyStatusChanged => "proxy_status_changed",
    WebShellCleanupFailed => "web_shell_cleanup_failed",
}

// Two fixed-width fields keep the serialized entry far below 1 KiB.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
struct Entry {
    uptime_ms: u64,
    code: EventCode,
}

struct Ring {
    started: Instant,
    recent: Mutex<VecDeque<Entry>>,
}

impl Ring {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            recent: Mutex::new(VecDeque::with_capacity(EVENT_LIMIT)),
        }
    }

    fn push(&self, code: EventCode) {
        let mut recent = self
            .recent
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if recent.len() == EVENT_LIMIT {
            recent.pop_front();
        }
        recent.push_back(Entry {
            uptime_ms: self
                .started
                .elapsed()
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX),
            code,
        });
    }

    fn snapshot(&self) -> Vec<Entry> {
        self.recent
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .copied()
            .collect()
    }
}

static RING: OnceLock<Ring> = OnceLock::new();

fn ring() -> &'static Ring {
    RING.get_or_init(Ring::new)
}

struct Collector(&'static Ring);

impl<S: Subscriber> Layer<S> for Collector {
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let metadata = event.metadata();
        if metadata.target() == TARGET
            && let Some(code) = EventCode::from_name(metadata.name())
        {
            self.0.push(code);
        }
    }
}

pub fn layer() -> impl Layer<Registry> {
    Collector(ring()).with_filter(filter_fn(|metadata| metadata.target() == TARGET))
}

#[derive(Serialize)]
struct Diagnostics {
    format_version: u8,
    version: &'static str,
    commit: Option<&'static str>,
    deployment: Deployment,
    os: &'static str,
    arch: &'static str,
    uptime_seconds: u64,
    resident_memory_bytes: Option<usize>,
    active_subprocesses: usize,
    active_ptys: Option<usize>,
    active_session_runtimes: usize,
    git: Git,
    adapters: Adapters,
    vfs: Option<Vfs>,
    proxy: Proxy,
    storage: Option<Storage>,
    sqlite: Sqlite,
    recent_events: Vec<Entry>,
}

#[derive(Serialize)]
struct Git {
    available: bool,
    inconclusive: bool,
    version: Option<[u16; 3]>,
}

fn git_version_components(version: &str) -> Option<[u16; 3]> {
    let mut parts = version.split('.');
    Some([
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ])
}

#[derive(Default, Serialize)]
struct Adapters {
    codex: Option<BuiltinAdapter>,
    claude: Option<BuiltinAdapter>,
    antigravity: Option<BuiltinAdapter>,
    custom_count: usize,
    custom_installed_count: usize,
}

#[derive(Serialize)]
struct BuiltinAdapter {
    installed: bool,
    auth_detected: bool,
}

impl Adapters {
    fn from_probes(probes: Vec<AdapterProbeStatus>) -> Self {
        let mut reports = Self::default();
        for probe in probes {
            let builtin = match probe.adapter_id.as_str() {
                "codex" => &mut reports.codex,
                "claude" => &mut reports.claude,
                "antigravity" => &mut reports.antigravity,
                _ => {
                    reports.custom_count += 1;
                    reports.custom_installed_count += usize::from(probe.installed);
                    continue;
                }
            };
            *builtin = Some(BuiltinAdapter {
                installed: probe.installed,
                auth_detected: probe.auth_detected,
            });
        }
        reports
    }
}

#[derive(Serialize)]
struct Vfs {
    driver: VfsDriver,
    available: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum VfsDriver {
    Fuse3,
    FuseT,
    WinFsp,
    None,
}

impl Vfs {
    fn probe() -> Self {
        let probe = mh_acp::virtual_worktrees::probe_vfs_driver();
        let driver = match probe.driver {
            "fuse3" => VfsDriver::Fuse3,
            "FUSE-T" => VfsDriver::FuseT,
            "WinFsp" => VfsDriver::WinFsp,
            _ => VfsDriver::None,
        };
        Self {
            driver,
            available: probe.available,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Proxy {
    Direct,
    Automatic,
    Checking,
    Active,
    FallbackDirect,
    FailClosedUnreachable,
}

impl From<OutboundProxyStatus> for Proxy {
    fn from(status: OutboundProxyStatus) -> Self {
        match (
            status.host.is_some(),
            status.checked_at.is_some(),
            status.proxy_not_used,
        ) {
            (false, _, true) => Self::Direct,
            (false, _, false) => Self::Automatic,
            (true, false, _) => Self::Checking,
            (true, true, true) => Self::FallbackDirect,
            (true, true, false) if status.fail_closed && status.proxy_unreachable => {
                Self::FailClosedUnreachable
            }
            (true, true, false) => Self::Active,
        }
    }
}

#[derive(Serialize)]
struct Storage {
    total_bytes: u64,
    database_bytes: u64,
    active_worktrees_bytes: u64,
    active_worktrees_count: u32,
    standalone_workspaces_bytes: u64,
    recovered_workspace_bytes: u64,
    accounting_incomplete: bool,
    standalone_count: u32,
    archived_sessions_count: u32,
    archived_bytes: u64,
    cache_and_orphans_bytes: u64,
    blob_cache_bytes: u64,
    orphan_dirs_count: u32,
}

impl From<StorageSummary> for Storage {
    fn from(summary: StorageSummary) -> Self {
        Self {
            total_bytes: summary.total_bytes,
            database_bytes: summary.database_bytes,
            active_worktrees_bytes: summary.active_worktrees_bytes,
            active_worktrees_count: summary.active_worktrees_count,
            standalone_workspaces_bytes: summary.standalone_workspaces_bytes,
            recovered_workspace_bytes: summary.recovered_workspace_bytes,
            accounting_incomplete: summary.accounting_incomplete,
            standalone_count: summary.standalone_count,
            archived_sessions_count: summary.archived_sessions_count,
            archived_bytes: summary.archived_bytes,
            cache_and_orphans_bytes: summary.cache_and_orphans_bytes,
            blob_cache_bytes: summary.blob_cache_bytes,
            orphan_dirs_count: summary.orphan_dirs_count,
        }
    }
}

#[derive(Default, Serialize)]
struct Sqlite {
    schema_version: Option<i64>,
    backup_count: Option<usize>,
}

#[derive(Default)]
struct LocalProbes {
    resident_memory_bytes: Option<usize>,
    vfs: Option<Vfs>,
    adapters: Adapters,
}

impl LocalProbes {
    async fn read(state: &AppState) -> Self {
        let config = state.switch.config.read().await.clone();
        // Executable/profile discovery, FUSE detection and memory measurement can block.
        tokio::task::spawn_blocking(move || Self {
            resident_memory_bytes: memory_stats::memory_stats().map(|memory| memory.physical_mem),
            vfs: Some(Vfs::probe()),
            adapters: Adapters::from_probes(mh_acp::quota::probe_installed_adapters(&config)),
        })
        .await
        .unwrap_or_default()
    }
}

impl Sqlite {
    async fn read(store: mh_store::Store) -> Self {
        tokio::task::spawn_blocking(move || Self {
            schema_version: store.schema_version().ok(),
            backup_count: store
                .backup_inventory()
                .ok()
                .map(|inventory| inventory.count),
        })
        .await
        .unwrap_or_default()
    }
}

pub(crate) async fn export(State(state): State<AppState>) -> Response {
    let switch = Arc::clone(&state.switch);
    let (git, storage, sqlite, probes) = tokio::join!(
        crate::git_status::status(),
        limited_scan(&STORAGE_SCAN, STORAGE_TIMEOUT, async move {
            crate::routes::storage_summary(&switch)
                .await
                .ok()
                .map(Storage::from)
        }),
        Sqlite::read(state.switch.store.clone()),
        LocalProbes::read(&state),
    );
    // Git's build suffixes can contain arbitrary text. Export only numeric components.
    let git = Git {
        available: git.git_available,
        inconclusive: git.git_inconclusive,
        version: git.git_version.as_deref().and_then(git_version_components),
    };
    let diagnostics = Diagnostics {
        format_version: 1,
        version: env!("CARGO_PKG_VERSION"),
        commit: option_env!("MH_BUILD_COMMIT").filter(|commit| {
            commit.len() == 6 && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
        }),
        deployment: state.auth.deployment(),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        uptime_seconds: ring().started.elapsed().as_secs(),
        resident_memory_bytes: probes.resident_memory_bytes,
        active_subprocesses: state.switch.supervisor.active_process_count().await,
        active_ptys: state.terminals.active_count(),
        active_session_runtimes: state.switch.runtime_count().await,
        git,
        adapters: probes.adapters,
        vfs: probes.vfs,
        proxy: mh_core::outbound_proxy::status().into(),
        storage: storage.flatten(),
        sqlite,
        recent_events: ring().snapshot(),
    };
    (
        StatusCode::OK,
        [(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"meta-harness-diagnostics.json\"",
        )],
        Json(diagnostics),
    )
        .into_response()
}

async fn limited_scan<T: Send + 'static>(
    limit: &'static tokio::sync::Semaphore,
    deadline: Duration,
    scan: impl Future<Output = T> + Send + 'static,
) -> Option<T> {
    let permit = limit.try_acquire().ok()?;
    let task = tokio::spawn(async move {
        // The storage scan drives blocking work. Keep its permit even if
        // the report times out or the requesting browser disconnects.
        let _permit = permit;
        scan.await
    });
    tokio::time::timeout(deadline, task).await.ok()?.ok()
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::Arc, time::Duration};

    use mh_core::{AppConfig, AppPaths};
    use serde_json::{Value, json};
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;

    #[tokio::test]
    async fn a_timed_out_diagnostics_scan_retains_its_permit_until_done() {
        static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let (release, blocked) = tokio::sync::oneshot::channel::<()>();
        let first = limited_scan(&LIMIT, Duration::ZERO, async {
            let _ = blocked.await;
            1
        })
        .await;
        assert_eq!(first, None);
        let duplicate = limited_scan(&LIMIT, Duration::from_secs(1), async { 2 }).await;
        assert_eq!(duplicate, None);
        release.send(()).unwrap();
        let permit = tokio::time::timeout(Duration::from_secs(1), LIMIT.acquire())
            .await
            .unwrap()
            .unwrap();
        drop(permit);
        assert_eq!(
            limited_scan(&LIMIT, Duration::from_secs(1), async { 3 }).await,
            Some(3)
        );
    }

    #[test]
    fn events_are_bounded_and_do_not_capture_any_fields() {
        static TEST_RING: OnceLock<Ring> = OnceLock::new();
        let ring = TEST_RING.get_or_init(Ring::new);
        let subscriber = tracing_subscriber::registry().with(Collector(ring));
        tracing::subscriber::with_default(subscriber, || {
            record(EventCode::ServerStarted);
            for _ in 0..EVENT_LIMIT {
                record(EventCode::WorkspaceMaintenanceFailed);
            }
            tracing::info!(name: "server_started", "Bearer wrong-target-token");
            tracing::warn!(target: TARGET, "token=unregistered-event-token");
            tracing::warn!(name: "proxy_status_changed", target: TARGET,
                message = "Cookie: session=allowlisted-event-token",
                host = "root@secret-ssh.example");
        });
        let events = ring.snapshot();
        assert_eq!(events.len(), EVENT_LIMIT);
        assert!(
            events[..EVENT_LIMIT - 1]
                .iter()
                .all(|entry| { entry.code == EventCode::WorkspaceMaintenanceFailed })
        );
        assert_eq!(events[EVENT_LIMIT - 1].code, EventCode::ProxyStatusChanged);
        for code in EventCode::ALL {
            let entry = Entry {
                uptime_ms: u64::MAX,
                code: *code,
            };
            assert!(serde_json::to_vec(&entry).unwrap().len() <= 1024);
        }
        let exported = serde_json::to_value(events.last().unwrap()).unwrap();
        assert_eq!(exported.as_object().unwrap().len(), 2);
        assert_eq!(exported["code"], "proxy_status_changed");
    }

    #[test]
    fn snapshots_only_export_approved_statuses_and_numeric_versions() {
        let report = Adapters::from_probes(vec![
            AdapterProbeStatus {
                adapter_id: "codex".into(),
                display_name: "private adapter label".into(),
                accent_color: "private adapter accent".into(),
                installed: true,
                resolved_command: Some("/private/home/cli".into()),
                auth_detected: true,
                profile_signed_in: false,
                profile_email: Some("private@example.test".into()),
                auth_required: false,
                auth_hint: "API key sk-private".into(),
                strengths: vec!["private adapter details".into()],
            },
            AdapterProbeStatus {
                adapter_id: "private custom adapter identifier".into(),
                display_name: "unknown text".into(),
                accent_color: String::new(),
                installed: true,
                resolved_command: None,
                auth_detected: false,
                profile_signed_in: false,
                profile_email: None,
                auth_required: true,
                auth_hint: String::new(),
                strengths: Vec::new(),
            },
        ]);
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            json!({
                "codex": { "installed": true, "auth_detected": true },
                "claude": null,
                "antigravity": null,
                "custom_count": 1,
                "custom_installed_count": 1,
            })
        );
        let proxy = Proxy::from(OutboundProxyStatus {
            host: Some("https://secret-user:secret-password@proxy.example".into()),
            checked_at: Some(123),
            proxy_not_used: true,
            fail_closed: false,
            proxy_unreachable: true,
            detected_time_zone: None,
            desktop_override: true,
            generation: 33,
        });
        assert_eq!(serde_json::to_value(proxy).unwrap(), "fallback_direct");
        let fail_closed_proxy = Proxy::from(OutboundProxyStatus {
            host: Some("egress-proxy:3128".into()),
            checked_at: Some(123),
            proxy_not_used: false,
            fail_closed: true,
            proxy_unreachable: true,
            detected_time_zone: None,
            desktop_override: false,
            generation: 34,
        });
        assert_eq!(
            serde_json::to_value(fail_closed_proxy).unwrap(),
            "fail_closed_unreachable"
        );
        assert_eq!(git_version_components("2.55.0.windows.3"), Some([2, 55, 0]));
        assert_eq!(git_version_components("2.55.Bearer-secret"), None);
    }

    #[tokio::test]
    async fn diagnostics_download_uses_owner_access_and_never_exports_raw_data() {
        let subscriber = tracing_subscriber::registry().with(layer());
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(name: "bridge_listener_failed", target: TARGET,
                message = "Bearer secret-log-token",
                cookie = "secret-log-cookie",
                ssh_target = "user@secret-ssh-host",
                api_key = "sk-secret-log-api-key");
        });
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            config_dir: temp.path().join("secret-config-path"),
            data_dir: temp.path().join("secret-data-path"),
            workspaces_dir: temp.path().join("secret-workspace-path"),
        };
        let unregistered_ssh_root = paths
            .workspaces_dir
            .join("ssh-projects/project-unregistered");
        let leftover = unregistered_ssh_root.join(".meta-harness/worktrees/s_1234567890");
        std::fs::create_dir_all(&leftover).unwrap();
        std::fs::write(leftover.join("private-file"), b"leftover").unwrap();
        let manifest_cache = paths.data_dir.join("cache/ssh-manifests");
        let store = mh_store::Store::open_in_memory().unwrap();
        // Storage accounting must work without registering the project or resolving its SSH CLI.
        store
            .upsert_ssh_project(
                "secret-project-name",
                &unregistered_ssh_root.to_string_lossy(),
                "invalid secret-ssh-target",
                "/secret-remote-path",
            )
            .unwrap();
        let mut config = AppConfig::default();
        let custom = config.adapters.remove("codex").unwrap();
        config.adapters.clear();
        config
            .adapters
            .insert("secret-custom-adapter".into(), custom);
        let switch = mh_switch::SwitchEngine::new_with_paths(
            config,
            store,
            mh_acp::AcpSupervisor::new(5),
            Arc::new(mh_acp::QuotaTracker::new()),
            PathBuf::new(),
            String::new(),
            String::new(),
            paths,
        );
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        let secret = "secret-pairing-token-fixture";
        for required in [true, false] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let mut auth = crate::auth::AuthConfig::for_listener(
                addr,
                required,
                required.then(|| secret.to_owned()),
            )
            .unwrap();
            if required {
                auth.workspace_root = Some(temp.path().to_owned());
            }
            let app = crate::build_router(AppState {
                switch: Arc::clone(&switch),
                auth,
                harness_jobs: Default::default(),
                github: Default::default(),
                terminals: Default::default(),
            });
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let url = format!("http://{addr}{PATH}");
            let mut request = client.get(&url);
            if required {
                let denied = client.get(&url).send().await.unwrap();
                assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
                assert_eq!(denied.headers()[header::CACHE_CONTROL], "no-store");
                assert!(!denied.headers().contains_key(header::CONTENT_DISPOSITION));
                request = request.bearer_auth(secret);
            } else {
                let denied = client
                    .get(&url)
                    .header("x-forwarded-for", "192.0.2.5")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(denied.status(), StatusCode::FORBIDDEN);
                assert_eq!(denied.headers()[header::CACHE_CONTROL], "no-store");
            }
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
            assert_eq!(
                response.headers()[header::CONTENT_DISPOSITION],
                "attachment; filename=\"meta-harness-diagnostics.json\""
            );
            let body = response.text().await.unwrap();
            assert!(body.len() <= EVENT_LIMIT * 1024 + 4096);
            assert!(!body.contains("secret-"));
            let bundle: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(bundle["format_version"], 1);
            assert_eq!(
                bundle["deployment"],
                if required { "container" } else { "native_cli" }
            );
            assert_eq!(bundle["active_ptys"], 0);
            assert_eq!(bundle["active_session_runtimes"], 0);
            assert_eq!(bundle["sqlite"]["backup_count"], 0);
            assert_eq!(bundle["adapters"]["custom_count"], 1);
            assert_eq!(bundle["storage"]["orphan_dirs_count"], 1);
            assert_eq!(bundle["storage"]["cache_and_orphans_bytes"], 8);
            assert!(!manifest_cache.exists());
            assert_eq!(
                bundle["recent_events"].as_array().unwrap()[0]["code"],
                "bridge_listener_failed"
            );
            server.abort();
        }
    }
}
