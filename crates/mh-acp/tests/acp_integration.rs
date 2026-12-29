use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::{Mutex, RwLock};

use mh_acp::{
    AcpError, AcpSupervisor, BrokerCallbacks, MemberSpawnSpec, PermissionResolution,
    TurnStreamListener, supervisor::EphemeralPrompt,
};
use mh_core::{
    AdapterConfig, AppConfig, DiscoveredConfigOption, PendingPermissionView, PermissionPolicy,
    TrajectoryEventKind,
};

struct NoopCallbacks {
    events: Mutex<Vec<(TrajectoryEventKind, Value)>>,
    touched: Mutex<Vec<String>>,
}

#[async_trait]
impl BrokerCallbacks for NoopCallbacks {
    async fn request_user_permission(
        &self,
        _prompt: PendingPermissionView,
    ) -> Result<PermissionResolution, AcpError> {
        Ok(PermissionResolution::Selected {
            option_id: "allow_once".into(),
            allow_pattern: None,
        })
    }

    async fn record_trajectory_event(
        &self,
        _turn_id: &str,
        kind: TrajectoryEventKind,
        payload: Value,
    ) {
        self.events.lock().await.push((kind, payload));
    }

    async fn record_touched_file(&self, _turn_id: &str, rel_path: String) {
        self.touched.lock().await.push(rel_path);
    }
}

struct CollectingListener {
    text: Mutex<String>,
    thoughts: Mutex<String>,
}

#[async_trait]
impl TurnStreamListener for CollectingListener {
    async fn on_text_delta(&self, _turn_id: &str, delta: String, replace: bool) {
        let mut g = self.text.lock().await;
        if replace {
            *g = delta;
        } else {
            g.push_str(&delta);
        }
    }

    async fn on_thought_delta(&self, _turn_id: &str, delta: String) {
        self.thoughts.lock().await.push_str(&delta);
    }

    async fn on_trajectory_event(
        &self,
        _turn_id: &str,
        _kind: TrajectoryEventKind,
        _payload: Value,
    ) {
    }

    async fn on_config_options_updated(&self, _options: Vec<DiscoveredConfigOption>) {}
}

fn mock_adapter_config() -> AdapterConfig {
    AdapterConfig {
        extra_env: Default::default(),
        display_name: "Mock Agent".into(),
        command: env!("CARGO_BIN_EXE_mock-acp-agent").into(),
        args: Vec::new(),
        ..Default::default()
    }
}

#[derive(Default)]
struct EphemeralConversationLog(std::sync::Mutex<Vec<(String, String)>>);

impl mh_acp::supervisor::OneOffConversationObserver for EphemeralConversationLog {
    fn created(&self, _: &str, conversation: &str) {
        self.0
            .lock()
            .unwrap()
            .push(("created".into(), conversation.into()));
    }

    fn cleaned(&self, _: &str, conversation: &str) {
        self.0
            .lock()
            .unwrap()
            .push(("cleaned".into(), conversation.into()));
    }
}

#[tokio::test]
async fn codex_read_only_decline_continues_and_cancel_only_reports_the_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let mut adapter = mock_adapter_config();
    // Mark the offline adapter as Codex without invoking a provider binary.
    adapter.args.push("@agentclientprotocol/codex-acp".into());
    let supervisor = AcpSupervisor::new(300);
    let prompt = async |text: &str| {
        supervisor
            .run_ephemeral_prompt(
                &adapter,
                EphemeralPrompt {
                    model: None,
                    effort: None,
                    adapter_id: "codex",
                    cwd: temp.path(),
                    prompt_text: text,
                    timeout: Duration::from_secs(10),
                    read_only: true,
                    fs_isolation: None,
                },
            )
            .await
    };
    let reply = prompt("[MOCK:CODEX_REFUSAL] [MOCK:BWRAP_FAILURE]")
        .await
        .unwrap();
    assert_eq!(reply, "Command declined, continuing without it");
    for (extra, sandbox) in [("", false), ("[MOCK:BWRAP_FAILURE]", true)] {
        let error = prompt(&format!("[MOCK:CODEX_REFUSAL] [MOCK:CANCEL_ONLY] {extra}"))
            .await
            .unwrap_err();
        assert!(matches!(error, AcpError::PermissionDenied(_)), "{error}");
        assert!(error.to_string().contains("Read-only"), "{error}");
        assert_eq!(error.to_string().contains("bwrap"), sandbox, "{error}");
    }
}

#[tokio::test]
async fn one_off_prompt_records_and_deletes_its_native_conversation() {
    let tmp = tempfile::tempdir().unwrap();
    let supervisor = AcpSupervisor::new(300);
    let log = Arc::new(EphemeralConversationLog::default());
    supervisor.set_conversation_observer(log.clone());
    supervisor
        .run_ephemeral_prompt(
            &mock_adapter_config(),
            EphemeralPrompt {
                model: None,
                adapter_id: "mock",
                cwd: tmp.path(),
                effort: None,
                prompt_text: "Review fixture",
                timeout: Duration::from_secs(10),
                read_only: true,
                fs_isolation: None,
            },
        )
        .await
        .unwrap();
    let events = log.0.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "created");
    assert_eq!(events[1].0, "cleaned");
    assert_eq!(events[0].1, events[1].1);
}

#[tokio::test]
async fn utility_prompt_applies_effort_and_retries_rate_limits_with_the_harness_default() {
    let tmp = tempfile::tempdir().unwrap();
    let supervisor = AcpSupervisor::new(300);
    let adapter = mock_adapter_config();
    let prompt = |prompt_text| EphemeralPrompt {
        model: Some("mock-pro"),
        adapter_id: "mock",
        cwd: tmp.path(),
        effort: Some("high"),
        prompt_text,
        timeout: Duration::from_secs(10),
        read_only: true,
        fs_isolation: None,
    };
    let selected = supervisor
        .run_ephemeral_prompt(&adapter, prompt("Review the fixture"))
        .await
        .unwrap();
    assert!(selected.contains("mock-pro:high"), "{selected}");
    let fallback = supervisor
        .run_ephemeral_prompt(&adapter, prompt("[MOCK:429 model=mock-pro]"))
        .await
        .unwrap();
    assert!(fallback.contains("mock-fast:high"), "{fallback}");
}

#[tokio::test]
async fn ephemeral_prompt_enforces_read_only_without_filesystem_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let supervisor = AcpSupervisor::new(300);
    let adapter = mock_adapter_config();
    for (read_only, file) in [(true, "blocked.txt"), (false, "allowed.txt")] {
        supervisor
            .run_ephemeral_prompt(
                &adapter,
                EphemeralPrompt {
                    model: None,
                    adapter_id: "mock",
                    cwd: tmp.path(),
                    effort: None,
                    prompt_text: &format!("[MOCK:WRITE path=\"{file}\" content=\"test\"]"),
                    timeout: Duration::from_secs(10),
                    read_only,
                    fs_isolation: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(tmp.path().join(file).exists(), !read_only);
    }
}

#[tokio::test]
async fn claude_catalog_uses_acp_model_choices_and_falls_back_when_unavailable() {
    let tmp = tempfile::tempdir().unwrap();
    let supervisor = AcpSupervisor::new(300);
    let profile = tmp.path().join("separate-claude");
    let paths = mh_core::AppPaths {
        config_dir: tmp.path().join("config"),
        data_dir: tmp.path().join("data"),
        workspaces_dir: tmp.path().join("workspaces"),
    };
    let mut adapter = AdapterConfig {
        quota_provider: "claude_local".into(),
        profile_dir: Some(profile.clone()),
        ..mock_adapter_config()
    };
    let catalog = supervisor
        .resolve_adapter_catalog("claude", &adapter, false, &paths, None)
        .await;
    assert!(profile.is_dir());
    assert!(catalog.live_catalog);
    assert_eq!(
        catalog
            .models
            .iter()
            .map(|m| m.value.as_str())
            .collect::<Vec<_>>(),
        ["mock-fast", "mock-pro"],
    );
    assert_eq!(catalog.model_details[0].label, "Mock Fast");
    assert!(catalog.model_details[0].is_default);
    assert!(catalog.efforts.iter().any(|choice| choice.value == "high"));

    adapter
        .extra_env
        .insert("MH_TEST_OMIT_MODELS_FOR".into(), "session/new".into());
    let refreshed = supervisor
        .resolve_adapter_catalog("claude", &adapter, true, &paths, None)
        .await;
    assert!(!refreshed.live_catalog);
    assert_eq!(
        refreshed
            .models
            .iter()
            .map(|choice| choice.value.as_str())
            .collect::<Vec<_>>(),
        ["opus", "sonnet", "haiku", "fable"],
    );
}

#[tokio::test]
async fn antigravity_profile_is_verified_by_acp_without_a_token_file() {
    let tmp = tempfile::tempdir().unwrap();
    let command = tmp
        .path()
        .join(format!("agy{}", std::env::consts::EXE_SUFFIX));
    link_mock_antigravity(&command);
    let adapter = AdapterConfig {
        extra_env: Default::default(),
        command: command.to_string_lossy().into_owned(),
        args: vec!["acp".into()],
        quota_provider: "google_local".into(),
        profile_dir: Some(tmp.path().join("separate")),
        ..Default::default()
    };
    let mut config = AppConfig {
        adapters: [("antigravity".into(), adapter.clone())].into(),
        ..Default::default()
    };
    let supervisor = AcpSupervisor::new(300);
    let before = supervisor.adapter_probe_status(&config).await;
    assert!(before[0].installed);
    assert!(!before[0].auth_detected);
    let paths = mh_core::AppPaths {
        config_dir: tmp.path().join("config"),
        data_dir: tmp.path().join("data"),
        workspaces_dir: tmp.path().join("workspaces"),
    };
    supervisor
        .resolve_adapter_catalog("antigravity", &adapter, true, &paths, None)
        .await;
    let verified = supervisor.adapter_probe_status(&config).await;
    assert!(verified[0].auth_detected, "{:?}", verified[0]);
    assert_eq!(
        verified[0].auth_hint,
        "Antigravity sign-in verified for this profile"
    );

    config.adapters.get_mut("antigravity").unwrap().profile_dir =
        Some(tmp.path().join("different-profile"));
    assert!(!supervisor.adapter_probe_status(&config).await[0].auth_detected);
}

#[tokio::test]
async fn antigravity_waits_for_live_model_choices_before_becoming_ready() {
    let tmp = tempfile::tempdir().unwrap();
    let command = tmp
        .path()
        .join(format!("agy{}", std::env::consts::EXE_SUFFIX));
    link_mock_antigravity(&command);
    let adapter = AdapterConfig {
        extra_env: Default::default(),
        command: command.display().to_string(),
        ..mock_adapter_config()
    };
    let supervisor = AcpSupervisor::new(300);
    let callbacks = Arc::new(NoopCallbacks {
        events: Mutex::new(Vec::new()),
        touched: Mutex::new(Vec::new()),
    });
    for (method, existing_acp_session_id) in [
        ("session/new", None),
        ("session/load", Some("saved-session".into())),
    ] {
        let mut spec = MemberSpawnSpec {
            effective_scope: Default::default(),
            fs_isolation: None,
            session_id: "s_agy".into(),
            member_handle: "antigravity".into(),
            adapter_id: "antigravity".into(),
            adapter: adapter.clone(),
            project_root: tmp.path().into(),
            member_worktree: tmp.path().into(),
            skill_read_roots: Vec::new(),
            permission_policy: PermissionPolicy::RequireApproval,
            existing_acp_session_id,
            startup_deadline: None,
            startup_cancel: None,
            extra_env: vec![("MH_TEST_OMIT_MODELS_FOR".into(), method.into())],
            mcp_bridge_spec: None,
            orchestrator_mcp_tools: false,
            rules: Arc::new(RwLock::new(Vec::new())),
        };
        let failed = supervisor
            .get_or_spawn(spec.clone(), callbacks.clone())
            .await;
        match failed {
            Err(AcpError::ModelCatalogUnavailable) => {}
            Err(error) => panic!("{method} failed before the catalog check: {error}"),
            Ok(_) => panic!("{method} accepted an empty catalog"),
        }
        assert_eq!(supervisor.active_process_count().await, 0);
        spec.extra_env.clear();
        assert!(
            supervisor
                .get_or_spawn(spec, callbacks.clone())
                .await
                .is_ok()
        );
        supervisor.retire_member("s_agy", "antigravity").await;
    }
}

fn link_mock_antigravity(command: &std::path::Path) {
    let fixture = env!("CARGO_BIN_EXE_mock-acp-agent");
    #[cfg(unix)]
    std::os::unix::fs::symlink(fixture, command).unwrap();
    #[cfg(windows)]
    std::fs::copy(fixture, command).unwrap();
}

#[tokio::test]
async fn claude_rotation_replaces_an_idle_client_and_resumes_its_conversation() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("claude");
    std::fs::create_dir(&profile).unwrap();
    let file = profile.join(".credentials.json");
    std::fs::write(&file, r#"{"accessToken":"first"}"#).unwrap();
    let sup = AcpSupervisor::new(300);
    let callbacks = Arc::new(NoopCallbacks {
        events: Mutex::new(Vec::new()),
        touched: Mutex::new(Vec::new()),
    });
    let mut spec = MemberSpawnSpec {
        effective_scope: Default::default(),
        fs_isolation: None,
        session_id: "s_auth".into(),
        member_handle: "claude".into(),
        adapter_id: "claude".into(),
        adapter: AdapterConfig {
            quota_provider: "claude_local".into(),
            profile_dir: Some(profile),
            ..mock_adapter_config()
        },
        project_root: tmp.path().into(),
        member_worktree: tmp.path().into(),
        skill_read_roots: Vec::new(),
        permission_policy: PermissionPolicy::RequireApproval,
        existing_acp_session_id: None,
        startup_deadline: None,
        startup_cancel: None,
        extra_env: Vec::new(),
        mcp_bridge_spec: None,
        orchestrator_mcp_tools: false,
        rules: Arc::new(RwLock::new(Vec::new())),
    };
    let first = sup
        .get_or_spawn(spec.clone(), callbacks.clone())
        .await
        .unwrap();
    let session = first.client.acp_session_id.read().await.clone().unwrap();
    spec.existing_acp_session_id = Some(session.clone());
    let same = sup
        .get_or_spawn(spec.clone(), callbacks.clone())
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&first, &same));
    std::fs::write(file, r#"{"accessToken":"second"}"#).unwrap();
    let renewed = sup.get_or_spawn(spec, callbacks).await.unwrap();
    assert!(!Arc::ptr_eq(&first, &renewed));
    assert_eq!(
        renewed.client.acp_session_id.read().await.as_ref(),
        Some(&session)
    );
    sup.retire_member("s_auth", "claude").await;
}

#[tokio::test]
async fn cancellation_interrupts_a_stalled_acp_initialize() {
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("started");
    let (stop, signal) = tokio::sync::watch::channel(0);
    let sup = AcpSupervisor::new(300);
    let spec = MemberSpawnSpec {
        effective_scope: Default::default(),
        fs_isolation: None,
        session_id: "s_acp".into(),
        member_handle: "mock".into(),
        adapter_id: "mock".into(),
        adapter: mock_adapter_config(),
        project_root: tmp.path().to_path_buf(),
        member_worktree: tmp.path().to_path_buf(),
        skill_read_roots: Vec::new(),
        permission_policy: PermissionPolicy::RequireApproval,
        existing_acp_session_id: None,
        startup_deadline: None,
        startup_cancel: Some(signal),
        extra_env: vec![(
            "MH_TEST_STALL_ACP_INITIALIZE".into(),
            marker.display().to_string(),
        )],
        mcp_bridge_spec: None,
        orchestrator_mcp_tools: false,
        rules: Arc::new(RwLock::new(Vec::new())),
    };
    let callbacks = Arc::new(NoopCallbacks {
        events: Mutex::new(Vec::new()),
        touched: Mutex::new(Vec::new()),
    });
    let spawned = sup.get_or_spawn(spec, callbacks);
    let stop_when_started = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !marker.is_file() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        stop.send_replace(1);
    };
    tokio::pin!(spawned);
    tokio::select! {
        _ = &mut spawned => panic!("ACP unexpectedly finished startup"),
        _ = stop_when_started => {}
    }
    let result = tokio::time::timeout(Duration::from_secs(2), spawned)
        .await
        .unwrap();
    assert!(matches!(result, Err(AcpError::Cancelled)));
    assert!(sup.get_discovered_options("s_acp", "mock").await.is_empty());
}

#[tokio::test]
async fn acp_config_options_diff_capture_and_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("wt");
    std::fs::create_dir_all(&wt).unwrap();

    let sup = AcpSupervisor::new(300);
    let cb = Arc::new(NoopCallbacks {
        events: Mutex::new(Vec::new()),
        touched: Mutex::new(Vec::new()),
    });

    let managed = sup
        .get_or_spawn(
            MemberSpawnSpec {
                effective_scope: Default::default(),
                fs_isolation: None,
                session_id: "s_acp".into(),
                member_handle: "mock".into(),
                adapter_id: "mock".into(),
                adapter: mock_adapter_config(),
                project_root: tmp.path().to_path_buf(),
                member_worktree: wt.clone(),
                skill_read_roots: Vec::new(),
                permission_policy: PermissionPolicy::RequireApproval,
                existing_acp_session_id: None,
                startup_deadline: None,
                startup_cancel: None,
                extra_env: vec![("MH_TEST_EMPTY_SET_CONFIG_RESPONSE".into(), "1".into())],
                mcp_bridge_spec: None,
                orchestrator_mcp_tools: false,
                rules: Arc::new(RwLock::new(Vec::new())),
            },
            cb.clone(),
        )
        .await
        .unwrap();

    let opts = sup.get_discovered_options("s_acp", "mock").await;
    assert!(opts.iter().any(|o| o.id == "model"));
    assert!(opts.iter().any(|o| o.id == "reasoning_effort"));

    *managed.active_turn_id.write().await = Some("turn_1".into());
    let (m, e) = managed
        .client
        .apply_model_and_effort(Some("mock-pro"), Some("high"), None)
        .await;
    assert_eq!(m.as_deref(), Some("mock-pro"));
    assert_eq!(e.as_deref(), Some("high"));
    assert_eq!(managed.client.current_model_and_effort().await, (m, e));

    let listener = Arc::new(CollectingListener {
        text: Mutex::new(String::new()),
        thoughts: Mutex::new(String::new()),
    });

    let (_, output) = managed
        .client
        .prompt(
            "turn_1",
            "[MOCK:CHILD_UPDATE] [MOCK:WRITE path=\"src/main.rs\" content=\"fn main() {}\\n\"]",
            listener.clone(),
        )
        .await
        .unwrap();
    *managed.active_turn_id.write().await = None;

    assert!(output.final_text.contains("mock-pro:high"));
    assert!(!output.final_text.contains("Child-only content"));
    assert_eq!(
        sup.get_latest_usage("s_acp", "mock").await,
        Some((17_000, 475_000, Some("mock-pro".into())))
    );
    assert!(wt.join("src/main.rs").exists());
    assert!(
        cb.events
            .lock()
            .await
            .iter()
            .any(|(k, _)| *k == TrajectoryEventKind::Diff)
    );

    // Verify fast cancellation (< 500ms)
    let sup_clone = Arc::clone(&sup);
    let cancel_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        sup_clone.cancel_session("s_acp").await;
    });

    let t0 = Instant::now();
    let res = managed
        .client
        .prompt("turn_2", "[MOCK:SLEEP ms=5000]", listener.clone())
        .await;
    let elapsed = t0.elapsed();
    let _ = cancel_task.await;

    assert!(matches!(res, Err(AcpError::Cancelled)));
    assert!(
        elapsed < Duration::from_millis(600),
        "cancel took {elapsed:?}"
    );

    let shutdown = async {
        tokio::time::sleep(Duration::from_millis(80)).await;
        sup.shutdown_session("s_acp").await;
    };
    let (interrupted, ()) = tokio::join!(
        tokio::time::timeout(
            Duration::from_secs(2),
            managed
                .client
                .prompt("turn_3", "[MOCK:SLEEP ms=5000]", listener)
        ),
        shutdown,
    );
    assert!(matches!(interrupted, Ok(Err(AcpError::Cancelled))));
}

#[tokio::test]
async fn refreshing_claude_credentials_keeps_a_worker_that_is_about_to_start_its_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    std::fs::create_dir(&profile).unwrap();
    let mut adapter = mock_adapter_config();
    adapter.quota_provider = "claude_local".into();
    adapter.profile_dir = Some(profile.clone());
    let sup = AcpSupervisor::new(300);
    let cb = Arc::new(NoopCallbacks {
        events: Mutex::new(Vec::new()),
        touched: Mutex::new(Vec::new()),
    });
    let spawn = |handle: &str| {
        let worktree = tmp.path().join(handle);
        std::fs::create_dir_all(&worktree).unwrap();
        sup.get_or_spawn(
            MemberSpawnSpec {
                effective_scope: Default::default(),
                fs_isolation: None,
                session_id: "s_claim".into(),
                member_handle: handle.into(),
                adapter_id: "mock".into(),
                adapter: adapter.clone(),
                project_root: tmp.path().to_path_buf(),
                member_worktree: worktree,
                skill_read_roots: Vec::new(),
                permission_policy: PermissionPolicy::RequireApproval,
                existing_acp_session_id: None,
                startup_deadline: None,
                startup_cancel: None,
                extra_env: Vec::new(),
                mcp_bridge_spec: None,
                orchestrator_mcp_tools: false,
                rules: Arc::new(RwLock::new(Vec::new())),
            },
            cb.clone(),
        )
    };

    // The caller holds this client but has not recorded its active turn yet,
    // however long acquiring it took.
    let first = spawn("claude").await.unwrap();
    *first.last_used.lock().await -= Duration::from_secs(60);
    std::fs::write(
        profile.join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"expiring","expiresAt":1,"refreshToken":"single-use"}}"#,
    )
    .unwrap();
    let second = spawn("claude-reviewer").await.unwrap();
    assert!(first.client.is_alive().await);
    assert!(second.client.is_alive().await);

    // Periodic and requested hibernation respect the same claim.
    let idle_check = async || {
        for client in [&first, &second] {
            *client.last_used.lock().await -= Duration::from_secs(600);
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    };
    idle_check().await;
    assert!(sup.has_member_client("s_claim", "claude").await);
    assert!(!sup.hibernate_member("s_claim", "claude").await);
    let third = spawn("claude-idle").await.unwrap();
    *third.last_used.lock().await -= Duration::from_secs(600);
    third.begin_turn("turn").await;
    *third.active_turn_id.write().await = None;
    idle_check().await;
    assert!(!sup.has_member_client("s_claim", "claude-idle").await);
    assert!(first.client.is_alive().await);

    // An active turn keeps its worker. A finished one releases it, even while
    // the caller still holds the client. So does a caller that gave up.
    first.begin_turn("turn").await;
    drop(second);
    spawn("claude-writer").await.unwrap();
    assert!(first.client.is_alive().await);
    assert!(!sup.has_member_client("s_claim", "claude-reviewer").await);
    *first.active_turn_id.write().await = None;
    let replacement = spawn("claude-writer").await.unwrap();
    assert!(!first.client.is_alive().await);
    assert!(replacement.client.is_alive().await);
    sup.shutdown_all().await;
}
