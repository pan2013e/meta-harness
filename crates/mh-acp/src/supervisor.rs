use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use mh_core::{
    AdapterConfig, AdapterModelCatalog, AppConfig, ChatImage, DiscoveredConfigOption,
    PendingPermissionView, PermissionPolicy, PermissionRule, TrajectoryEventKind,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock, watch};
use tracing::{debug, info};

use crate::broker::{BrokerCallbacks, MemberBrokerContext, PermissionResolution};
use crate::client::{AcpClient, PromptTextOutput, TurnStreamListener};
use crate::platform::{
    ProcessTreeGuard, cli_process, find_cli_binary, prepare_isolated_command, resolve_command,
};
use crate::protocol::{McpEnvVar, McpServerSpec, PromptResult, SWITCH_MCP_SERVER_NAME};
use crate::quota::{AdapterProbeStatus, probe_installed_adapters};
use crate::{AcpError, TurnActivity};

mod catalog;
pub use catalog::{RemoteCatalogProbe, builtin_adapter_catalog};

/// ACP clients can cache the switch catalog when the session starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum McpRole {
    #[default]
    Executor,
    Orchestrator,
    Consult,
}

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
    pub mcp_role: McpRole,
    pub effective_scope: mh_core::EffectiveAccessScope,
    pub fs_isolation: Option<crate::FsIsolationPolicy>,
    pub rules: Arc<RwLock<Vec<PermissionRule>>>,
}

#[derive(Clone)]
pub struct EphemeralPrompt<'a> {
    pub adapter_id: &'a str,
    pub cwd: &'a Path,
    pub effort: Option<&'a str>,
    pub model: Option<&'a str>,
    pub prompt_text: &'a str,
    pub timeout: Duration,
    pub read_only: bool,
    pub fs_isolation: Option<crate::FsIsolationPolicy>,
}

pub struct ManagedMemberClient {
    pub client: Arc<AcpClient>,
    pub active_turn_id: Arc<RwLock<Option<String>>>,
    /// Set under the `clients` lock when a caller receives this client, and
    /// cleared once that caller's turn is active.
    claimed: AtomicBool,
    pub last_used: Mutex<Instant>,
    member_worktree: PathBuf,
    permission_policy: PermissionPolicy,
    approval_provider: Option<&'static str>,
    mcp_role: McpRole,
    effective_scope: mh_core::EffectiveAccessScope,
    fs_isolation: Option<crate::FsIsolationPolicy>,
    adapter_id: String,
    profile_dir: Option<PathBuf>,
    claude_token_fingerprint: Option<[u8; 32]>,
    _claude_worker_lease: Option<crate::quota::ClaudeWorkerLease>,
    outbound_proxy: Option<String>,
    timezone: Option<String>,
    effective_timezone: Option<String>,
    locale: Option<String>,
    proxy_generation: u64,
}

impl ManagedMemberClient {
    /// Record the turn this client was acquired for.
    pub async fn begin_turn(&self, turn_id: &str) {
        *self.active_turn_id.write().await = Some(turn_id.to_owned());
        self.claimed.store(false, Ordering::Release);
    }

    /// Whether nobody is using this client or about to. Call this with the
    /// `clients` lock held. A claim ends early if its caller drops the client.
    fn is_unused(self: &Arc<Self>) -> bool {
        let claimed = self.claimed.load(Ordering::Acquire) && Arc::strong_count(self) > 1;
        !claimed
            && self
                .active_turn_id
                .try_read()
                .is_ok_and(|turn| turn.is_none())
    }

    pub async fn prompt(
        &self,
        turn_id: &str,
        text: &str,
        images: &[ChatImage],
        listener: Arc<dyn TurnStreamListener>,
        activity: Arc<TurnActivity>,
        background_wait: Option<crate::client::BackgroundWaitOptions>,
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
            .prompt_with_images(
                turn_id,
                text,
                images,
                listener,
                activity,
                background_wait.map(|mut options| {
                    options.claude_legacy_hints = self.adapter_id == "claude"
                        || self.approval_provider == Some("claude_local");
                    options
                }),
            )
            .await
    }
}

async fn startup_cancelled(signal: Option<watch::Receiver<u64>>) {
    if let Some(mut signal) = signal {
        let _ = signal.changed().await;
    } else {
        std::future::pending::<()>().await;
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
    conversation_observer: OnceLock<Arc<dyn OneOffConversationObserver>>,
}

pub trait OneOffConversationObserver: Send + Sync {
    fn created(&self, adapter: &str, reference: &str);
    fn cleaned(&self, adapter: &str, reference: &str);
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
            conversation_observer: OnceLock::new(),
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

    pub fn set_conversation_observer(&self, observer: Arc<dyn OneOffConversationObserver>) {
        let _ = self.conversation_observer.set(observer);
    }

    pub async fn conversation_is_loaded(&self, adapter_id: &str, reference: &str) -> bool {
        let clients: Vec<_> = self
            .clients
            .lock()
            .await
            .values()
            .filter(|client| client.adapter_id == adapter_id)
            .cloned()
            .collect();
        for client in clients {
            if let Some(id) = client.client.acp_session_id.read().await.as_deref()
                && crate::profile::store_profile_session(client.profile_dir.as_deref(), id)
                    == reference
            {
                return true;
            }
        }
        false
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
            .setup_member(spec, Arc::new(EphemeralCallbacks), Some(source), false)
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
        let startup_limit = tokio::time::Instant::now() + Duration::from_secs(60);
        let deadline = spec
            .startup_deadline
            .map_or(startup_limit, |end| end.min(startup_limit));
        if crate::quota::claude_needs_refresh(&spec.adapter).await {
            self.retire_idle_claude_clients(spec.adapter.profile_dir.as_deref())
                .await;
        }
        let claude_token_fingerprint = tokio::select! {
            biased;
            _ = startup_cancelled(spec.startup_cancel.clone()) => return Err(AcpError::Cancelled),
            result = tokio::time::timeout_at(deadline, crate::quota::prepare_claude_turn(&spec.adapter)) =>
                result.map_err(|_| AcpError::Timeout("Checking Claude Code credentials".into()))?,
        };
        let launch = self.github_launch.read().await;
        self.check_github_generation(github_generation)?;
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
                && existing.mcp_role == spec.mcp_role
                && existing
                    .effective_scope
                    .same_permissions(&spec.effective_scope)
                && existing.fs_isolation == spec.fs_isolation
                && existing.adapter_id == spec.adapter_id
                && existing.profile_dir == spec.adapter.profile_dir
                && existing.claude_token_fingerprint == claude_token_fingerprint
                && existing.outbound_proxy == spec.adapter.outbound_proxy
                && existing.timezone == spec.adapter.timezone
                && existing.effective_timezone == effective_timezone
                && existing.locale == spec.adapter.locale
                && existing.proxy_generation == proxy_generation
                && existing.client.is_alive().await
            {
                existing.claimed.store(true, Ordering::Release);
                *existing.last_used.lock().await = Instant::now();
                // Reused spawn specs can share the broker's rules lock.
                let rules = spec.rules.read().await.clone();
                existing
                    .client
                    .update_turn_context(callbacks, rules, spec.skill_read_roots)
                    .await;
                return Ok(Arc::clone(existing));
            }
            clients.remove(&key)
        };
        if let Some(retired) = retired {
            retired.client.shutdown().await;
            drop(retired);
        }

        let claude_worker_lease = crate::quota::acquire_claude_worker_lease(&spec.adapter).await;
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
        let mut fs_isolation = spec.fs_isolation.clone();
        if let Some(policy) = &mut fs_isolation {
            crate::profile::configure_worker_profile(
                policy,
                &spec.adapter_id,
                &spec.adapter,
                &command,
                &mut extra_env,
            )?;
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
            fs_isolation,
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
        let setup_result = tokio::select! {
            biased;
            _ = startup_cancelled(spec.startup_cancel.clone()) => Err(AcpError::Cancelled),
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
            claimed: AtomicBool::new(true),
            last_used: Mutex::new(Instant::now()),
            member_worktree: spec.member_worktree,
            permission_policy: spec.permission_policy,
            approval_provider,
            mcp_role: spec.mcp_role,
            effective_scope: spec.effective_scope,
            fs_isolation: spec.fs_isolation,
            adapter_id: spec.adapter_id,
            profile_dir: spec.adapter.profile_dir,
            claude_token_fingerprint,
            _claude_worker_lease: claude_worker_lease,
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

    pub async fn read_workspace_text(
        &self,
        session_id: &str,
        handle: &str,
        turn: &str,
        path: &str,
        line: u32,
        limit: u32,
    ) -> Result<serde_json::Value, AcpError> {
        let member = self
            .clients
            .lock()
            .await
            .get(&(session_id.to_owned(), handle.to_owned()))
            .cloned()
            .ok_or(AcpError::Cancelled)?;
        member
            .client
            .read_workspace_text(turn, path, line, limit)
            .await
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

    /// Close the member's ACP process and detached writers before restoring its files.
    pub async fn stop_member_for_git_recovery(
        &self,
        session_id: &str,
        handle: &str,
    ) -> Result<(), AcpError> {
        self.retire_member(session_id, handle).await;
        #[cfg(target_os = "linux")]
        {
            let key = (session_id.to_owned(), handle.to_owned());
            let scope = self
                .worker_scopes
                .lock()
                .await
                .get(&key)
                .map(|entry| Arc::clone(&entry.scope));
            if let Some(scope) = scope {
                scope.close();
                tokio::time::timeout(Duration::from_secs(5), scope.wait_for_exit())
                    .await
                    .map_err(|_| {
                        AcpError::Timeout(
                            "The checkout's background processes are still shutting down.".into(),
                        )
                    })??;
                self.worker_scopes.lock().await.remove(&key);
            }
        }
        Ok(())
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
        let result = self.run_ephemeral(adapter, prompt.clone(), false).await;
        if prompt.model.is_some()
            && matches!(
                &result,
                Err(AcpError::RateLimited(_)
                    | AcpError::ModelUnavailable(_)
                    | AcpError::ModelCatalogUnavailable
                    | AcpError::Rpc { code: 429, .. })
            )
        {
            return self
                .run_ephemeral(
                    adapter,
                    EphemeralPrompt {
                        model: None,
                        ..prompt
                    },
                    false,
                )
                .await
                .map(|result| result.0);
        }
        result.map(|result| result.0)
    }

    pub async fn native_fork_available(
        &self,
        adapter_id: &str,
        adapter: &AdapterConfig,
        cwd: &Path,
        fs_isolation: Option<crate::FsIsolationPolicy>,
    ) -> bool {
        self.run_ephemeral(
            adapter,
            EphemeralPrompt {
                adapter_id,
                cwd,
                effort: None,
                model: None,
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
            adapter_id,
            cwd,
            effort,
            model,
            prompt_text,
            timeout,
            read_only,
            mut fs_isolation,
        } = prompt;
        let deadline = tokio::time::Instant::now() + timeout;
        if !initialize_only {
            if crate::quota::claude_needs_refresh(adapter).await {
                self.retire_idle_claude_clients(adapter.profile_dir.as_deref())
                    .await;
            }
            tokio::time::timeout_at(deadline, crate::quota::prepare_claude_turn(adapter))
                .await
                .map_err(|_| {
                    AcpError::Timeout(
                        "ephemeral prompt timed out during profile preparation".into(),
                    )
                })?;
        }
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
            crate::profile::configure_worker_profile(
                policy,
                adapter_id,
                adapter,
                &command,
                &mut extra_env,
            )?;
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
        let callbacks = Arc::new(EphemeralCallbacks);
        #[cfg(target_os = "linux")]
        let scope = crate::signal_scope::workers_scoped()
            .then(|| crate::worker_scope::WorkerScope::start(&std::env::current_exe()?))
            .transpose()?
            .map(Arc::new);
        let _claude_worker_lease = crate::quota::acquire_claude_worker_lease(adapter).await;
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
        let res = tokio::time::timeout_at(deadline, async {
            let init = client.initialize().await?;
            let fork = &init.agent_capabilities.session_capabilities["fork"];
            let fork = init.agent_capabilities.load_session
                && (fork.is_object() || fork.as_bool() == Some(true));
            if initialize_only {
                return Ok((String::new(), fork));
            }
            let created = client.new_session(cwd, Vec::new()).await?;
            self.track_one_off(adapter_id, adapter, &created.session_id);
            if read_only
                && let Some(provider) =
                    crate::approval::acp_provider(&adapter.quota_provider, &command, &args)
            {
                client
                    .apply_approval_mode(provider, PermissionPolicy::RequireApproval, true)
                    .await?;
            }
            if model.is_some() || effort.is_some() {
                let (selected, _) = client.apply_model_and_effort(model, effort, None).await;
                if model.is_some() && selected.is_none() {
                    return Err(AcpError::ModelUnavailable(
                        "The harness did not accept the utility model.".into(),
                    ));
                }
            }
            let (_, out) = client
                .prompt("ephemeral_title", prompt_text, listener)
                .await?;
            Ok::<_, AcpError>((out.final_text, fork))
        })
        .await;
        self.cleanup_one_off(adapter_id, adapter, &client).await;
        client.shutdown().await;
        drop(_claude_worker_lease);
        match res {
            Ok(inner) => inner,
            Err(_) => Err(AcpError::Timeout("ephemeral prompt timed out".into())),
        }
    }

    fn track_one_off(&self, adapter_id: &str, adapter: &AdapterConfig, id: &str) {
        if let Some(observer) = self.conversation_observer.get() {
            observer.created(
                adapter_id,
                &crate::profile::store_profile_session(adapter.profile_dir.as_deref(), id),
            );
        }
    }

    async fn cleanup_one_off(&self, adapter_id: &str, adapter: &AdapterConfig, client: &AcpClient) {
        let Some(id) = client.acp_session_id.read().await.clone() else {
            return;
        };
        let (method, field) = if adapter.quota_provider == "codex_local" {
            ("thread/delete", "threadId")
        } else {
            ("session/delete", "sessionId")
        };
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            client.request(method, json!({(field):id})),
        )
        .await;
        if result.is_ok_and(|result| result.is_ok())
            && let Some(observer) = self.conversation_observer.get()
        {
            observer.cleaned(
                adapter_id,
                &crate::profile::store_profile_session(adapter.profile_dir.as_deref(), &id),
            );
        }
    }

    async fn retire_idle_claude_clients(&self, profile_dir: Option<&Path>) {
        let to_retire: Vec<_> = {
            let mut clients = self.clients.lock().await;
            let unused: Vec<_> = clients
                .iter()
                .filter(|(_, member)| {
                    member._claude_worker_lease.is_some()
                        && member.profile_dir.as_deref() == profile_dir
                        && member.is_unused()
                })
                .map(|(key, _)| key.clone())
                .collect();
            unused
                .iter()
                .filter_map(|key| clients.remove(key))
                .collect()
        };
        for retired in to_retire {
            retired.client.shutdown().await;
            drop(retired);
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
        {
            let scopes: Vec<_> = self
                .worker_scopes
                .lock()
                .await
                .iter()
                .filter(|((id, _), _)| id == session_id)
                .map(|(_, member)| Arc::clone(&member.scope))
                .collect();
            for scope in &scopes {
                scope.close();
            }
            if tokio::time::timeout(Duration::from_secs(5), async {
                for scope in &scopes {
                    scope.wait_for_exit().await?;
                }
                Ok::<_, std::io::Error>(())
            })
            .await
            .is_ok_and(|result| result.is_ok())
            {
                self.worker_scopes
                    .lock()
                    .await
                    .retain(|(id, _), _| id != session_id);
            }
        }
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
                scopes.retain(|(id, _), member| id != session_id || !member.scope.exited());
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
    pub fn worker_scope_members(&self, session_id: &str) -> HashMap<u32, String> {
        self.worker_scopes.try_lock().map_or_else(
            |_| HashMap::new(),
            |scopes| {
                scopes
                    .iter()
                    .filter(|((id, _), member)| id == session_id && member.scope.alive())
                    .map(|((_, handle), member)| (member.scope.pid(), handle.clone()))
                    .collect()
            },
        )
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
            && !previous.scope.exited()
        {
            previous.scope.close();
            tokio::time::timeout(Duration::from_secs(5), previous.scope.wait_for_exit())
                .await
                .map_err(|_| AcpError::Timeout("Stopping the previous worker scope".into()))??;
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
                if m.is_unused() && now.duration_since(*m.last_used.lock().await) > self.idle_ttl {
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
                && client.is_unused()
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
    lines: &mut Lines<impl tokio::io::AsyncBufRead + Unpin>,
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

pub async fn list_profile_conversations(
    adapter: &AdapterConfig,
    cursor: Option<&str>,
) -> Result<Value, AcpError> {
    let codex = adapter.quota_provider == "codex_local";
    let mut cmd = if codex {
        codex_app_server_command(adapter, adapter.profile_dir.as_deref())
            .ok_or_else(|| AcpError::CommandNotFound("codex".into()))?
    } else {
        let (command, mut args) = resolve_adapter_command(adapter)?;
        let mut env = Vec::new();
        crate::profile::apply_profile(adapter, &command, &mut args, &mut env).await?;
        let (executable, args) = resolve_command(&command, &args)?;
        let mut cmd = Command::new(executable);
        crate::worker_process::strip_ambient_credentials(cmd.as_std_mut());
        cmd.args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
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
        let initialize = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"meta-harness","version":env!("CARGO_PKG_VERSION")}}});
        if codex {
            stdin.write_all(crate::protocol::CODEX_APP_SERVER_INITIALIZE.as_bytes()).await?;
        } else {
            stdin.write_all(format!("{initialize}\n").as_bytes()).await?;
        }
        let initialized = read_rpc_result(&mut lines, 1).await?;
        let method = if codex {
            stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n").await?;
            "thread/list"
        } else if initialized.pointer("/agentCapabilities/sessionCapabilities/list").is_some_and(|value| value.is_object() || value.as_bool() == Some(true)) {
            "session/list"
        } else {
            return Err(AcpError::Rpc { code: -32601, message: "The harness does not advertise conversation listing.".into(), data: None });
        };
        let mut params = if codex { json!({"limit":100}) } else { json!({}) };
        if let Some(cursor) = cursor { params["cursor"] = json!(cursor); }
        let request = json!({"jsonrpc":"2.0","id":2,"method":method,"params":params});
        stdin.write_all(format!("{request}\n").as_bytes()).await?;
        read_rpc_result(&mut lines, 2).await
    }).await;
    guard.kill_tree();
    let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
    result.unwrap_or_else(|_| Err(AcpError::Timeout("Harness conversation list".into())))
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

struct EphemeralCallbacks;

#[async_trait]
impl BrokerCallbacks for EphemeralCallbacks {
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

pub(crate) mod launcher;
#[cfg(test)]
use launcher::cached_npm_adapter;
pub use launcher::resolve_adapter_command;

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
