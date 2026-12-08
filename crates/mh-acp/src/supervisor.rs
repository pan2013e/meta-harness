use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use mh_core::{
    AdapterConfig, AdapterModelCatalog, AppConfig, ChatImage, ConfigOptionChoice,
    DiscoveredConfigOption, ModelChoiceDetail, PendingPermissionView, PermissionPolicy,
    PermissionRule, TrajectoryEventKind,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdout, Command};
use tokio::sync::{Mutex, RwLock, watch};
use tracing::{debug, info};

use crate::broker::{BrokerCallbacks, MemberBrokerContext, PermissionResolution};
use crate::client::{
    AcpClient, PromptTextOutput, TurnStreamListener, find_option_by_category_or_id,
};
use crate::platform::{
    ProcessTreeGuard, cli_process, find_cli_binary, prepare_isolated_command, resolve_command,
};
use crate::protocol::{McpEnvVar, McpServerSpec, PromptResult, SWITCH_MCP_SERVER_NAME};
use crate::quota::{AdapterProbeStatus, probe_installed_adapters};
use crate::{AcpError, TurnActivity};

#[derive(Debug, Clone)]
pub struct MemberSpawnSpec {
    pub session_id: String,
    pub member_handle: String,
    pub adapter_id: String,
    pub adapter: AdapterConfig,
    pub project_root: PathBuf,
    pub member_worktree: PathBuf,
    pub skill_read_roots: Vec<PathBuf>,
    pub permission_policy: PermissionPolicy,
    pub existing_acp_session_id: Option<String>,
    pub startup_deadline: Option<tokio::time::Instant>,
    pub startup_cancel: Option<watch::Receiver<u64>>,
    pub extra_env: Vec<(String, String)>,
    pub mcp_bridge_spec: Option<McpServerSpec>,
    pub orchestrator_mcp_tools: bool,
    pub effective_scope: mh_core::EffectiveAccessScope,
    pub fs_isolation: Option<crate::FsIsolationPolicy>,
    pub rules: Arc<RwLock<Vec<PermissionRule>>>,
}

pub struct EphemeralPrompt<'a> {
    pub cwd: &'a Path,
    pub effort: Option<&'a str>,
    pub prompt_text: &'a str,
    pub timeout: Duration,
    pub read_only: bool,
    pub fs_isolation: Option<crate::FsIsolationPolicy>,
}

pub struct ManagedMemberClient {
    pub client: Arc<AcpClient>,
    pub active_turn_id: Arc<RwLock<Option<String>>>,
    pub last_used: Mutex<Instant>,
    member_worktree: PathBuf,
    permission_policy: PermissionPolicy,
    approval_provider: Option<&'static str>,
    orchestrator_mcp_tools: bool,
    effective_scope: mh_core::EffectiveAccessScope,
    fs_isolation: Option<crate::FsIsolationPolicy>,
    adapter_id: String,
    profile_dir: Option<PathBuf>,
    outbound_proxy: Option<String>,
    timezone: Option<String>,
    effective_timezone: Option<String>,
    locale: Option<String>,
    proxy_generation: u64,
}

impl ManagedMemberClient {
    pub async fn prompt(
        &self,
        turn_id: &str,
        text: &str,
        images: &[ChatImage],
        listener: Arc<dyn TurnStreamListener>,
        activity: Arc<TurnActivity>,
    ) -> Result<(PromptResult, PromptTextOutput), AcpError> {
        if let Some(provider) = self.approval_provider {
            tokio::time::timeout(
                Duration::from_secs(10),
                self.client.apply_approval_mode(
                    provider,
                    self.permission_policy,
                    self.effective_scope.read_only,
                ),
            )
            .await
            .map_err(|_| AcpError::Timeout("Applying the harness approval mode".into()))??;
        }
        self.client
            .prompt_with_images(turn_id, text, images, listener, activity)
            .await
    }
}

type ClientMap = HashMap<(String, String), Arc<ManagedMemberClient>>;

#[async_trait]
pub trait IdleMemberObserver: Send + Sync {
    async fn member_hibernated(&self, session_id: &str, handle: &str);
}

#[cfg(target_os = "linux")]
struct MemberScope {
    adapter: String,
    scope: Arc<crate::worker_scope::WorkerScope>,
    github_generation: Option<u64>,
}

#[cfg(target_os = "linux")]
struct GitHubScope {
    member: (String, String),
    scope: std::sync::Weak<crate::worker_scope::WorkerScope>,
    exited: watch::Receiver<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgyProfileAuth {
    Verified,
    SignInRequired,
    Unavailable,
}

struct CachedCatalog {
    checked_at: Instant,
    profile_dir: Option<PathBuf>,
    catalog: AdapterModelCatalog,
    agy_auth: Option<AgyProfileAuth>,
    retry_soon: bool,
}

impl CachedCatalog {
    fn is_current(&self, adapter: &AdapterConfig) -> bool {
        let ttl = if self.retry_soon || self.agy_auth == Some(AgyProfileAuth::Unavailable) {
            Duration::from_secs(30)
        } else {
            Duration::from_secs(600)
        };
        self.profile_dir == adapter.profile_dir && self.checked_at.elapsed() < ttl
    }
}

/// Manages lazy spawning, reuse, cancellation, and idle hibernation of ACP agent subprocesses
/// keyed by `(session_id, member_handle)`.
pub struct AcpSupervisor {
    clients: Arc<Mutex<ClientMap>>,
    #[cfg(target_os = "linux")]
    worker_scopes: Mutex<HashMap<(String, String), MemberScope>>,
    #[cfg(target_os = "linux")]
    github_scopes: Mutex<Vec<GitHubScope>>,
    github_launch: RwLock<()>,
    github_generation: std::sync::atomic::AtomicU64,
    closed_sessions: Arc<RwLock<HashSet<String>>>,
    catalog_cache: Mutex<HashMap<String, CachedCatalog>>,
    adapter_activity: Mutex<HashMap<String, Arc<RwLock<()>>>>,
    idle_ttl: Duration,
    idle_observer: OnceLock<Arc<dyn IdleMemberObserver>>,
}

impl AcpSupervisor {
    pub fn new(idle_process_ttl_secs: u64) -> Arc<Self> {
        let sup = Arc::new(Self {
            clients: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(target_os = "linux")]
            worker_scopes: Mutex::default(),
            #[cfg(target_os = "linux")]
            github_scopes: Mutex::default(),
            github_launch: RwLock::new(()),
            github_generation: std::sync::atomic::AtomicU64::new(0),
            closed_sessions: Arc::new(RwLock::new(HashSet::new())),
            catalog_cache: Mutex::new(HashMap::new()),
            adapter_activity: Mutex::new(HashMap::new()),
            idle_ttl: Duration::from_secs(idle_process_ttl_secs.max(30)),
            idle_observer: OnceLock::new(),
        });

        let weak = Arc::downgrade(&sup);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            loop {
                ticker.tick().await;
                let Some(this) = weak.upgrade() else {
                    break;
                };
                this.reap_idle_clients().await;
            }
        });

        sup
    }

    pub fn set_idle_member_observer(&self, observer: Arc<dyn IdleMemberObserver>) {
        let _ = self.idle_observer.set(observer);
    }

    pub async fn get_or_spawn(
        &self,
        spec: MemberSpawnSpec,
        callbacks: Arc<dyn BrokerCallbacks>,
    ) -> Result<Arc<ManagedMemberClient>, AcpError> {
        self.setup_member(spec, callbacks, None, false).await
    }

    pub async fn fork_member(
        &self,
        spec: MemberSpawnSpec,
        source: &str,
    ) -> Result<String, AcpError> {
        let session_id = spec.session_id.clone();
        let member_handle = spec.member_handle.clone();
        let managed = self
            .setup_member(
                spec,
                Arc::new(EphemeralCallbacks::default()),
                Some(source),
                false,
            )
            .await?;
        let forked = managed
            .client
            .acp_session_id
            .read()
            .await
            .clone()
            .ok_or(AcpError::InvalidSessionFork);
        self.retire_member(&session_id, &member_handle).await;
        forked
    }

    pub async fn run_monitor_prompt(
        &self,
        mut spec: MemberSpawnSpec,
        mut cancel: watch::Receiver<u64>,
        model: Option<&str>,
        effort: Option<&str>,
        prompt: &str,
        allows_tool: fn(&str) -> bool,
    ) -> Result<(), AcpError> {
        let session = spec.session_id.clone();
        let caller = spec.member_handle.clone();
        spec.startup_cancel = Some(cancel.clone());
        let result = async {
            let managed = self
                .get_or_spawn(
                    spec,
                    Arc::new(EphemeralCallbacks {
                        allows_tool: Some(allows_tool),
                    }),
                )
                .await?;
            let client = &managed.client;
            *managed.active_turn_id.write().await = Some(caller.clone());
            let execution = async {
                client.apply_monitor_read_only_mode().await?;
                let (applied_model, applied_effort) =
                    client.apply_model_and_effort(model, effort, None).await;
                if (model.is_some() && applied_model.is_none())
                    || (effort.is_some() && applied_effort.is_none())
                {
                    return Err(AcpError::ProcessExited(
                        "The monitor model or reasoning effort is unavailable.".into(),
                    ));
                }
                managed
                    .prompt(
                        &caller,
                        prompt,
                        &[],
                        Arc::new(NoopStreamListener),
                        Arc::new(TurnActivity::default()),
                    )
                    .await?;
                Ok(())
            };
            tokio::select! {
                biased;
                _ = cancel.changed() => {
                    let _ = tokio::time::timeout(Duration::from_millis(200), client.cancel()).await;
                    Err(AcpError::Cancelled)
                }
                result = tokio::time::timeout(Duration::from_secs(180), execution) => {
                    result.map_err(|_| AcpError::Timeout("Progress monitor".into()))?
                }
            }
        }
        .await;
        self.remove_member(&session, &caller).await;
        result
    }

    pub async fn resume_forked_member(
        &self,
        spec: MemberSpawnSpec,
        callbacks: Arc<dyn BrokerCallbacks>,
    ) -> Result<Arc<ManagedMemberClient>, AcpError> {
        self.setup_member(spec, callbacks, None, true).await
    }

    async fn setup_member(
        &self,
        spec: MemberSpawnSpec,
        callbacks: Arc<dyn BrokerCallbacks>,
        fork_source: Option<&str>,
        require_resume: bool,
    ) -> Result<Arc<ManagedMemberClient>, AcpError> {
        let github_generation = spec
            .fs_isolation
            .as_ref()
            .and_then(|policy| policy.github.as_ref())
            .map(|github| github.generation);
        let launch = self.github_launch.read().await;
        if github_generation.is_some()
            && (spec.effective_scope.has_restrictions() || fork_source.is_some())
        {
            return Err(AcpError::PermissionDenied(
                "GitHub access requires an unrestricted turn.".into(),
            ));
        }
        self.check_github_generation(github_generation)?;
        if self.closed_sessions.read().await.contains(&spec.session_id) {
            return Err(AcpError::Cancelled);
        }
        let key = (spec.session_id.clone(), spec.member_handle.clone());
        let proxy_generation = mh_core::outbound_proxy::generation();
        let effective_timezone = mh_core::outbound_proxy::effective_worker_time_zone(
            spec.adapter.timezone.as_deref(),
            spec.adapter.outbound_proxy.as_deref(),
            &mh_core::outbound_proxy::prompt_time_zone_policy(),
        );
        let retired = {
            let mut clients = self.clients.lock().await;
            if let Some(existing) = clients.get(&key)
                && existing.member_worktree == spec.member_worktree
                && existing.permission_policy == spec.permission_policy
                && existing.orchestrator_mcp_tools == spec.orchestrator_mcp_tools
                && existing
                    .effective_scope
                    .same_permissions(&spec.effective_scope)
                && existing.fs_isolation == spec.fs_isolation
                && existing.adapter_id == spec.adapter_id
                && existing.profile_dir == spec.adapter.profile_dir
                && existing.outbound_proxy == spec.adapter.outbound_proxy
                && existing.timezone == spec.adapter.timezone
                && existing.effective_timezone == effective_timezone
                && existing.locale == spec.adapter.locale
                && existing.proxy_generation == proxy_generation
                && existing.client.is_alive().await
            {
                *existing.last_used.lock().await = Instant::now();
                existing
                    .client
                    .update_turn_context(
                        callbacks,
                        spec.rules.read().await.clone(),
                        spec.skill_read_roots,
                    )
                    .await;
                return Ok(Arc::clone(existing));
            }
            clients.remove(&key)
        };
        if let Some(retired) = retired {
            retired.client.shutdown().await;
        }

        let started = Instant::now();
        let (command, mut args) = resolve_adapter_command(&spec.adapter)?;
        let approval_provider =
            crate::approval::acp_provider(&spec.adapter.quota_provider, &command, &args);
        crate::approval::apply_launch_mode(
            &command,
            &mut args,
            spec.permission_policy,
            spec.effective_scope.read_only,
        );
        let mut extra_env = spec.extra_env;
        extra_env.extend(
            spec.adapter
                .extra_env
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        if crate::profile::is_agy(&command) {
            extra_env.push(("AGY_CLI_NONINTERACTIVE_HEADLESS".into(), "true".into()));
        }
        crate::profile::apply_profile(&spec.adapter, &command, &mut args, &mut extra_env).await?;
        extra_env.extend(crate::profile::adapter_network_and_identity_env(
            &spec.adapter,
        ));
        if spec.effective_scope.read_only
            || spec
                .fs_isolation
                .as_ref()
                .is_some_and(|policy| policy.read_only_workspace)
        {
            extra_env.extend(crate::read_only_command::environment());
        }
        let active_turn_id = Arc::new(RwLock::new(None));
        let broker_ctx = MemberBrokerContext {
            session_id: spec.session_id.clone(),
            member_handle: spec.member_handle.clone(),
            project_root: spec.project_root.clone(),
            member_worktree: spec.member_worktree.clone(),
            skill_read_roots: Arc::new(RwLock::new(spec.skill_read_roots.clone())),
            permission_policy: spec.permission_policy,
            active_turn_id: Arc::clone(&active_turn_id),
            rules: spec.rules,
            effective_scope: Arc::new(RwLock::new(spec.effective_scope.clone())),
            fs_isolation: spec.fs_isolation.clone().map(|mut policy| {
                policy.allowed_profile_dir =
                    crate::profile::worker_profile_dir(&spec.adapter, &command, &extra_env);
                policy
            }),
            adapter_outbound_proxy: spec.adapter.outbound_proxy.clone(),
            adapter_identity_env: crate::profile::adapter_identity_env(&spec.adapter),
        };

        #[cfg(target_os = "linux")]
        let scope = if crate::signal_scope::workers_scoped() {
            let executable = std::env::current_exe()?;
            Some(
                self.worker_scope_for_member_with_github(
                    &spec.session_id,
                    &spec.member_handle,
                    &spec.adapter_id,
                    &executable,
                    github_generation,
                )
                .await?,
            )
        } else {
            None
        };
        let client = AcpClient::spawn_in_scope(
            &command,
            &args,
            &spec.member_worktree,
            &extra_env,
            broker_ctx,
            callbacks,
            #[cfg(target_os = "linux")]
            scope.as_ref(),
        )
        .await?;
        drop(launch);

        let mcp_servers = spec.mcp_bridge_spec.into_iter().collect::<Vec<_>>();
        let setup = async {
            let init = client.initialize().await?;
            let initialize_ms = started.elapsed().as_millis();
            let resumed = if let Some(source) = fork_source {
                let fork = &init.agent_capabilities.session_capabilities["fork"];
                if !init.agent_capabilities.load_session
                    || !(fork.is_object() || fork.as_bool() == Some(true))
                {
                    return Err(AcpError::SessionForkUnsupported(
                        spec.adapter.display_name.clone(),
                    ));
                }
                client
                    .fork_session(source, &spec.member_worktree, mcp_servers.clone())
                    .await
                    .map_err(|error| match error {
                        AcpError::Rpc { code: -32601, .. } => {
                            AcpError::SessionForkUnsupported(spec.adapter.display_name.clone())
                        }
                        other => other,
                    })?;
                true
            } else if init.agent_capabilities.load_session
                && let Some(prev_sid) = spec.existing_acp_session_id.as_deref()
            {
                match client
                    .load_session(prev_sid, &spec.member_worktree, mcp_servers.clone())
                    .await
                {
                    Ok(_) => true,
                    Err(error)
                        if require_resume
                            || error.can_retry_startup()
                            || matches!(error, AcpError::AuthenticationRequired) =>
                    {
                        return Err(error);
                    }
                    Err(_) => false,
                }
            } else {
                false
            };
            if !resumed {
                if require_resume {
                    return Err(AcpError::InvalidSessionFork);
                }
                client
                    .new_session(&spec.member_worktree, mcp_servers)
                    .await?;
            }
            debug!(adapter = %spec.adapter_id, initialize_ms, ready_ms = started.elapsed().as_millis(), "ACP session ready");
            Ok::<_, AcpError>(())
        };
        let startup_limit = tokio::time::Instant::now() + Duration::from_secs(60);
        let deadline = spec
            .startup_deadline
            .map_or(startup_limit, |deadline| deadline.min(startup_limit));
        let setup_result = tokio::select! {
            biased;
            _ = async {
                if let Some(mut signal) = spec.startup_cancel.clone() {
                    let _ = signal.changed().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => Err(AcpError::Cancelled),
            result = tokio::time::timeout_at(deadline, setup) => result.unwrap_or_else(|_| {
                Err(AcpError::Timeout(format!(
                    "{} did not initialize an ACP session before the deadline",
                    spec.adapter.display_name
                )))
            }),
        };
        if let Err(error) = setup_result {
            client.shutdown().await;
            return Err(error);
        }

        let managed = Arc::new(ManagedMemberClient {
            client,
            active_turn_id,
            last_used: Mutex::new(Instant::now()),
            member_worktree: spec.member_worktree,
            permission_policy: spec.permission_policy,
            approval_provider,
            orchestrator_mcp_tools: spec.orchestrator_mcp_tools,
            effective_scope: spec.effective_scope,
            fs_isolation: spec.fs_isolation,
            adapter_id: spec.adapter_id,
            profile_dir: spec.adapter.profile_dir,
            outbound_proxy: spec.adapter.outbound_proxy,
            timezone: spec.adapter.timezone,
            effective_timezone,
            locale: spec.adapter.locale,
            proxy_generation,
        });

        let retired = {
            let _launch = self.github_launch.read().await;
            let mut guard = self.clients.lock().await;
            if self.check_github_generation(github_generation).is_err()
                || self.closed_sessions.read().await.contains(&spec.session_id)
                || spec
                    .startup_cancel
                    .as_ref()
                    .is_some_and(|signal| signal.has_changed().unwrap_or(true))
            {
                Err(AcpError::Cancelled)
            } else {
                Ok(guard.insert(key, Arc::clone(&managed)))
            }
        };
        match retired {
            Ok(Some(retired)) => retired.client.shutdown().await,
            Ok(None) => {}
            Err(error) => {
                managed.client.shutdown().await;
                return Err(error);
            }
        }
        Ok(managed)
    }

    pub fn initialize_agent_github_generation(&self, generation: u64) {
        self.github_generation
            .store(generation, std::sync::atomic::Ordering::Release);
    }

    pub fn agent_github_generation(&self) -> Option<u64> {
        let generation = self
            .github_generation
            .load(std::sync::atomic::Ordering::Acquire);
        (generation != 0).then_some(generation)
    }

    fn check_github_generation(&self, generation: Option<u64>) -> Result<(), AcpError> {
        if generation.is_some() && generation != self.agent_github_generation() {
            return Err(AcpError::Cancelled);
        }
        Ok(())
    }

    /// Updating the admission generation fences launches before closing any capable scopes.
    pub async fn update_agent_github_generation(&self, generation: u64) -> Vec<(String, String)> {
        let _launch = self.github_launch.write().await;
        self.initialize_agent_github_generation(generation);
        #[cfg(target_os = "linux")]
        if generation == 0 {
            let affected = {
                let mut scopes = self.github_scopes.lock().await;
                scopes.retain(|entry| !*entry.exited.borrow());
                scopes
                    .iter()
                    .map(|entry| {
                        if let Some(scope) = entry.scope.upgrade() {
                            scope.close();
                        }
                        entry.member.clone()
                    })
                    .collect::<HashSet<_>>()
            };
            self.worker_scopes
                .lock()
                .await
                .retain(|_, member| member.github_generation.is_none());
            let clients = {
                let mut clients = self.clients.lock().await;
                let keys = clients
                    .iter()
                    .filter(|(_, client)| {
                        client
                            .fs_isolation
                            .as_ref()
                            .is_some_and(|policy| policy.github.is_some())
                    })
                    .map(|(key, _)| key.clone())
                    .collect::<Vec<_>>();
                keys.iter()
                    .filter_map(|key| clients.remove(key))
                    .collect::<Vec<_>>()
            };
            for client in clients {
                tokio::spawn(async move { client.client.shutdown().await });
            }
            return affected.into_iter().collect();
        }
        Vec::new()
    }

    pub async fn agent_github_revocation_pending(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            let mut scopes = self.github_scopes.lock().await;
            scopes.retain(|entry| !*entry.exited.borrow());
            self.agent_github_generation().is_none() && !scopes.is_empty()
        }
        #[cfg(not(target_os = "linux"))]
        false
    }

    pub async fn wait_for_agent_github_revocation(&self) {
        #[cfg(target_os = "linux")]
        {
            let exits = self
                .github_scopes
                .lock()
                .await
                .iter()
                .map(|entry| entry.exited.clone())
                .collect::<Vec<_>>();
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                for mut exit in exits {
                    let _ = exit.wait_for(|exited| *exited).await;
                }
            })
            .await;
        }
    }

    pub async fn get_discovered_options(
        &self,
        session_id: &str,
        member_handle: &str,
    ) -> Vec<DiscoveredConfigOption> {
        let guard = self.clients.lock().await;
        if let Some(m) = guard.get(&(session_id.to_string(), member_handle.to_string())) {
            m.client.config_options.read().await.clone()
        } else {
            Vec::new()
        }
    }

    pub async fn get_latest_usage(
        &self,
        session_id: &str,
        member_handle: &str,
    ) -> Option<(u64, u64, Option<String>)> {
        let guard = self.clients.lock().await;
        if let Some(m) = guard.get(&(session_id.to_string(), member_handle.to_string())) {
            m.client.latest_usage.read().await.clone()
        } else {
            None
        }
    }

    pub async fn adapter_activity(&self, id: &str) -> Arc<RwLock<()>> {
        Arc::clone(
            self.adapter_activity
                .lock()
                .await
                .entry(id.to_string())
                .or_default(),
        )
    }

    pub async fn retire_member(&self, session_id: &str, handle: &str) {
        let removed = self
            .clients
            .lock()
            .await
            .remove(&(session_id.into(), handle.into()));
        if let Some(member) = removed {
            member.client.shutdown().await;
        }
    }

    pub async fn remove_member(&self, session_id: &str, handle: &str) {
        self.retire_member(session_id, handle).await;
        #[cfg(target_os = "linux")]
        self.worker_scopes
            .lock()
            .await
            .remove(&(session_id.into(), handle.into()));
    }

    pub async fn retire_adapter(&self, adapter_id: &str) {
        let removed = {
            let mut clients = self.clients.lock().await;
            let keys: Vec<_> = clients
                .iter()
                .filter(|(_, member)| member.adapter_id == adapter_id)
                .map(|(key, _)| key.clone())
                .collect();
            keys.into_iter()
                .filter_map(|key| clients.remove(&key))
                .collect::<Vec<_>>()
        };
        for member in removed {
            member.client.shutdown().await;
        }
        #[cfg(target_os = "linux")]
        self.worker_scopes
            .lock()
            .await
            .retain(|_, member| member.adapter != adapter_id);
    }

    pub async fn invalidate_catalog(&self, adapter_id: &str) {
        self.catalog_cache.lock().await.remove(adapter_id);
    }

    pub async fn adapter_probe_status(&self, config: &AppConfig) -> Vec<AdapterProbeStatus> {
        let mut probes = probe_installed_adapters(config);
        let cached = self.catalog_cache.lock().await;
        for probe in probes.iter_mut().filter(|probe| probe.installed) {
            let Some(entry) = cached.get(&probe.adapter_id) else {
                continue;
            };
            if !entry.is_current(&config.adapters[&probe.adapter_id]) {
                continue;
            }
            match entry.agy_auth {
                Some(AgyProfileAuth::Verified) => {
                    probe.auth_detected = true;
                    probe.auth_required = false;
                    probe.auth_hint = "Antigravity sign-in verified for this profile".into();
                }
                Some(AgyProfileAuth::SignInRequired) => {
                    probe.auth_detected = false;
                    probe.auth_required = true;
                    probe.auth_hint = "Antigravity requires sign-in for this profile".into();
                }
                Some(AgyProfileAuth::Unavailable) => {
                    probe.auth_hint =
                        "Antigravity could not verify this profile. Refresh to retry.".into();
                }
                None => {}
            }
        }
        probes
    }

    pub async fn model_default_effort(&self, adapter_id: &str, model: &str) -> Option<String> {
        let lookup = |catalog: &AdapterModelCatalog| {
            catalog
                .model_details
                .iter()
                .find(|entry| entry.value.eq_ignore_ascii_case(model))
                .and_then(|entry| entry.default_effort.clone())
        };
        let cache = self.catalog_cache.lock().await;
        if let Some(entry) = cache.get(adapter_id) {
            lookup(&entry.catalog)
        } else {
            lookup(&builtin_adapter_catalog(adapter_id))
        }
    }

    /// Runs a short-lived ephemeral ACP turn (used for low-effort utility passes such as
    /// automatic session title generation) without disturbing active conversation clients.
    pub async fn run_ephemeral_prompt(
        &self,
        adapter: &AdapterConfig,
        prompt: EphemeralPrompt<'_>,
    ) -> Result<String, AcpError> {
        self.run_ephemeral(adapter, prompt, false)
            .await
            .map(|result| result.0)
    }

    pub async fn native_fork_available(
        &self,
        adapter: &AdapterConfig,
        cwd: &Path,
        fs_isolation: Option<crate::FsIsolationPolicy>,
    ) -> bool {
        self.run_ephemeral(
            adapter,
            EphemeralPrompt {
                cwd,
                effort: None,
                prompt_text: "",
                timeout: Duration::from_secs(8),
                read_only: true,
                fs_isolation,
            },
            true,
        )
        .await
        .is_ok_and(|(_, fork)| fork)
    }

    async fn run_ephemeral(
        &self,
        adapter: &AdapterConfig,
        prompt: EphemeralPrompt<'_>,
        initialize_only: bool,
    ) -> Result<(String, bool), AcpError> {
        let EphemeralPrompt {
            cwd,
            effort,
            prompt_text,
            timeout,
            read_only,
            mut fs_isolation,
        } = prompt;
        let (command, mut args) = resolve_adapter_command(adapter)?;
        crate::approval::apply_launch_mode(
            &command,
            &mut args,
            PermissionPolicy::RequireApproval,
            read_only,
        );
        let mut extra_env: Vec<_> = adapter
            .extra_env
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        crate::profile::apply_profile(adapter, &command, &mut args, &mut extra_env).await?;
        extra_env.extend(crate::profile::adapter_network_and_identity_env(adapter));
        if let Some(policy) = &mut fs_isolation {
            policy.read_only_workspace |= read_only;
            policy.allowed_profile_dir =
                crate::profile::worker_profile_dir(adapter, &command, &extra_env);
        }
        let effective_scope = mh_core::EffectiveAccessScope::resolve(
            &mh_core::AccessScopeSpec {
                read_only,
                ..Default::default()
            },
            &Default::default(),
        )
        .map_err(|error| AcpError::PermissionDenied(error.to_string()))?;
        let active_turn_id = Arc::new(RwLock::new(Some("ephemeral_title".to_string())));
        let broker_ctx = MemberBrokerContext {
            effective_scope: Arc::new(RwLock::new(effective_scope)),
            fs_isolation,
            session_id: "ephemeral".into(),
            member_handle: "orchestrator".into(),
            project_root: cwd.to_path_buf(),
            member_worktree: cwd.to_path_buf(),
            skill_read_roots: Arc::new(RwLock::new(Vec::new())),
            permission_policy: PermissionPolicy::RequireApproval,
            active_turn_id,
            rules: Arc::new(RwLock::new(Vec::new())),
            adapter_outbound_proxy: adapter.outbound_proxy.clone(),
            adapter_identity_env: crate::profile::adapter_identity_env(adapter),
        };
        let callbacks = Arc::new(EphemeralCallbacks::default());
        #[cfg(target_os = "linux")]
        let scope = crate::signal_scope::workers_scoped()
            .then(|| crate::worker_scope::WorkerScope::start(&std::env::current_exe()?))
            .transpose()?
            .map(Arc::new);
        let client = AcpClient::spawn_in_scope(
            &command,
            &args,
            cwd,
            &extra_env,
            broker_ctx,
            callbacks,
            #[cfg(target_os = "linux")]
            scope.as_ref(),
        )
        .await?;
        let listener = Arc::new(NoopStreamListener);
        let res = tokio::time::timeout(timeout, async {
            let init = client.initialize().await?;
            let fork = &init.agent_capabilities.session_capabilities["fork"];
            let fork = init.agent_capabilities.load_session
                && (fork.is_object() || fork.as_bool() == Some(true));
            if initialize_only {
                return Ok((String::new(), fork));
            }
            client.new_session(cwd, Vec::new()).await?;
            if read_only
                && let Some(provider) =
                    crate::approval::acp_provider(&adapter.quota_provider, &command, &args)
            {
                client
                    .apply_approval_mode(provider, PermissionPolicy::RequireApproval, true)
                    .await?;
            }
            if effort.is_some() {
                let _ = client.apply_model_and_effort(None, effort, None).await;
            }
            let (_, out) = client
                .prompt("ephemeral_title", prompt_text, listener)
                .await?;
            Ok::<_, AcpError>((out.final_text, fork))
        })
        .await;
        client.shutdown().await;
        match res {
            Ok(inner) => inner,
            Err(_) => Err(AcpError::Timeout("ephemeral prompt timed out".into())),
        }
    }

    pub async fn cancel_session(&self, session_id: &str) {
        let targets: Vec<Arc<ManagedMemberClient>> = {
            let guard = self.clients.lock().await;
            guard
                .iter()
                .filter(|((sid, _), _)| sid == session_id)
                .map(|(_, m)| Arc::clone(m))
                .collect()
        };
        for m in targets {
            let _ = m.client.cancel().await;
        }
    }

    pub async fn shutdown_session(&self, session_id: &str) {
        self.closed_sessions
            .write()
            .await
            .insert(session_id.to_string());
        self.reset_session_clients(session_id).await;
        #[cfg(target_os = "linux")]
        self.worker_scopes
            .lock()
            .await
            .retain(|(id, _), _| id != session_id);
    }

    pub async fn reopen_session(&self, session_id: &str) {
        self.closed_sessions.write().await.remove(session_id);
    }

    pub async fn forget_session(&self, session_id: &str) {
        self.closed_sessions.write().await.remove(session_id);
    }

    /// Nonblocking query for use while the switch owns its runtime map.
    pub fn session_has_acp_clients(&self, session_id: &str) -> bool {
        self.clients.try_lock().map_or(true, |clients| {
            clients.keys().any(|(id, _)| id == session_id)
        })
    }

    /// The supervisor owns detached scopes independently of switch runtimes.
    /// Workspace maintenance keeps their checkouts available until shutdown.
    pub fn session_has_worker_scope(&self, session_id: &str) -> bool {
        #[cfg(target_os = "linux")]
        {
            if self.github_scopes.try_lock().map_or(true, |scopes| {
                scopes
                    .iter()
                    .any(|entry| entry.member.0 == session_id && !*entry.exited.borrow())
            }) {
                return true;
            }
            self.worker_scopes.try_lock().map_or(true, |mut scopes| {
                scopes.retain(|(id, _), member| id != session_id || member.scope.alive());
                scopes.keys().any(|(id, _)| id == session_id)
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = session_id;
            false
        }
    }

    #[cfg(target_os = "linux")]
    #[doc(hidden)]
    pub async fn worker_scope_for_member(
        &self,
        session_id: &str,
        handle: &str,
        adapter: &str,
        executable: &Path,
        github_generation: Option<u64>,
    ) -> Result<Arc<crate::worker_scope::WorkerScope>, AcpError> {
        let _launch = self.github_launch.read().await;
        self.check_github_generation(github_generation)?;
        self.worker_scope_for_member_with_github(
            session_id,
            handle,
            adapter,
            executable,
            github_generation,
        )
        .await
    }

    #[cfg(target_os = "linux")]
    async fn worker_scope_for_member_with_github(
        &self,
        session_id: &str,
        handle: &str,
        adapter: &str,
        executable: &Path,
        github_generation: Option<u64>,
    ) -> Result<Arc<crate::worker_scope::WorkerScope>, AcpError> {
        let sessions = self.closed_sessions.read().await;
        if sessions.contains(session_id) {
            return Err(AcpError::Cancelled);
        }
        let key = (session_id.to_owned(), handle.to_owned());
        let mut scopes = self.worker_scopes.lock().await;
        if let Some(member) = scopes.get(&key)
            && member.adapter == adapter
            && member.github_generation == github_generation
            && member.scope.alive()
        {
            return Ok(Arc::clone(&member.scope));
        }
        if let Some(previous) = scopes.get(&key)
            && previous.github_generation.is_some()
            && !previous.scope.exited()
        {
            previous.scope.close();
            tokio::time::timeout(Duration::from_secs(5), previous.scope.wait_for_exit())
                .await
                .map_err(|_| {
                    AcpError::Timeout("Stopping a previously authorized GitHub worker scope".into())
                })??;
        }
        let scope = Arc::new(crate::worker_scope::WorkerScope::start(executable)?);
        if github_generation.is_some() {
            let mut authorized = self.github_scopes.lock().await;
            authorized.retain(|entry| !*entry.exited.borrow());
            authorized.push(GitHubScope {
                member: key.clone(),
                scope: Arc::downgrade(&scope),
                exited: scope.exit_signal(),
            });
        }
        scopes.insert(
            key,
            MemberScope {
                adapter: adapter.to_owned(),
                scope: Arc::clone(&scope),
                github_generation,
            },
        );
        Ok(scope)
    }

    /// Shuts down active ACP child processes for `session_id` without marking the
    /// session permanently closed (used for context compaction).
    pub async fn reset_session_clients(&self, session_id: &str) {
        let removed: Vec<Arc<ManagedMemberClient>> = {
            let mut guard = self.clients.lock().await;
            let keys: Vec<(String, String)> = guard
                .keys()
                .filter(|(sid, _)| sid == session_id)
                .cloned()
                .collect();
            keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
        };
        for m in removed {
            m.client.shutdown().await;
        }
    }

    /// Resolves and caches model choices for the selected harness profile.
    pub async fn resolve_adapter_catalog(
        &self,
        adapter_id: &str,
        adapter: &AdapterConfig,
        refresh: bool,
        remote_paths: Option<(&mh_core::AppPaths, &Path)>,
    ) -> AdapterModelCatalog {
        {
            let cache = self.catalog_cache.lock().await;
            if !refresh
                && let Some(entry) = cache.get(adapter_id)
                && entry.is_current(adapter)
            {
                return entry.catalog.clone();
            }
        }

        let mut catalog = builtin_adapter_catalog(adapter_id);
        let mut agy_auth = None;
        let mut retry_soon = false;
        let Ok(_activity) = self.adapter_activity(adapter_id).await.try_read_owned() else {
            return catalog;
        };
        if adapter.quota_provider == "codex_local" && adapter.enabled {
            if let Some(live) = probe_codex_models(adapter).await {
                catalog = live;
                catalog.adapter_id = adapter_id.to_string();
            }
            if let Some(cfg_model) = read_codex_configured_model(adapter.profile_dir.as_deref())
                && !catalog
                    .models
                    .iter()
                    .any(|m| m.value.eq_ignore_ascii_case(&cfg_model))
            {
                catalog.models.insert(
                    0,
                    ConfigOptionChoice {
                        value: cfg_model.clone(),
                        label: cfg_model.clone(),
                    },
                );
                catalog.model_details.insert(
                    0,
                    ModelChoiceDetail {
                        value: cfg_model.clone(),
                        label: cfg_model,
                        description: "Configured in the Codex profile".into(),
                        is_default: false,
                        default_effort: None,
                        supported_efforts: catalog.efforts.clone(),
                    },
                );
            }
        }
        if adapter.quota_provider == "claude_local" && adapter.enabled {
            if let Ok(Some(live)) = probe_claude_catalog(
                adapter,
                adapter_id,
                catalog.default_context_window,
                remote_paths,
            )
            .await
            {
                catalog = live;
            } else {
                debug!(adapter_id, "Claude model catalog unavailable");
                retry_soon = true;
            }
        }
        if adapter.quota_provider == "google_local"
            && let Ok((command, args)) = resolve_adapter_command(adapter)
            && crate::profile::is_agy(&command)
        {
            let live = if adapter.profile_dir.is_some() {
                match probe_agy_profile_catalog(adapter, adapter_id, &command, args).await {
                    Ok(live) => {
                        agy_auth = Some(AgyProfileAuth::Verified);
                        live
                    }
                    Err(AcpError::AuthenticationRequired) => {
                        agy_auth = Some(AgyProfileAuth::SignInRequired);
                        None
                    }
                    Err(_) => {
                        agy_auth = Some(AgyProfileAuth::Unavailable);
                        None
                    }
                }
            } else {
                let agy_env = crate::profile::adapter_network_and_identity_env(adapter);
                crate::antigravity::run_agy(&command, None, &agy_env, &["models"])
                    .await
                    .and_then(|output| crate::antigravity::model_catalog(&output, adapter_id))
            };
            if let Some(live) = live {
                catalog = live;
            }
        }

        self.catalog_cache.lock().await.insert(
            adapter_id.to_string(),
            CachedCatalog {
                checked_at: Instant::now(),
                profile_dir: adapter.profile_dir.clone(),
                catalog: catalog.clone(),
                agy_auth,
                retry_soon,
            },
        );
        catalog
    }

    pub async fn shutdown_all(&self) {
        let removed: Vec<Arc<ManagedMemberClient>> = {
            let mut guard = self.clients.lock().await;
            guard.drain().map(|(_, m)| m).collect()
        };
        for m in removed {
            m.client.shutdown().await;
        }
        #[cfg(target_os = "linux")]
        self.worker_scopes.lock().await.clear();
    }

    pub async fn active_process_count(&self) -> usize {
        self.clients.lock().await.len()
    }

    pub async fn has_member_client(&self, session_id: &str, handle: &str) -> bool {
        self.clients
            .lock()
            .await
            .contains_key(&(session_id.to_owned(), handle.to_owned()))
    }

    async fn reap_idle_clients(&self) {
        let mut to_shutdown = Vec::new();
        {
            let mut guard = self.clients.lock().await;
            let now = Instant::now();
            let mut remove_keys = Vec::new();
            for (k, m) in guard.iter() {
                let busy = m.active_turn_id.read().await.is_some();
                if !busy && now.duration_since(*m.last_used.lock().await) > self.idle_ttl {
                    remove_keys.push(k.clone());
                }
            }
            for k in remove_keys {
                if let Some(m) = guard.remove(&k) {
                    to_shutdown.push((k, m));
                }
            }
        }

        for ((sid, handle), m) in to_shutdown {
            self.finish_hibernation(&sid, &handle, m).await;
        }
    }

    pub async fn hibernate_member(&self, session_id: &str, member: &str) -> bool {
        let client = {
            let key = (session_id.to_owned(), member.to_owned());
            let mut clients = self.clients.lock().await;
            if let Some(client) = clients.get(&key)
                && client.active_turn_id.read().await.is_none()
            {
                clients.remove(&key)
            } else {
                None
            }
        };
        if let Some(client) = client {
            self.finish_hibernation(session_id, member, client).await;
            true
        } else {
            false
        }
    }

    async fn finish_hibernation(
        &self,
        session_id: &str,
        handle: &str,
        member: Arc<ManagedMemberClient>,
    ) {
        info!("hibernating idle ACP client {session_id}/{handle}");
        member.client.shutdown().await;
        if let Some(observer) = self.idle_observer.get() {
            observer.member_hibernated(session_id, handle).await;
        }
    }
}

async fn probe_claude_catalog(
    adapter: &AdapterConfig,
    adapter_id: &str,
    default_context_window: u64,
    remote_paths: Option<(&mh_core::AppPaths, &Path)>,
) -> Result<Option<AdapterModelCatalog>, AcpError> {
    let (command, mut args) = resolve_adapter_command(adapter)?;
    let temp = tempfile::tempdir()?;
    let cwd = dunce::canonicalize(temp.path())?;
    let mut env: Vec<_> = adapter
        .extra_env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    crate::profile::apply_profile(adapter, &command, &mut args, &mut env).await?;
    env.extend(crate::profile::adapter_network_and_identity_env(adapter));
    let fs_isolation = remote_paths.map(|(paths, root)| crate::FsIsolationPolicy {
        read_only_workspace: true,
        workspace_root: cwd.clone(),
        workspace_boundaries: vec![root.to_path_buf(), paths.workspaces_dir.clone()],
        writable_worktree: None,
        git_common_dir: None,
        allowed_profile_dir: crate::profile::worker_profile_dir(adapter, &command, &env),
        ssh_config_dir: None,
        data_dir: paths.data_dir.clone(),
        worktree_git_dir: None,
        worker_git: None,
        github: None,
        tool_cache: None,
    });
    #[cfg(target_os = "linux")]
    let scope = fs_isolation
        .is_some()
        .then(|| crate::worker_scope::WorkerScope::start(&std::env::current_exe()?))
        .transpose()?
        .map(Arc::new);
    let client = AcpClient::spawn_in_scope(
        &command,
        &args,
        &cwd,
        &env,
        catalog_probe_context(adapter, adapter_id, &cwd, fs_isolation),
        Arc::new(EphemeralCallbacks::default()),
        #[cfg(target_os = "linux")]
        scope.as_ref(),
    )
    .await?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        client.initialize().await?;
        client.new_session(&cwd, Vec::new()).await?;
        let options = client.config_options.read().await;
        Ok::<_, AcpError>(claude_catalog(&options, adapter_id, default_context_window))
    })
    .await;
    client.shutdown().await;
    result.map_err(|_| AcpError::Timeout("Claude model discovery".into()))?
}

fn claude_catalog(
    options: &[DiscoveredConfigOption],
    adapter_id: &str,
    default_context_window: u64,
) -> Option<AdapterModelCatalog> {
    let model = find_option_by_category_or_id(options, &["model"], &["model"])?;
    if model.choices.is_empty() {
        return None;
    }
    let efforts: Vec<_> = find_option_by_category_or_id(
        options,
        &["thought_level", "reasoning_effort"],
        &["reasoning_effort", "thought_level", "effort"],
    )
    .into_iter()
    .flat_map(|option| &option.choices)
    .filter(|choice| choice.value != "default")
    .cloned()
    .collect();
    // The picker already exposes the harness default as an unset model preference.
    let models: Vec<_> = model
        .choices
        .iter()
        .filter(|choice| choice.value != "default")
        .cloned()
        .collect();
    let model_details = models
        .iter()
        .map(|choice| {
            let is_default = model.current_value.as_deref() == Some(choice.value.as_str());
            ModelChoiceDetail {
                value: choice.value.clone(),
                label: choice.label.clone(),
                description: String::new(),
                is_default,
                default_effort: None,
                supported_efforts: if is_default {
                    efforts.clone()
                } else {
                    Vec::new()
                },
            }
        })
        .collect();
    Some(AdapterModelCatalog {
        adapter_id: adapter_id.to_string(),
        models,
        model_details,
        efforts,
        default_context_window,
    })
}

async fn probe_agy_profile_catalog(
    adapter: &AdapterConfig,
    adapter_id: &str,
    command: &str,
    mut args: Vec<String>,
) -> Result<Option<AdapterModelCatalog>, AcpError> {
    // Windows agy can authenticate through Credential Manager without a profile token file.
    let temp = tempfile::tempdir()?;
    let mut env = vec![
        ("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into()),
        ("AGY_CLI_NONINTERACTIVE_HEADLESS".into(), "true".into()),
    ];
    crate::profile::apply_profile(adapter, command, &mut args, &mut env).await?;
    env.extend(crate::profile::adapter_network_and_identity_env(adapter));
    let cwd = temp.path();
    let client = AcpClient::spawn(
        command,
        &args,
        cwd,
        &env,
        catalog_probe_context(adapter, adapter_id, cwd, None),
        Arc::new(EphemeralCallbacks::default()),
    )
    .await?;
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        client.initialize().await?;
        client.new_session(cwd, Vec::new()).await
    })
    .await;
    client.shutdown().await;
    let response =
        result.map_err(|_| AcpError::Timeout("Antigravity profile verification".into()))??;
    let catalog = response.models.and_then(|models| {
        let rows = models
            .get("availableModels")?
            .as_array()?
            .iter()
            .filter_map(|model| {
                Some(format!(
                    "{}\t{}",
                    model.get("modelId")?.as_str()?,
                    model.get("name")?.as_str()?
                ))
            })
            .collect::<Vec<_>>()
            .join("\n");
        crate::antigravity::model_catalog(&rows, adapter_id)
    });
    Ok(catalog)
}

fn catalog_probe_context(
    adapter: &AdapterConfig,
    adapter_id: &str,
    cwd: &Path,
    fs_isolation: Option<crate::FsIsolationPolicy>,
) -> MemberBrokerContext {
    MemberBrokerContext {
        effective_scope: Default::default(),
        fs_isolation,
        session_id: "catalog".into(),
        member_handle: adapter_id.into(),
        project_root: cwd.to_path_buf(),
        member_worktree: cwd.to_path_buf(),
        skill_read_roots: Arc::new(RwLock::new(Vec::new())),
        permission_policy: PermissionPolicy::RequireApproval,
        active_turn_id: Arc::new(RwLock::new(None)),
        rules: Arc::new(RwLock::new(Vec::new())),
        adapter_outbound_proxy: adapter.outbound_proxy.clone(),
        adapter_identity_env: crate::profile::adapter_identity_env(adapter),
    }
}

fn format_effort_label(val: &str) -> String {
    match val.to_ascii_lowercase().as_str() {
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "xhigh" => "Extra High".into(),
        "max" => "Max".into(),
        "ultra" => "Ultra".into(),
        other => other.to_string(),
    }
}

pub(crate) fn codex_model_command(adapter: &AdapterConfig) -> Option<Command> {
    if let Some(override_path) = std::env::var_os("CODEX_PATH")
        .and_then(|path| path.into_string().ok())
        .filter(|path| !path.is_empty())
    {
        return find_cli_binary(&override_path).as_deref().map(cli_process);
    }
    if let Ok((launcher, _)) = resolve_adapter_command(adapter) {
        let launcher = PathBuf::from(launcher);
        let actual = dunce::canonicalize(&launcher).unwrap_or_else(|_| launcher.clone());
        let bundled = actual
            .ancestors()
            .chain(launcher.ancestors())
            .find_map(|parent| {
                let node_modules = if parent
                    .file_name()
                    .is_some_and(|name| name == "node_modules")
                {
                    parent.to_path_buf()
                } else {
                    parent.join("node_modules")
                };
                [
                    node_modules.join(
                        "@agentclientprotocol/codex-acp/node_modules/@openai/codex/bin/codex.js",
                    ),
                    node_modules.join("@openai/codex/bin/codex.js"),
                ]
                .into_iter()
                .find(|entry| entry.is_file())
            });
        if let Some(bundle) = bundled
            && let Some(node) = find_cli_binary("node")
        {
            let mut command = Command::new(node);
            command.arg(dunce::simplified(&bundle));
            return Some(command);
        }
    }
    find_cli_binary("codex").as_deref().map(cli_process)
}

async fn read_rpc_result(
    lines: &mut Lines<BufReader<ChildStdout>>,
    id: i64,
) -> Result<Value, AcpError> {
    while let Some(line) = lines.next_line().await? {
        if let Ok(mut frame) = serde_json::from_str::<Value>(&line)
            && frame.get("id").and_then(Value::as_i64) == Some(id)
        {
            if let Some(error) = frame.get("error") {
                return Err(AcpError::Rpc {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(-32000),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Harness request failed")
                        .to_string(),
                    data: error.get("data").cloned(),
                });
            }
            if let Some(result) = frame.get_mut("result") {
                return Ok(result.take());
            }
        }
    }
    Err(AcpError::ProcessExited("Harness returned no result".into()))
}

fn codex_app_server_command(adapter: &AdapterConfig, profile: Option<&Path>) -> Option<Command> {
    let mut cmd = codex_model_command(adapter)?;
    crate::worker_process::strip_ambient_credentials(cmd.as_std_mut());
    if let Some(profile) = profile {
        cmd.env("CODEX_HOME", dunce::simplified(profile));
    }
    cmd.args(["app-server", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    prepare_isolated_command(&mut cmd);
    crate::profile::apply_adapter_command_env(&mut cmd, adapter);
    Some(cmd)
}

#[derive(Debug, Clone, Copy)]
pub enum HarnessConversationAction {
    Archive,
    Restore,
    Delete,
}

pub async fn update_harness_conversations(
    adapter: &AdapterConfig,
    action: HarnessConversationAction,
    references: &[String],
) -> bool {
    let mut profiles = HashMap::<Option<PathBuf>, HashSet<String>>::new();
    let mut complete = true;
    for reference in references {
        if let Some((profile, thread_id)) = crate::profile::stored_profile_session(reference) {
            profiles.entry(profile).or_default().insert(thread_id);
        } else {
            complete = false;
        }
    }
    for (profile, thread_ids) in profiles {
        let result =
            change_profile_conversations(adapter, profile.as_deref(), action, thread_ids).await;
        if let Err(error) = result {
            tracing::warn!(?action, adapter = %adapter.display_name, %error, "Could not update all recorded conversations");
            complete = false;
        }
    }
    complete
}

async fn change_profile_conversations(
    adapter: &AdapterConfig,
    profile: Option<&Path>,
    action: HarnessConversationAction,
    thread_ids: HashSet<String>,
) -> Result<(), AcpError> {
    if adapter.quota_provider == "google_local" {
        let (command, args) = resolve_adapter_command(adapter)?;
        if matches!(action, HarnessConversationAction::Delete)
            && crate::profile::is_agy(&command)
            && args.first().is_some_and(|arg| arg == "acp")
            && !args.iter().any(|arg| {
                matches!(
                    arg.split('=').next(),
                    Some("--gemini-dir" | "--gemini_dir" | "--app-data-dir" | "--app_data_dir")
                )
            })
        {
            let extra_env = crate::profile::adapter_network_and_identity_env(adapter);
            return crate::antigravity::delete_conversations(
                &command,
                profile,
                &extra_env,
                &thread_ids,
            )
            .await;
        }
        return Err(AcpError::InvalidProfile(
            "The configured Google harness does not support this conversation operation.".into(),
        ));
    }
    let codex = adapter.quota_provider == "codex_local";
    let mut cmd = if codex {
        codex_app_server_command(adapter, profile)
            .ok_or_else(|| AcpError::CommandNotFound("codex".into()))?
    } else {
        let (command, args) = resolve_adapter_command(adapter)?;
        let (executable, args) = resolve_command(&command, &args)?;
        let mut cmd = Command::new(executable);
        crate::worker_process::strip_ambient_credentials(cmd.as_std_mut());
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(profile) = profile {
            cmd.env("CLAUDE_CONFIG_DIR", dunce::simplified(profile));
        }
        prepare_isolated_command(&mut cmd);
        crate::profile::apply_adapter_command_env(&mut cmd, adapter);
        cmd
    };
    let mut child = cmd.spawn()?;
    let mut guard = ProcessTreeGuard::attach(&child);
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| AcpError::ProcessExited("Missing harness stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AcpError::ProcessExited("Missing harness stdout".into()))?;
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        let mut lines = BufReader::new(stdout).lines();
        if codex {
            stdin.write_all(crate::protocol::CODEX_APP_SERVER_INITIALIZE.as_bytes()).await?;
        } else {
            // Request only the Claude adapter's documented archive extension on this connection.
            let initialize = json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
                "protocolVersion":1,
                "clientInfo":{"name":"meta-harness", "version":env!("CARGO_PKG_VERSION")},
                "clientCapabilities":{"_meta":{"jetbrains":{"air":{"version":1,"capabilities":["sessionIndex"]}}}}
            }});
            stdin.write_all(format!("{initialize}\n").as_bytes()).await?;
        }
        let initialized = read_rpc_result(&mut lines, 1).await?;
        if codex {
            stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n").await?;
        }
        let (method, id_field) = conversation_method(codex, action, &initialized).ok_or_else(|| AcpError::Rpc {
            code: -32601, message: "Harness did not advertise session archive support".into(), data: None,
        })?;

        let mut failure = None;
        for (id, thread_id) in (2..).zip(thread_ids) {
            let request =
                json!({"jsonrpc":"2.0", "id":id, "method":method, "params":{(id_field):thread_id}});
            stdin.write_all(format!("{request}\n").as_bytes()).await?;
            if let Err(error) = read_rpc_result(&mut lines, id).await {
                if matches!(error, AcpError::Rpc { code: -32601, .. }) {
                    return Err(error);
                }
                failure = Some(error);
            }
        }
        failure.map_or(Ok(()), Err)
    })
    .await;
    guard.kill_tree();
    let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
    result.unwrap_or_else(|_| {
        Err(AcpError::Timeout(
            "Harness session lifecycle request".into(),
        ))
    })
}

fn conversation_method(
    codex: bool,
    action: HarnessConversationAction,
    initialized: &Value,
) -> Option<(&'static str, &'static str)> {
    use HarnessConversationAction::{Archive, Delete, Restore};
    if codex {
        return Some((
            match action {
                Archive => "thread/archive",
                Restore => "thread/unarchive",
                Delete => "thread/delete",
            },
            "threadId",
        ));
    }
    if matches!(action, Delete) {
        return Some(("session/delete", "sessionId"));
    }
    if initialized
        .pointer("/agentCapabilities/sessionCapabilities/archive")
        .is_some_and(|value| value.is_object() || value.as_bool() == Some(true))
    {
        return Some((
            match action {
                Archive => "session/archive",
                _ => "session/unarchive",
            },
            "sessionId",
        ));
    }
    let supported = initialized
        .pointer("/_meta/jetbrains/air/capabilities")
        .and_then(Value::as_array)
        .is_some_and(|list| {
            list.iter()
                .any(|cap| cap.as_str() == Some("sessionArchive"))
        });
    supported.then_some((
        match action {
            Archive => "_session/archive",
            _ => "_session/unarchive",
        },
        "sessionId",
    ))
}

async fn probe_codex_models(adapter: &AdapterConfig) -> Option<AdapterModelCatalog> {
    let mut cmd = codex_app_server_command(adapter, adapter.profile_dir.as_deref())?;

    let mut child = cmd.spawn().ok()?;
    let mut guard = ProcessTreeGuard::attach(&child);
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;

    let rpc_fut = async {
        stdin
            .write_all(crate::protocol::CODEX_APP_SERVER_INITIALIZE.as_bytes())
            .await
            .ok()?;
        stdin.flush().await.ok()?;

        let mut lines = BufReader::new(stdout).lines();
        read_rpc_result(&mut lines, 1).await.ok()?;

        stdin
            .write_all(
                br#"{"jsonrpc":"2.0","method":"initialized"}
"#,
            )
            .await
            .ok()?;
        stdin.flush().await.ok()?;

        let mut models = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        for id in 2..=17 {
            let request = json!({"jsonrpc":"2.0", "id":id, "method":"model/list", "params":{"cursor":cursor, "limit":100, "includeHidden":false}});
            stdin
                .write_all(format!("{request}\n").as_bytes())
                .await
                .ok()?;
            stdin.flush().await.ok()?;
            let mut page = read_rpc_result(&mut lines, id).await.ok()?;
            models.append(page.get_mut("data")?.as_array_mut()?);
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string);
            match &cursor {
                None => return parse_codex_models_result(&json!({"data": models})),
                Some(next) if !seen.insert(next.clone()) => return None,
                _ => {}
            }
        }
        None
    };

    let catalog = tokio::time::timeout(Duration::from_secs(8), rpc_fut)
        .await
        .ok()
        .flatten();

    guard.kill_tree();
    let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
    catalog
}

fn parse_codex_models_result(result: &Value) -> Option<AdapterModelCatalog> {
    let data = result.get("data")?.as_array()?;
    let mut models = Vec::new();
    let mut model_details = Vec::new();
    let mut effort_union: Vec<ConfigOptionChoice> = Vec::new();
    let mut seen_efforts: HashSet<String> = HashSet::new();
    let mut seen_models = HashSet::new();

    for entry in data {
        if entry.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(id) = ["model", "id"].into_iter().find_map(|key| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
        }) else {
            continue;
        };
        if !seen_models.insert(id.to_string()) {
            continue;
        }
        let id = id.to_string();
        let display = entry
            .get("displayName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let is_default = entry
            .get("isDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let default_effort = entry
            .get("defaultReasoningEffort")
            .and_then(Value::as_str)
            .map(str::to_string);

        let mut supported = Vec::new();
        if let Some(arr) = entry
            .get("supportedReasoningEfforts")
            .and_then(Value::as_array)
        {
            for e in arr {
                if let Some(val) = e.get("reasoningEffort").and_then(Value::as_str) {
                    let ch = ConfigOptionChoice {
                        value: val.to_string(),
                        label: format_effort_label(val),
                    };
                    if seen_efforts.insert(val.to_string()) {
                        effort_union.push(ch.clone());
                    }
                    supported.push(ch);
                }
            }
        }

        models.push(ConfigOptionChoice {
            value: id.clone(),
            label: display.clone(),
        });
        model_details.push(ModelChoiceDetail {
            value: id,
            label: display,
            description,
            is_default,
            default_effort,
            supported_efforts: supported,
        });
    }

    if models.is_empty() {
        return None;
    }
    if effort_union.is_empty() {
        effort_union = ["low", "medium", "high", "xhigh", "max", "ultra"]
            .into_iter()
            .map(|e| ConfigOptionChoice {
                value: e.into(),
                label: format_effort_label(e),
            })
            .collect();
    }

    Some(AdapterModelCatalog {
        adapter_id: "codex".into(),
        models,
        model_details,
        efforts: effort_union,
        default_context_window: 200_000,
    })
}

pub fn builtin_adapter_catalog(adapter_id: &str) -> AdapterModelCatalog {
    let codex_efforts: Vec<ConfigOptionChoice> = ["low", "medium", "high", "xhigh", "max", "ultra"]
        .into_iter()
        .map(|v| ConfigOptionChoice {
            value: v.into(),
            label: format_effort_label(v),
        })
        .collect();

    let (models, model_details, efforts) = match adapter_id {
        "codex" => {
            let entries = [
                ("gpt-6-astra", "GPT-6-Astra", true, Some("medium")),
                ("gpt-5.6-sol", "GPT-5.6-Sol", false, Some("low")),
                ("gpt-5.6-terra", "GPT-5.6-Terra", false, Some("medium")),
                ("gpt-5.6-luna", "GPT-5.6-Luna", false, Some("medium")),
            ];
            let m = entries
                .iter()
                .map(|(v, l, _, _)| ConfigOptionChoice {
                    value: (*v).into(),
                    label: (*l).into(),
                })
                .collect();
            let d = entries
                .iter()
                .map(|(v, l, def, de)| ModelChoiceDetail {
                    value: (*v).into(),
                    label: (*l).into(),
                    description: String::new(),
                    is_default: *def,
                    default_effort: de.map(str::to_string),
                    supported_efforts: codex_efforts.clone(),
                })
                .collect();
            (m, d, codex_efforts)
        }
        "claude" => {
            let effs: Vec<ConfigOptionChoice> = ["low", "medium", "high"]
                .into_iter()
                .map(|v| ConfigOptionChoice {
                    value: v.into(),
                    label: format_effort_label(v),
                })
                .collect();
            let entries = [
                ("claude-sonnet-4-6", "Claude Sonnet 4.6", true),
                ("claude-opus-4-6", "Claude Opus 4.6", false),
                ("claude-haiku-4-5", "Claude Haiku 4.5", false),
            ];
            let m = entries
                .iter()
                .map(|(v, l, _)| ConfigOptionChoice {
                    value: (*v).into(),
                    label: (*l).into(),
                })
                .collect();
            let d = entries
                .iter()
                .map(|(v, l, def)| ModelChoiceDetail {
                    value: (*v).into(),
                    label: (*l).into(),
                    description: String::new(),
                    is_default: *def,
                    default_effort: Some("medium".into()),
                    supported_efforts: effs.clone(),
                })
                .collect();
            (m, d, effs)
        }
        _ => (Vec::new(), Vec::new(), Vec::new()),
    };

    let default_context_window = match adapter_id {
        "antigravity" => 1_000_000,
        _ => 200_000,
    };

    AdapterModelCatalog {
        adapter_id: adapter_id.to_string(),
        models,
        model_details,
        efforts,
        default_context_window,
    }
}

fn read_codex_configured_model(profile: Option<&Path>) -> Option<String> {
    let codex_dir = crate::profile::profile_home(profile, "CODEX_HOME", ".codex")?;
    let raw = std::fs::read_to_string(codex_dir.join("config.toml")).ok()?;
    let val: toml::Value = toml::from_str(&raw).ok()?;
    val.get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[derive(Default)]
struct EphemeralCallbacks {
    allows_tool: Option<fn(&str) -> bool>,
}

#[async_trait]
impl BrokerCallbacks for EphemeralCallbacks {
    fn may_auto_approve_switch_tool(&self, tool: &str) -> bool {
        self.allows_tool.is_some_and(|allows| allows(tool))
    }
    async fn request_user_permission(
        &self,
        prompt: PendingPermissionView,
    ) -> Result<PermissionResolution, AcpError> {
        let reject_id = prompt
            .options
            .iter()
            .find(|o| o.kind.starts_with("reject"))
            .map(|o| o.option_id.clone())
            .unwrap_or_else(|| "reject_once".into());
        Ok(PermissionResolution::Selected {
            option_id: reject_id,
            allow_pattern: None,
        })
    }

    async fn record_trajectory_event(
        &self,
        _turn_id: &str,
        _kind: TrajectoryEventKind,
        _payload: Value,
    ) {
    }

    async fn record_touched_file(&self, _turn_id: &str, _rel_path: String) {}
}

struct NoopStreamListener;

#[async_trait]
impl TurnStreamListener for NoopStreamListener {
    async fn on_text_delta(&self, _turn_id: &str, _delta: String, _replace: bool) {}
    async fn on_thought_delta(&self, _turn_id: &str, _delta: String) {}
    async fn on_trajectory_event(
        &self,
        _turn_id: &str,
        _kind: TrajectoryEventKind,
        _payload: Value,
    ) {
    }
    async fn on_config_options_updated(&self, _options: Vec<DiscoveredConfigOption>) {}
}

pub fn resolve_adapter_command(adapter: &AdapterConfig) -> Result<(String, Vec<String>), AcpError> {
    if !adapter.enabled {
        return Err(AcpError::CommandNotFound(format!(
            "{} is disabled",
            adapter.display_name
        )));
    }
    let mut missing = if adapter.command.is_empty() {
        adapter.display_name.clone()
    } else {
        adapter.command.clone()
    };
    if let Some((package, executable)) = default_npm_adapter(adapter) {
        if let Some(bin) = find_cli_binary(executable) {
            return Ok((bin.to_string_lossy().into_owned(), Vec::new()));
        }
        if executable == "claude-agent-acp" && find_cli_binary("claude").is_none() {
            missing = "Claude Code CLI or claude-agent-acp".into();
        } else {
            if let Some(bin) =
                npm_cache_dir().and_then(|cache| cached_npm_adapter(&cache, package, executable))
            {
                return Ok((bin.to_string_lossy().into_owned(), Vec::new()));
            }
            if let Some(npx) = find_cli_binary("npx") {
                return Ok((
                    npx.to_string_lossy().into_owned(),
                    vec!["--prefer-offline".into(), "-y".into(), package.into()],
                ));
            }
        }
    } else if !adapter.command.is_empty()
        && let Some(bin) = find_cli_binary(&adapter.command)
    {
        return Ok((bin.to_string_lossy().into_owned(), adapter.args.clone()));
    }
    for fb in &adapter.fallback_commands {
        if !fb.command.is_empty()
            && let Some(bin) = find_cli_binary(&fb.command)
        {
            return Ok((bin.to_string_lossy().into_owned(), fb.args.clone()));
        }
    }
    Err(AcpError::CommandNotFound(missing))
}

fn default_npm_adapter(adapter: &AdapterConfig) -> Option<(&'static str, &'static str)> {
    let (package, executable) = match adapter.quota_provider.as_str() {
        "codex_local" => ("@agentclientprotocol/codex-acp", "codex-acp"),
        "claude_local" => ("@agentclientprotocol/claude-agent-acp", "claude-agent-acp"),
        _ => return None,
    };
    (adapter.command == "npx" && adapter.args == ["-y", package]).then_some((package, executable))
}

fn npm_cache_dir() -> Option<PathBuf> {
    std::env::var_os("npm_config_cache")
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                dirs::cache_dir().map(|path| path.join("npm-cache"))
            } else {
                dirs::home_dir().map(|path| path.join(".npm"))
            }
        })
}

fn cached_npm_adapter(cache: &Path, package: &str, executable: &str) -> Option<PathBuf> {
    let shim_name = if cfg!(windows) {
        format!("{executable}.cmd")
    } else {
        executable.into()
    };
    std::fs::read_dir(cache.join("_npx"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let manifest = entry.path().join("package.json");
            let data: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&manifest).ok()?).ok()?;
            let packages = data.pointer("/_npx/packages")?.as_array()?;
            if packages.len() != 1 || packages[0].as_str() != Some(package) {
                return None;
            }
            let modules = entry.path().join("node_modules");
            let shim = modules.join(".bin").join(&shim_name);
            if !modules.join(package).join("package.json").is_file() {
                return None;
            }
            let shim = which::which(shim).ok()?;
            Some((manifest.metadata().and_then(|m| m.modified()).ok(), shim))
        })
        .max()
        .map(|(_, shim)| shim)
}

pub fn build_mcp_bridge_spec(
    self_exe: &Path,
    server_mcp_url: &str,
    session_id: &str,
    caller_handle: &str,
    bridge_token: &str,
) -> McpServerSpec {
    McpServerSpec {
        name: SWITCH_MCP_SERVER_NAME.into(),
        command: dunce::simplified(self_exe).to_string_lossy().into_owned(),
        args: vec![
            "mcp-bridge".into(),
            "--url".into(),
            server_mcp_url.into(),
            "--session".into(),
            session_id.into(),
            "--caller".into(),
            caller_handle.into(),
        ],
        env: vec![McpEnvVar {
            name: "MH_BRIDGE_TOKEN".into(),
            value: bridge_token.into(),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_catalog_preserves_acp_model_ids_and_handles_harness_defaults() {
        let response = serde_json::from_value(json!({
            "sessionId": "test",
            "configOptions": [{
                "id": "model",
                "category": "model",
                "currentValue": "default",
                "options": [
                    {"value": "default", "name": "Default"},
                    {"value": "opus", "name": "Opus"},
                    {"value": "sonnet[1m]", "name": "Sonnet (1M context)"}
                ]
            }, {
                "id": "effort",
                "currentValue": "default",
                "options": ["default", "high", "max"]
            }]
        }))
        .unwrap();
        let options = crate::protocol::parse_new_session_options(&response);
        let catalog = claude_catalog(&options, "claude", 200_000).unwrap();

        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.models[0].value, "opus");
        assert_eq!(catalog.models[1].value, "sonnet[1m]");
        assert!(catalog.model_details.iter().all(|model| !model.is_default));
        assert_eq!(catalog.efforts.len(), 2);
        assert_eq!(catalog.efforts[1].value, "max");
    }

    #[test]
    fn claude_catalog_accepts_legacy_acp_model_state() {
        let response = serde_json::from_value(json!({
            "sessionId": "test",
            "models": {
                "currentModelId": "sonnet",
                "availableModels": [{"modelId": "sonnet", "name": "Sonnet"}]
            }
        }))
        .unwrap();
        let options = crate::protocol::parse_new_session_options(&response);
        let catalog = claude_catalog(&options, "claude", 200_000).unwrap();
        assert_eq!(catalog.models[0].value, "sonnet");
        assert!(catalog.model_details[0].is_default);
    }

    #[tokio::test]
    async fn forgetting_a_deleted_session_releases_its_closed_entry() {
        let supervisor = AcpSupervisor::new(300);
        supervisor.shutdown_session("deleted").await;
        supervisor.shutdown_session("archived").await;
        supervisor.forget_session("deleted").await;
        let closed = supervisor.closed_sessions.read().await;
        assert!(!closed.contains("deleted"));
        assert!(closed.contains("archived"));
    }

    #[test]
    fn session_lifecycle_respects_the_adapter_protocol_and_archive_capability() {
        use HarnessConversationAction::{Archive, Delete, Restore};
        assert_eq!(
            conversation_method(true, Delete, &Value::Null),
            Some(("thread/delete", "threadId"))
        );
        assert_eq!(
            conversation_method(false, Delete, &Value::Null),
            Some(("session/delete", "sessionId"))
        );
        assert_eq!(conversation_method(false, Archive, &Value::Null), None);
        assert_eq!(
            conversation_method(
                false,
                Archive,
                &json!({"agentCapabilities":{"sessionCapabilities":{"archive":{}}}})
            ),
            Some(("session/archive", "sessionId"))
        );
        let air = json!({"_meta":{"jetbrains":{"air":{"capabilities":["sessionIndex","sessionArchive"]}}}});
        assert_eq!(
            conversation_method(false, Restore, &air),
            Some(("_session/unarchive", "sessionId"))
        );
    }

    #[test]
    fn codex_catalog_keeps_public_model_slugs_and_skips_invalid_rows() {
        let catalog = parse_codex_models_result(&json!({"data":[
            {"hidden":true,"model":"internal"},
            {"description":"missing model"},
            {"id":"legacy-id","model":"latest-slug","displayName":"Latest","isDefault":true,
            "supportedReasoningEfforts":[{"reasoningEffort":"medium"}]},
            {"model":"latest-slug"}
        ]}))
        .unwrap();
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].value, "latest-slug");
        assert!(catalog.model_details[0].is_default);
    }

    #[test]
    fn cached_codex_launch_uses_only_a_matching_npm_exec_installation() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path();
        let package = "@agentclientprotocol/codex-acp";
        let executable = "codex-acp";
        let app = cache.join("_npx/sample");
        let shims = app.join("node_modules/.bin");
        std::fs::create_dir_all(&shims).unwrap();
        let shim = shims.join(if cfg!(windows) {
            "codex-acp.cmd"
        } else {
            "codex-acp"
        });
        std::fs::write(&shim, "cached shim").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let installed = app.join("node_modules").join(package);
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("package.json"), "{}").unwrap();
        std::fs::write(
            app.join("package.json"),
            r#"{"_npx":{"packages":["@agentclientprotocol/codex-acp@1.1.13"]}}"#,
        )
        .unwrap();
        assert_eq!(cached_npm_adapter(cache, package, executable), None);
        std::fs::write(
            app.join("package.json"),
            r#"{"_npx":{"packages":["@agentclientprotocol/codex-acp"]}}"#,
        )
        .unwrap();
        assert_eq!(cached_npm_adapter(cache, package, executable), Some(shim));
    }
}
