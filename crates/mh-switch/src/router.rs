use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, RwLock as SyncRwLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock, broadcast, oneshot, watch};
use tracing::warn;

use mh_acp::{
    AcpError, AcpSupervisor, BrokerCallbacks, MemberSpawnSpec, MergeOutcome, PermissionResolution,
    QuotaTracker, TurnActivity, TurnStreamListener, build_mcp_bridge_spec, builtin_adapter_catalog,
    commit_worktree_if_dirty, get_head_sha, get_session_diff_summary, init_git_repo,
    integrate_member_turn,
    worktree::{
        ScopedWorkspaceBaseline, VerifiedCheckout, capture_scoped_workspace,
        merge_published_member, revert_out_of_scope, revert_out_of_scope_in_view,
        verify_managed_checkout,
        worker_git::{WorkerGitStage, reconcile_retained_publication},
    },
};
use mh_core::{
    ActivityNotificationKind, AppConfig, AppPaths, ChatImage, ChatMessage, DiffStat,
    DiscoveredConfigOption, DispatchTaskSpec, GuidanceMode, IsolationMode, MemberContextBreakdown,
    MemberRole, MemberStatus, MessageKind, PendingPermissionView, SenderKind, Session,
    SessionContextReport, SessionMember, SkillSummary, TokenizerFamily, TrajectoryEventKind,
    TurnModelSelection, TurnStatus, WaitForGraph, WsEvent, context_window_for_model,
    parse_mentions, parse_slash_tokens, parse_user_mentions,
    trajectory_activity::TrajectoryActivityTracker,
};
use mh_store::{
    NewMessageParams, PatchSessionParams, RecordEpisodicJobParams, StartTrajectoryParams, Store,
};

use crate::orchestrator::{
    MemoryCurationPromptInput, build_conflict_escalation_prompt, build_memory_curation_prompt,
    build_orchestrator_telemetry_block, pick_fallback_executor, truncate_str,
};
use crate::{SwitchError, SwitchToolScope};

pub type BoxTurnFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(String, String), SwitchError>> + Send + 'a>,
>;

const INTERACTIVE_QUESTIONS: &str = "<interactive_questions>When you need a task decision from the user, use your interactive question tool or the Meta-Harness user_ask_question tool and wait for their response.</interactive_questions>\n";
const META_HARNESS_INTRODUCTION: &str = " Use the role and caller given with each turn as the current session context. Use chat_send_message to hand off work to a peer.";

#[derive(Default)]
pub struct UserMessageContext {
    pub id: Option<uuid::Uuid>,
    pub time_zone: Option<String>,
    pub check_fix: bool,
    pub attachments: Vec<(mh_core::ChatAttachment, String)>,
}

struct PromptScope<'a> {
    skills: &'a [SkillSummary],
    time_zone: Option<&'a str>,
    first_message: bool,
    access: &'a mh_core::EffectiveAccessScope,
}

#[derive(Default)]
struct PromptOverhead {
    mechanisms: String,
    telemetry: String,
}

#[derive(Default, Clone)]
struct PromptAccounting {
    native_session: Option<String>,
    overhead: u64,
    telemetry: u64,
}

#[derive(Debug, Clone)]
pub enum TurnPurpose {
    Normal,
    AgentDispatch,
    OrchestratorTriage,
    ExecutorConflictResolution(ConflictResolution),
    ConflictResolution(ConflictResolution),
    MemoryCuration,
    PeerConsult {
        caller: String,
        deadline: tokio::time::Instant,
    },
}

impl TurnPurpose {
    fn is_orchestrator_turn(&self) -> bool {
        matches!(
            self,
            Self::OrchestratorTriage | Self::ConflictResolution(_) | Self::MemoryCuration
        )
    }
}

enum TurnContext {
    FollowUp,
    PeerHandoff(Arc<ChatMessage>),
    UserMessage(String),
    Resume {
        chain: String,
        inherited_access: Vec<mh_core::AccessScopeSpec>,
        private_git: Option<Box<PrivateTurnResume>>,
    },
    Failover(Vec<mh_core::AccessScopeSpec>),
    Consult {
        cancellation: watch::Sender<u64>,
        checkout: Option<Arc<IntegrationLease>>,
    },
}

impl TurnContext {
    fn inherited_access(&self) -> &[mh_core::AccessScopeSpec] {
        match self {
            Self::Resume {
                inherited_access, ..
            }
            | Self::Failover(inherited_access) => inherited_access,
            _ => &[],
        }
    }

    fn private_git(&self) -> Option<&PrivateTurnResume> {
        match self {
            Self::Resume { private_git, .. } => private_git.as_deref(),
            _ => None,
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct PrivateTurnResume {
    stage_id: String,
    baseline_id: String,
    checkout: PathBuf,
    initially_dirty: bool,
    scoped: bool,
    member_access: mh_core::AccessScopeSpec,
    clean_head: Option<String>,
    recovery_material: Option<PathBuf>,
}

fn carry_access(
    inherited: &[mh_core::AccessScopeSpec],
    member: &mh_core::AccessScopeSpec,
) -> Vec<mh_core::AccessScopeSpec> {
    let mut scopes = inherited.to_vec();
    if *member != mh_core::AccessScopeSpec::default() && !scopes.contains(member) {
        scopes.push(member.clone());
    }
    scopes
}

async fn verify_turn_checkout(repo: &Path, checkout: &Path) -> Result<VerifiedCheckout, AcpError> {
    let checkout = verify_managed_checkout(repo, checkout).await?;
    checkout.require_managed_head()?;
    Ok(checkout)
}

enum IntegrationGuard {
    Read {
        _guard: tokio::sync::OwnedRwLockReadGuard<()>,
    },
    Write {
        _guard: tokio::sync::OwnedRwLockWriteGuard<()>,
    },
}

struct IntegrationLease {
    _guard: IntegrationGuard,
    dependents: Arc<RwLock<()>>,
}

fn turn_instructions(
    handle: &str,
    is_orchestrator: bool,
    purpose: &TurnPurpose,
    first_message: bool,
) -> String {
    let role = if is_orchestrator {
        "the session orchestrator"
    } else {
        "a session member (executor)"
    };
    let source = match purpose {
        TurnPurpose::Normal | TurnPurpose::OrchestratorTriage => "the user".to_owned(),
        TurnPurpose::AgentDispatch => "another agent in this session".to_owned(),
        TurnPurpose::PeerConsult { caller, .. } => format!("another agent (@{caller})"),
        TurnPurpose::ConflictResolution(_)
        | TurnPurpose::ExecutorConflictResolution(_)
        | TurnPurpose::MemoryCuration => "Meta-Harness".to_owned(),
    };
    let introduction = if first_message {
        META_HARNESS_INTRODUCTION
    } else {
        ""
    };
    format!(
        "<meta_harness_context>You are @{handle}, {role} in the Meta-Harness app. This turn was invoked by {source}.{introduction}</meta_harness_context>\n",
    )
}

#[cfg(test)]
#[test]
fn turn_context_introduces_the_app_once_and_tracks_the_current_invocation() {
    let initial = turn_instructions("codex", true, &TurnPurpose::OrchestratorTriage, true);
    assert!(initial.contains("@codex, the session orchestrator"));
    assert!(initial.contains("invoked by the user"));
    assert!(initial.contains(META_HARNESS_INTRODUCTION));

    let later = turn_instructions("codex", false, &TurnPurpose::AgentDispatch, false);
    assert!(later.contains("@codex, a session member (executor)"));
    assert!(later.contains("invoked by another agent"));
    assert!(!later.contains(META_HARNESS_INTRODUCTION));
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ConflictResolution {
    member_handle: String,
    member_branch: String,
    member_commit: String,
    conflicting_files: Vec<String>,
    diff_preview: String,
    source_turn_id: String,
    #[serde(default)]
    integration_commit: Option<String>,
}

impl ConflictResolution {
    fn prompt(&self) -> String {
        build_conflict_escalation_prompt(
            &self.member_handle,
            &self.member_branch,
            &self.member_commit,
            &self.conflicting_files,
            &self.diff_preview,
            &self.source_turn_id,
        )
    }
}

#[derive(Debug, Clone)]
pub struct ChainState {
    pub chain_id: String,
    pub max_hops: u32,
    pub hops_used: u32,
    pub cancelled: bool,
    paused_targets: Vec<QueuedDispatch>,
    peer_handoffs: HashMap<String, Vec<Arc<ChatMessage>>>,
    peer_turn_overrides: HashMap<String, TurnModelSelection>,
    paused_dispatches: Vec<PendingDispatch>,
    paused_conflicts: Vec<(ConflictResolution, ConflictResolver)>,
    in_flight_tasks: Arc<AtomicUsize>,
}

#[derive(Debug, Clone)]
struct QueuedDispatch {
    spec: DispatchTaskSpec,
    peer_message: Option<Arc<ChatMessage>>,
}

impl From<DispatchTaskSpec> for QueuedDispatch {
    fn from(spec: DispatchTaskSpec) -> Self {
        Self {
            spec,
            peer_message: None,
        }
    }
}

struct ChainTask(Arc<AtomicUsize>);

impl Clone for ChainTask {
    fn clone(&self) -> Self {
        self.0.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(&self.0))
    }
}

impl Drop for ChainTask {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl ChainState {
    fn new(chain_id: &str, max_hops: u32) -> Self {
        Self {
            chain_id: chain_id.to_owned(),
            max_hops,
            hops_used: 0,
            cancelled: false,
            paused_targets: Vec::new(),
            peer_handoffs: HashMap::new(),
            peer_turn_overrides: HashMap::new(),
            paused_dispatches: Vec::new(),
            paused_conflicts: Vec::new(),
            in_flight_tasks: Arc::default(),
        }
    }

    fn reserve(&self) -> ChainTask {
        self.in_flight_tasks.fetch_add(1, Ordering::AcqRel);
        ChainTask(Arc::clone(&self.in_flight_tasks))
    }

    fn pending_peer_handoffs(
        &self,
        target: &str,
        trigger_seq: i64,
    ) -> Option<Vec<Arc<ChatMessage>>> {
        if !self
            .peer_handoffs
            .get(target)?
            .iter()
            .any(|message| message.seq == trigger_seq)
        {
            return None;
        }
        let mut messages = self.peer_handoffs.get(target)?.clone();
        messages.sort_unstable_by_key(|message| message.seq);
        Some(messages)
    }

    fn record_peer_handoff_recovery(&mut self, target: &str, batch: &[Arc<ChatMessage>]) {
        if let Some(messages) = self.peer_handoffs.get_mut(target) {
            messages.retain(|message| !batch.iter().any(|saved| saved.seq == message.seq));
            if messages.is_empty() {
                self.peer_handoffs.remove(target);
            }
        }
    }

    pub fn paused_targets(&self) -> impl ExactSizeIterator<Item = &str> {
        self.paused_targets
            .iter()
            .map(|dispatch| dispatch.spec.target.as_str())
    }

    pub fn has_pending_turns(&self) -> bool {
        self.in_flight_tasks.load(Ordering::Acquire) != 0
    }

    fn paused(&self) -> bool {
        !self.paused_targets.is_empty()
            || !self.paused_dispatches.is_empty()
            || !self.paused_conflicts.is_empty()
    }
}

#[derive(Debug, Clone, Copy)]
enum ConflictResolver {
    Executor,
    Orchestrator,
}

pub struct PendingPermissionEntry {
    pub view: PendingPermissionView,
    pub tx: oneshot::Sender<PermissionResolution>,
}

#[derive(Debug, Clone)]
pub struct PendingDispatch {
    pub dispatch_id: String,
    pub message_id: String,
    pub chain_id: String,
    pub caller: String,
    pub rationale: String,
    pub dispatches: Vec<DispatchTaskSpec>,
}

pub struct SessionRuntime {
    retiring: AtomicBool,
    pub git_merge_lock: Mutex<()>,
    // Turns that edit or merge into the integration checkout reserve it exclusively.
    pub integration_checkout: Arc<RwLock<()>>,
    pub(crate) workspace_restore: Mutex<()>,
    pub(crate) last_workspace_use: AtomicI64,
    pub(crate) git_check: Mutex<crate::git_checks::GitCheckController>,
    pub lifecycle_lock: Mutex<()>,
    pub side_chat_route: Mutex<()>,
    shared_cwd_lock: Mutex<()>,
    read_only_scope: Mutex<std::sync::Weak<ScopedWorkspaceBaseline>>,
    retained_private_baselines: Mutex<HashMap<String, Arc<ScopedWorkspaceBaseline>>>,
    private_baseline_revision: AtomicU64,
    client_message_locks: Mutex<HashMap<uuid::Uuid, std::sync::Weak<Mutex<()>>>>,
    pub member_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pub wait_for_graph: Mutex<WaitForGraph>,
    pub chains: Mutex<HashMap<String, ChainState>>,
    pub active_member_chain: RwLock<HashMap<String, String>>,
    turn_roles: SyncRwLock<HashMap<String, bool>>,
    pub member_statuses: RwLock<HashMap<String, (MemberStatus, Option<String>)>>,
    pub pending_permissions: Mutex<HashMap<String, PendingPermissionEntry>>,
    pub(crate) user_questions: Mutex<crate::questions::UserQuestions>,
    pub pending_dispatches: Mutex<HashMap<String, PendingDispatch>>,
    pub orchestrator_dispatched_turn: Mutex<HashSet<String>>,
    pub curation_recorded_turns: Mutex<HashSet<String>>,
    pub cancel_epoch: RwLock<u64>,
    cancel_signal: watch::Sender<u64>,
    active_turn_cancellations: Mutex<HashMap<String, watch::Sender<u64>>>,
    active_turn_tokens: SyncRwLock<HashMap<String, ActiveMemberTurn>>,
    prompt_accounting: RwLock<HashMap<String, PromptAccounting>>,
}

pub struct CheckoutCleanupGuard<'a> {
    _integration: tokio::sync::OwnedRwLockWriteGuard<()>,
    _members: Vec<tokio::sync::OwnedMutexGuard<()>>,
    _registry: tokio::sync::MutexGuard<'a, HashMap<String, Arc<Mutex<()>>>>,
}

#[derive(Debug)]
enum CheckoutCleanupBlocker {
    Registry,
    Integration,
    Member {
        handle: String,
        lock: Arc<Mutex<()>>,
    },
}

impl CheckoutCleanupBlocker {
    fn description(&self) -> String {
        match self {
            Self::Registry => "member reservation registry".into(),
            Self::Integration => "integration checkout".into(),
            Self::Member { handle, .. } => format!("@{handle}'s checkout"),
        }
    }
}

impl Default for SessionRuntime {
    fn default() -> Self {
        Self {
            retiring: AtomicBool::new(false),
            git_merge_lock: Mutex::new(()),
            integration_checkout: Arc::new(RwLock::new(())),
            workspace_restore: Mutex::new(()),
            last_workspace_use: AtomicI64::new(0),
            git_check: Mutex::default(),
            lifecycle_lock: Mutex::new(()),
            side_chat_route: Mutex::new(()),
            shared_cwd_lock: Mutex::new(()),
            read_only_scope: Mutex::default(),
            retained_private_baselines: Mutex::default(),
            private_baseline_revision: AtomicU64::default(),
            client_message_locks: Mutex::default(),
            member_locks: Mutex::new(HashMap::new()),
            wait_for_graph: Mutex::new(WaitForGraph::new()),
            chains: Mutex::new(HashMap::new()),
            active_member_chain: RwLock::new(HashMap::new()),
            turn_roles: SyncRwLock::default(),
            member_statuses: RwLock::new(HashMap::new()),
            pending_permissions: Mutex::new(HashMap::new()),
            user_questions: Mutex::default(),
            pending_dispatches: Mutex::new(HashMap::new()),
            orchestrator_dispatched_turn: Mutex::new(HashSet::new()),
            curation_recorded_turns: Mutex::new(HashSet::new()),
            cancel_epoch: RwLock::new(0),
            cancel_signal: watch::channel(0).0,
            active_turn_cancellations: Mutex::default(),
            active_turn_tokens: SyncRwLock::default(),
            prompt_accounting: RwLock::default(),
        }
    }
}

impl SessionRuntime {
    /// Keep a user file save separate from turns that use the shared directory.
    pub fn try_lock_shared_workspace(
        &self,
    ) -> Result<tokio::sync::MutexGuard<'_, ()>, tokio::sync::TryLockError> {
        self.shared_cwd_lock.try_lock()
    }

    async fn chain_task(&self, chain_id: &str, max_hops: u32) -> Result<ChainTask, SwitchError> {
        let mut chains = self.chains.lock().await;
        let chain = chains
            .entry(chain_id.to_owned())
            .or_insert_with(|| ChainState::new(chain_id, max_hops));
        if chain.cancelled {
            return Err(SwitchError::Cancelled);
        }
        Ok(chain.reserve())
    }

    fn reap_completed_chains(&self) {
        if let Ok(mut locks) = self.client_message_locks.try_lock() {
            locks.retain(|_, weak| weak.strong_count() != 0);
        }
        let (Ok(mut chains), Ok(dispatches), Ok(dispatched), Ok(git_check)) = (
            self.chains.try_lock(),
            self.pending_dispatches.try_lock(),
            self.orchestrator_dispatched_turn.try_lock(),
            self.git_check.try_lock(),
        ) else {
            return;
        };
        let pending = dispatches
            .values()
            .map(|dispatch| dispatch.chain_id.as_str())
            .collect::<HashSet<_>>();
        chains.retain(|id, chain| {
            chain.has_pending_turns()
                || chain.paused()
                || pending.contains(id.as_str())
                || dispatched.contains(id)
                || git_check.pending_chain() == Some(id.as_str())
        });
        if let Ok(mut active) = self.active_member_chain.try_write() {
            active.retain(|_, chain| chains.contains_key(chain));
        }
    }

    fn idle_for_reclamation(&self) -> bool {
        self.chains.try_lock().is_ok_and(|chains| chains.is_empty())
            && self
                .pending_permissions
                .try_lock()
                .is_ok_and(|pending| pending.is_empty())
            && self
                .pending_dispatches
                .try_lock()
                .is_ok_and(|pending| pending.is_empty())
            && self
                .orchestrator_dispatched_turn
                .try_lock()
                .is_ok_and(|pending| pending.is_empty())
            && self
                .user_questions
                .try_lock()
                .is_ok_and(|questions| questions.is_idle())
            && self
                .wait_for_graph
                .try_lock()
                .is_ok_and(|graph| graph.is_empty())
            && self
                .git_check
                .try_lock()
                .is_ok_and(|check| check.pending_chain().is_none())
            && self
                .active_turn_tokens
                .try_read()
                .is_ok_and(|turns| turns.is_empty())
            && self
                .active_turn_cancellations
                .try_lock()
                .is_ok_and(|turns| turns.is_empty())
            && Arc::strong_count(&self.integration_checkout) == 1
            && self
                .member_locks
                .try_lock()
                .is_ok_and(|locks| locks.values().all(|lock| Arc::strong_count(lock) == 1))
    }

    /// Try the entire reservation atomically. On a failed try every acquired
    /// guard is released before the caller can wait for the contended lock.
    fn try_checkout_cleanup_guard<'a>(
        &self,
        member_handles: impl IntoIterator<Item = &'a str>,
    ) -> Result<CheckoutCleanupGuard<'_>, CheckoutCleanupBlocker> {
        let mut registry = self
            .member_locks
            .try_lock()
            .map_err(|_| CheckoutCleanupBlocker::Registry)?;
        for handle in member_handles {
            registry.entry(handle.to_owned()).or_default();
        }
        let integration = Arc::clone(&self.integration_checkout)
            .try_write_owned()
            .map_err(|_| CheckoutCleanupBlocker::Integration)?;
        let members = registry
            .iter()
            .map(|(handle, lock)| {
                Arc::clone(lock)
                    .try_lock_owned()
                    .map_err(|_| CheckoutCleanupBlocker::Member {
                        handle: handle.clone(),
                        lock: Arc::clone(lock),
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(CheckoutCleanupGuard {
            _integration: integration,
            _members: members,
            _registry: registry,
        })
    }

    /// Archive and delete hold the lifecycle lock and have canceled the
    /// session. Wait on only one checkout lock at a time because an
    /// executor can hold its member lock while finishing integration.
    pub async fn wait_for_checkout_cleanup<'a, 'b>(
        &'a self,
        member_handles: impl IntoIterator<Item = &'b str>,
        deadline: tokio::time::Instant,
    ) -> Result<CheckoutCleanupGuard<'a>, String> {
        let member_handles = member_handles.into_iter().collect::<Vec<_>>();
        loop {
            let blocker = match self.try_checkout_cleanup_guard(member_handles.iter().copied()) {
                Ok(guard) => return Ok(guard),
                Err(blocker) => blocker,
            };
            // Observe this lock's release without holding another reservation
            // that the finalizer may need.
            let wait = async {
                match &blocker {
                    CheckoutCleanupBlocker::Registry => drop(self.member_locks.lock().await),
                    CheckoutCleanupBlocker::Integration => {
                        drop(self.integration_checkout.write().await)
                    }
                    CheckoutCleanupBlocker::Member { lock, .. } => drop(lock.lock().await),
                }
            };
            if tokio::time::timeout_at(deadline, wait).await.is_err() {
                return Err(blocker.description());
            }
            if tokio::time::Instant::now() >= deadline {
                return self
                    .try_checkout_cleanup_guard(member_handles.iter().copied())
                    .map_err(|last_blocker| last_blocker.description());
            }
        }
    }

    fn enter_turn_role<'a>(&'a self, handle: &'a str, purpose: &TurnPurpose) -> TurnRoleGuard<'a> {
        self.turn_roles
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(handle.to_owned(), purpose.is_orchestrator_turn());
        TurnRoleGuard {
            runtime: self,
            handle,
        }
    }

    fn tool_scope(&self, session: &Session, caller: &str) -> SwitchToolScope {
        let is_orchestrator = session.orchestrator_member.as_deref() == Some(caller)
            && self
                .turn_roles
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .get(caller)
                .copied()
                .unwrap_or(true);
        SwitchToolScope {
            is_orchestrator,
            isolation_mode: session.isolation_mode,
            has_project_memory: session.project_id.is_some(),
            is_side_chat: session.side_chat_parent_id.is_some(),
        }
    }

    fn enter_active_turn<'a>(
        &'a self,
        handle: &'a str,
        turn: ActiveMemberTurn,
        lifetime: watch::Sender<()>,
    ) -> ActiveTurnGuard<'a> {
        self.active_turn_tokens
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(handle.to_owned(), turn);
        ActiveTurnGuard {
            runtime: self,
            handle,
            _lifetime: lifetime,
        }
    }

    async fn turn_cancelled(&self, turn: &ActiveMemberTurn) -> bool {
        let epoch = *self.cancel_epoch.read().await;
        epoch != turn.cancel_epoch
            || turn.cancellation.has_changed().unwrap_or(true)
            || self
                .chains
                .lock()
                .await
                .get(&turn.chain_id)
                .is_some_and(|chain| chain.cancelled)
    }

    /// Decide whether publication may start under the same fences as Stop and
    /// direct guidance. The accepted operation performs its I/O after return.
    async fn accept_turn_publication<T>(
        &self,
        turn: &ActiveMemberTurn,
        supervisor: &AcpSupervisor,
        accept: impl FnOnce() -> T,
    ) -> Result<T, AcpError> {
        let epoch = self.cancel_epoch.read().await;
        let _guidance = self.active_turn_cancellations.lock().await;
        if *epoch != turn.cancel_epoch
            || turn.cancellation.has_changed().unwrap_or(true)
            || (turn.github_generation.is_some()
                && turn.github_generation != supervisor.agent_github_generation())
        {
            return Err(AcpError::Cancelled);
        }
        Ok(accept())
    }
}

#[derive(Clone)]
pub(crate) struct ActiveMemberTurn {
    pub(crate) turn_id: String,
    pub(crate) chain_id: String,
    cancel_epoch: u64,
    github_generation: Option<u64>,
    cancellation: watch::Receiver<u64>,
    _cancellation_signal: watch::Sender<u64>,
    finished: watch::Receiver<()>,
    checkout: Option<Arc<IntegrationLease>>,
    pub(crate) workspace: PathBuf,
    pub(crate) activity: Arc<TurnActivity>,
}

struct ActiveTurnGuard<'a> {
    runtime: &'a SessionRuntime,
    handle: &'a str,
    _lifetime: watch::Sender<()>,
}

impl Drop for ActiveTurnGuard<'_> {
    fn drop(&mut self) {
        self.runtime
            .active_turn_tokens
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(self.handle);
    }
}

struct TurnRoleGuard<'a> {
    runtime: &'a SessionRuntime,
    handle: &'a str,
}

struct TurnCancellationRegistration {
    runtime: Arc<SessionRuntime>,
    handle: String,
    signal: watch::Sender<u64>,
}

impl TurnCancellationRegistration {
    fn remove(
        signals: &mut HashMap<String, watch::Sender<u64>>,
        handle: &str,
        signal: &watch::Sender<u64>,
    ) {
        if signals
            .get(handle)
            .is_some_and(|current| current.same_channel(signal))
        {
            signals.remove(handle);
        }
    }
}

impl Drop for TurnCancellationRegistration {
    fn drop(&mut self) {
        if let Ok(mut signals) = self.runtime.active_turn_cancellations.try_lock() {
            Self::remove(&mut signals, &self.handle, &self.signal);
        } else {
            let runtime = Arc::clone(&self.runtime);
            let handle = self.handle.clone();
            let signal = self.signal.clone();
            tokio::spawn(async move {
                Self::remove(
                    &mut *runtime.active_turn_cancellations.lock().await,
                    &handle,
                    &signal,
                );
            });
        }
    }
}

impl Drop for TurnRoleGuard<'_> {
    fn drop(&mut self) {
        self.runtime
            .turn_roles
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(self.handle);
    }
}

pub struct SwitchEngine {
    pub config: RwLock<AppConfig>,
    pub store: Store,
    pub supervisor: Arc<AcpSupervisor>,
    pub quota: Arc<QuotaTracker>,
    pub events_tx: broadcast::Sender<WsEvent>,
    pub self_exe: PathBuf,
    pub internal_mcp_url: RwLock<String>,
    bridge_token: String,
    pub app_paths: AppPaths,
    pub(crate) remote_project_root: Option<PathBuf>,
    pub(crate) agent_github: crate::agent_github::AgentGitHubAccess,
    preview_ports: OnceLock<String>,
    pub(crate) open_shells: OnceLock<crate::workspace::OpenShellCheck>,
    pub skill_mutations: Mutex<()>,
    pub workspace_paths_lock: Mutex<()>,
    pub(crate) monitor: crate::monitor::MonitorManager,
    runtimes: Mutex<HashMap<String, Arc<SessionRuntime>>>,
    runtime_generation: AtomicU64,
}

impl SwitchEngine {
    pub fn new(
        config: AppConfig,
        store: Store,
        supervisor: Arc<AcpSupervisor>,
        quota: Arc<QuotaTracker>,
        self_exe: PathBuf,
        internal_mcp_url: String,
        bridge_token: String,
    ) -> Arc<Self> {
        Self::new_with_paths(
            config,
            store,
            supervisor,
            quota,
            self_exe,
            internal_mcp_url,
            bridge_token,
            AppPaths::resolve(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_paths(
        config: AppConfig,
        store: Store,
        supervisor: Arc<AcpSupervisor>,
        quota: Arc<QuotaTracker>,
        self_exe: PathBuf,
        internal_mcp_url: String,
        bridge_token: String,
        app_paths: AppPaths,
    ) -> Arc<Self> {
        Self::new_with_workspace_root(
            config,
            store,
            supervisor,
            quota,
            self_exe,
            internal_mcp_url,
            bridge_token,
            app_paths,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_workspace_root(
        config: AppConfig,
        store: Store,
        supervisor: Arc<AcpSupervisor>,
        quota: Arc<QuotaTracker>,
        self_exe: PathBuf,
        internal_mcp_url: String,
        bridge_token: String,
        app_paths: AppPaths,
        remote_project_root: Option<PathBuf>,
    ) -> Arc<Self> {
        crate::skills::ensure_builtin_skills(&app_paths, &store);
        let agent_github = crate::agent_github::AgentGitHubAccess::new();
        let (events_tx, _) = broadcast::channel(1024);
        let engine = Arc::new(Self {
            config: RwLock::new(config),
            store,
            supervisor,
            quota,
            events_tx,
            self_exe,
            internal_mcp_url: RwLock::new(internal_mcp_url),
            bridge_token,
            app_paths,
            remote_project_root,
            agent_github,
            preview_ports: OnceLock::new(),
            open_shells: OnceLock::new(),
            skill_mutations: Mutex::new(()),
            workspace_paths_lock: Mutex::new(()),
            monitor: Default::default(),
            runtimes: Mutex::new(HashMap::new()),
            runtime_generation: AtomicU64::new(0),
        });
        engine
            .supervisor
            .set_idle_member_observer(Arc::new(crate::workspace::WorkspaceReaper(Arc::downgrade(
                &engine,
            ))));
        engine
    }

    pub fn configure_preview_ports(&self, ports: String) {
        let _ = self.preview_ports.set(ports);
    }

    fn preview_environment(&self) -> Vec<(String, String)> {
        self.preview_ports.get().map_or_else(Vec::new, |ports| {
            vec![("MH_PORT_PREVIEW_PORTS".into(), ports.clone())]
        })
    }

    fn workspace_environment(&self, cwd: &Path) -> Vec<(String, String)> {
        let mut env = self.preview_environment();
        if let Some((_, capability)) = mh_acp::virtual_worktrees::monitor_hook(cwd) {
            env.push(("MH_VFS_MONITOR_TOKEN".into(), capability));
        }
        env
    }
    pub fn resolve_session_repo_root(&self, session: &Session) -> Result<PathBuf, SwitchError> {
        if let Some(parent) = &session.side_chat_parent_id {
            return self.resolve_session_repo_root(&self.store.get_session(parent)?);
        }
        let root = if let Some(ref pid) = session.project_id {
            self.project_workspace_root(&self.store.get_project(pid)?)?
        } else {
            let base = mh_core::normalize_for_create(&self.app_paths.workspaces_dir)?;
            // Resolve aliases in the configured base without following the session directory.
            let path = base.join(&session.id);
            if self.remote_project_root.is_some() {
                let candidate = mh_core::normalize_for_create(&path)?;
                if candidate.parent() != Some(base.as_path())
                    || candidate.file_name() != Some(session.id.as_ref())
                {
                    return Err(SwitchError::Validation(
                        "Invalid managed session directory.".into(),
                    ));
                }
                candidate
            } else {
                path
            }
        };
        if self.remote_project_root.is_some()
            && session.isolation_mode == IsolationMode::WorktreePerMember
        {
            let integration = mh_acp::worktree::integration_worktree_path(&root, &session.id);
            self.validate_managed_path(&integration)?;
            if let Some(stored) = &session.integration_wt_path {
                self.validate_stored_checkout(Path::new(stored), &integration)?;
            }
        }
        Ok(root)
    }

    pub fn project_directory(&self, stored: &str) -> Result<PathBuf, SwitchError> {
        let path = Path::new(stored);
        let Some(boundary) = &self.remote_project_root else {
            return Ok(path.to_owned());
        };
        let path = mh_core::normalize_for_create(path)?;
        if !path.starts_with(boundary) {
            return Err(SwitchError::Validation(
                "Project is outside the shared workspace.".into(),
            ));
        }
        self.validate_managed_path(&path.join(".meta-harness/worktrees"))?;
        Ok(path)
    }

    pub fn validate_managed_path(&self, path: &Path) -> Result<(), SwitchError> {
        if self.remote_project_root.is_some() && mh_core::normalize_for_create(path)? != path {
            return Err(SwitchError::Validation(
                "Managed worktree directories must stay at their registered paths.".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_stored_checkout(
        &self,
        stored: &Path,
        expected: &Path,
    ) -> Result<(), SwitchError> {
        if self.remote_project_root.is_some() && mh_core::normalize_for_create(stored)? != expected
        {
            return Err(SwitchError::Validation(
                "Reopen the session in its configured workspace.".into(),
            ));
        }
        Ok(())
    }

    pub async fn set_internal_mcp_url(self: &Arc<Self>, url: String) {
        *self.internal_mcp_url.write().await = url;
        self.start_monitors();
    }

    pub fn member_bridge_token(&self, session_id: &str, member: &str) -> String {
        self.workspace_capability(b"mcp-bridge\0", session_id, member)
    }

    pub(crate) fn workspace_capability(
        &self,
        domain: &[u8],
        session_id: &str,
        subject: &str,
    ) -> String {
        use ring::hmac;
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.bridge_token.as_bytes());
        let mut signature = hmac::Context::with_key(&key);
        signature.update(domain);
        signature.update(&(session_id.len() as u64).to_be_bytes());
        signature.update(session_id.as_bytes());
        signature.update(subject.as_bytes());
        hex::encode(signature.sign().as_ref())
    }

    pub async fn get_runtime(&self, session_id: &str) -> Option<Arc<SessionRuntime>> {
        self.runtimes
            .lock()
            .await
            .get(session_id)
            .filter(|runtime| !runtime.retiring.load(Ordering::Acquire))
            .cloned()
    }

    pub async fn runtime_count(&self) -> usize {
        self.runtimes.lock().await.len()
    }

    pub async fn runtime(&self, session_id: &str) -> Result<Arc<SessionRuntime>, SwitchError> {
        loop {
            let generation = self.runtime_generation.load(Ordering::Acquire);
            if let Some(runtime) = self.runtimes.lock().await.get(session_id).cloned() {
                if runtime.retiring.load(Ordering::Acquire) {
                    return Err(SwitchError::Cancelled);
                }
                return Ok(runtime);
            }
            let store = self.store.clone();
            let id = session_id.to_owned();
            tokio::task::spawn_blocking(move || store.get_session(&id))
                .await
                .map_err(std::io::Error::other)?
                .map_err(|error| match error {
                    mh_store::StoreError::NotFound(message) => SwitchError::NotFound(message),
                    error => error.into(),
                })?;
            let mut runtimes = self.runtimes.lock().await;
            // An overlapping deletion could have removed the row after the
            // read. In that case validate again instead of reviving the ID.
            if generation != self.runtime_generation.load(Ordering::Acquire) {
                continue;
            }
            let runtime = runtimes
                .entry(session_id.to_owned())
                .or_insert_with(|| Arc::new(SessionRuntime::default()));
            if runtime.retiring.load(Ordering::Acquire) {
                return Err(SwitchError::Cancelled);
            }
            return Ok(Arc::clone(runtime));
        }
    }

    pub async fn delete_session_state(
        self: &Arc<Self>,
        session_id: &str,
    ) -> Result<(), SwitchError> {
        let runtime = self.runtime(session_id).await?;
        if runtime.retiring.swap(true, Ordering::AcqRel) {
            return Err(SwitchError::Cancelled);
        }
        let engine = Arc::clone(self);
        let id = session_id.to_owned();
        // Complete the transition even if the originating HTTP request ends.
        tokio::spawn(async move {
            let store = engine.store.clone();
            let delete_id = id.clone();
            let result =
                match tokio::task::spawn_blocking(move || store.delete_session(&delete_id)).await {
                    Ok(deleted) => deleted.map_err(SwitchError::from),
                    Err(error) => Err(std::io::Error::other(error).into()),
                };
            let result = match result {
                Ok(()) => Ok(()),
                Err(SwitchError::Store(mh_store::StoreError::NotFound(message))) => {
                    Err(SwitchError::NotFound(message))
                }
                Err(error) => {
                    engine.supervisor.reopen_session(&id).await;
                    runtime.retiring.store(false, Ordering::Release);
                    return Err(error);
                }
            };
            {
                let mut runtimes = engine.runtimes.lock().await;
                runtimes.remove(&id);
                engine.runtime_generation.fetch_add(1, Ordering::Release);
            }
            engine.supervisor.forget_session(&id).await;
            if result.is_ok()
                && let Err(error) = engine.cleanup_status_pages(&id)
            {
                warn!(session_id = id, %error, "Could not clean up status-page files");
            }
            result
        })
        .await
        .map_err(std::io::Error::other)?
    }

    pub async fn reap_idle_runtimes(&self) -> usize {
        let candidates = {
            let runtimes = self.runtimes.lock().await;
            runtimes
                .iter()
                .filter_map(|(id, runtime)| {
                    runtime.reap_completed_chains();
                    (Arc::strong_count(runtime) == 1
                        && runtime.idle_for_reclamation()
                        && runtime
                            .retained_private_baselines
                            .try_lock()
                            .is_ok_and(|baselines| !baselines.is_empty()))
                    .then(|| {
                        (
                            id.clone(),
                            Arc::clone(runtime),
                            runtime.private_baseline_revision.load(Ordering::Acquire),
                        )
                    })
                })
                .collect::<Vec<_>>()
        };
        let mut retired = Vec::new();
        if !candidates.is_empty() {
            let ids: Vec<_> = candidates.iter().map(|(id, _, _)| id.clone()).collect();
            let store = self.store.clone();
            let results = tokio::task::spawn_blocking(move || {
                ids.iter()
                    .map(|id| store.resumable_private_baselines(id))
                    .collect::<Vec<_>>()
            })
            .await;
            if let Ok(results) = results {
                let runtimes = self.runtimes.lock().await;
                for ((id, runtime, revision), result) in candidates.into_iter().zip(results) {
                    let Ok(live) = result.inspect_err(|error| warn!(%error, session_id = id, "Could not reconcile private resume baselines")) else { continue; };
                    // The registry and this candidate are the only owners. Check
                    // for a successor which retained the same baseline while the
                    // database was being read off-thread.
                    if runtimes
                        .get(&id)
                        .is_some_and(|current| Arc::ptr_eq(current, &runtime))
                        && Arc::strong_count(&runtime) == 2
                        && runtime.idle_for_reclamation()
                        && runtime.private_baseline_revision.load(Ordering::Acquire) == revision
                        && let Ok(mut baselines) = runtime.retained_private_baselines.try_lock()
                    {
                        let live: HashSet<_> = live.into_iter().collect();
                        retired.extend(baselines.extract_if(|id, _| !live.contains(id)));
                    }
                }
            }
        }
        if !retired.is_empty() {
            tokio::task::spawn_blocking(move || drop(retired));
        }
        let mut runtimes = self.runtimes.lock().await;
        let before = runtimes.len();
        runtimes.retain(|id, runtime| {
            runtime.reap_completed_chains();
            Arc::strong_count(runtime) != 1
                || !runtime.idle_for_reclamation()
                || !runtime
                    .retained_private_baselines
                    .try_lock()
                    .is_ok_and(|baselines| baselines.is_empty())
                || self.supervisor.session_has_acp_clients(id)
                || self.has_open_workspace_shell(id)
        });
        before - runtimes.len()
    }

    pub async fn session_activity(
        &self,
        session: &Session,
    ) -> Result<mh_core::SessionActivity, SwitchError> {
        let store = self.store.clone();
        let id = session.id.clone();
        let latest = tokio::task::spawn_blocking(move || store.latest_message_seq(&id))
            .await
            .map_err(std::io::Error::other)??;
        let mut activity = mh_core::SessionActivity {
            session_id: session.id.clone(),
            project_id: session.project_id.clone(),
            active_turn_count: 0,
            pending_permission_count: 0,
            pending_question_count: 0,
            hop_paused: false,
            latest_msg_seq: latest,
        };
        if let Some(runtime) = self.get_runtime(&session.id).await {
            activity.active_turn_count = runtime
                .member_statuses
                .read()
                .await
                .values()
                .filter(|(status, _)| {
                    !matches!(
                        status,
                        MemberStatus::Idle | MemberStatus::Hibernated | MemberStatus::Error
                    )
                })
                .count();
            activity.pending_permission_count = runtime.pending_permissions.lock().await.len();
            activity.pending_question_count = runtime.user_questions.lock().await.pending_count();
            activity.hop_paused = runtime.chains.lock().await.values().any(ChainState::paused);
        }
        Ok(activity)
    }

    pub async fn publish_session_activity(&self, session_id: &str) {
        let store = self.store.clone();
        let id = session_id.to_owned();
        if let Ok(Ok(session)) = tokio::task::spawn_blocking(move || store.get_session(&id)).await
            && let Ok(activity) = self.session_activity(&session).await
        {
            let _ = self
                .events_tx
                .send(WsEvent::SessionActivityUpdated { activity });
        }
    }

    pub async fn get_member_statuses(
        &self,
        session_id: &str,
    ) -> HashMap<String, (MemberStatus, Option<String>)> {
        let Some(rt) = self.get_runtime(session_id).await else {
            return HashMap::new();
        };
        let guard = rt.member_statuses.read().await;
        guard.clone()
    }

    pub async fn tool_scope_for_member(
        &self,
        session_id: &str,
        caller: &str,
    ) -> Result<SwitchToolScope, SwitchError> {
        let session = self.store.get_session(session_id)?;
        if session.archived_at.is_some() {
            return Err(SwitchError::Cancelled);
        }
        self.store.get_member(session_id, caller)?;
        Ok(self.tool_scope(&session, caller).await)
    }

    pub(crate) async fn tool_scope(&self, session: &Session, caller: &str) -> SwitchToolScope {
        self.get_runtime(&session.id).await.map_or_else(
            || SwitchToolScope {
                is_orchestrator: session.orchestrator_member.as_deref() == Some(caller),
                isolation_mode: session.isolation_mode,
                has_project_memory: session.project_id.is_some(),
                is_side_chat: session.side_chat_parent_id.is_some(),
            },
            |runtime| runtime.tool_scope(session, caller),
        )
    }

    pub(crate) async fn require_active_mcp_turn(
        &self,
        session_id: &str,
        caller: &str,
        expected: Option<&ActiveMemberTurn>,
    ) -> Result<ActiveMemberTurn, SwitchError> {
        let runtime = self
            .get_runtime(session_id)
            .await
            .ok_or(SwitchError::Cancelled)?;
        let token = || {
            runtime
                .active_turn_tokens
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .get(caller)
                .cloned()
        };
        let turn = token().ok_or(SwitchError::Cancelled)?;
        if expected.is_some_and(|previous| previous.turn_id != turn.turn_id)
            || runtime.turn_cancelled(&turn).await
            || token().is_none_or(|active| active.turn_id != turn.turn_id)
        {
            return Err(SwitchError::Cancelled);
        }
        Ok(turn)
    }

    pub(crate) async fn with_active_mcp_turn(
        &self,
        session_id: &str,
        caller: &str,
        turn: &ActiveMemberTurn,
        record: impl FnOnce() -> Result<(), SwitchError>,
    ) -> Result<(), SwitchError> {
        let rt = self
            .get_runtime(session_id)
            .await
            .ok_or(SwitchError::Cancelled)?;
        let epoch = rt.cancel_epoch.read().await;
        let chains = rt.chains.lock().await;
        let active = rt
            .active_turn_tokens
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        if *epoch == turn.cancel_epoch
            && !turn.cancellation.has_changed().unwrap_or(true)
            && !chains
                .get(&turn.chain_id)
                .is_some_and(|chain| chain.cancelled)
            && active
                .get(caller)
                .is_some_and(|active| active.turn_id == turn.turn_id)
        {
            record()?;
        }
        Ok(())
    }

    pub async fn list_pending_permissions(&self, session_id: &str) -> Vec<PendingPermissionView> {
        let Some(rt) = self.get_runtime(session_id).await else {
            return Vec::new();
        };
        let guard = rt.pending_permissions.lock().await;
        guard.values().map(|e| e.view.clone()).collect()
    }

    pub async fn active_chain_for_member(&self, session_id: &str, handle: &str) -> String {
        let Some(rt) = self.get_runtime(session_id).await else {
            return "chain_mcp".into();
        };
        rt.active_member_chain
            .read()
            .await
            .get(handle)
            .cloned()
            .unwrap_or_else(|| "chain_mcp".into())
    }

    pub async fn chat_adapter_ids(&self, config: &AppConfig) -> HashSet<String> {
        self.supervisor
            .adapter_probe_status(config)
            .await
            .into_iter()
            .filter(|probe| {
                probe.installed && (self.remote_project_root.is_none() || probe.auth_detected)
            })
            .map(|probe| probe.adapter_id)
            .collect()
    }

    pub(crate) async fn available_members(&self, members: &[SessionMember]) -> HashSet<String> {
        let config = self.config.read().await.clone();
        let ready = self.chat_adapter_ids(&config).await;
        members
            .iter()
            .filter(|member| ready.contains(&member.adapter_id))
            .map(|member| member.handle.clone())
            .collect()
    }

    async fn validate_dispatch_targets<'a>(
        &self,
        session_id: &str,
        targets: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), SwitchError> {
        let members = self.store.list_members(session_id)?;
        let available = self.available_members(&members).await;
        validate_available_targets(targets, &available)
    }

    /// Posts a user message and initiates routing (either explicit `@mentions` in parallel
    /// or the configured Orchestrator).
    pub async fn handle_user_message(
        self: &Arc<Self>,
        session_id: &str,
        content: String,
    ) -> Result<ChatMessage, SwitchError> {
        self.handle_user_message_with_overrides(
            session_id,
            content,
            TurnModelSelection::default(),
            HashMap::new(),
            Vec::new(),
            UserMessageContext::default(),
        )
        .await
    }

    pub async fn handle_user_message_with_overrides(
        self: &Arc<Self>,
        session_id: &str,
        content: String,
        defaults: TurnModelSelection,
        recipient_overrides: HashMap<String, TurnModelSelection>,
        images: Vec<ChatImage>,
        client_context: UserMessageContext,
    ) -> Result<ChatMessage, SwitchError> {
        if content.trim().is_empty() && images.is_empty() && client_context.attachments.is_empty() {
            return Err(SwitchError::Validation(
                "Send a message or attach an image.".into(),
            ));
        }
        let session = self.store.get_session(session_id)?;
        let rt = self.runtime(session_id).await?;
        let _side_chat_route = if session.side_chat_parent_id.is_some() {
            Some(rt.side_chat_route.lock().await)
        } else {
            None
        };
        let session = if _side_chat_route.is_some() {
            self.store.get_session(session_id)?
        } else {
            session
        };
        let _client_message_guard = if let Some(id) = client_context.id {
            let lock = {
                let mut locks = rt.client_message_locks.lock().await;
                locks.retain(|_, lock| lock.strong_count() > 0);
                let entry = locks.entry(id).or_default();
                entry.upgrade().unwrap_or_else(|| {
                    let lock = Arc::new(Mutex::new(()));
                    *entry = Arc::downgrade(&lock);
                    lock
                })
            };
            let guard = lock.lock_owned().await;
            if let Some(message) = self.store.get_client_message(session_id, id)? {
                return Ok(message);
            }
            Some(guard)
        } else {
            None
        };
        if session.archived_at.is_some() {
            return Err(SwitchError::Validation(
                "Restore the session before sending a message.".into(),
            ));
        }
        let (compact_first, content) = match compact_command_body(&content) {
            Some("") if images.is_empty() && client_context.attachments.is_empty() => {
                return self
                    .compact_session_with_id(session_id, client_context.id)
                    .await;
            }
            Some(body) => (true, body.to_owned()),
            None => (false, content),
        };
        let mut members = self.store.list_members(session_id)?;
        if session.side_chat_parent_id.is_some()
            && let Some(selected) = &session.orchestrator_member
        {
            members.retain(|member| member.handle == *selected);
        }
        if members.is_empty() {
            return Err(SwitchError::Validation(
                "session has no active members".into(),
            ));
        }

        let clean = |value: Option<&str>| {
            value
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let selection = |handle: &str| {
            let targeted = recipient_overrides.get(handle);
            TurnModelSelection {
                model: clean(targeted.and_then(|choice| choice.model.as_deref()))
                    .or_else(|| clean(defaults.model.as_deref())),
                effort: clean(targeted.and_then(|choice| choice.effort.as_deref()))
                    .or_else(|| clean(defaults.effort.as_deref())),
            }
        };

        let valid_handles: HashSet<String> = members.iter().map(|m| m.handle.clone()).collect();
        let routing = parse_user_mentions(&content, &valid_handles);
        let mut parsed = routing.mentions;
        let available = self.available_members(&members).await;
        let orchestrator = session
            .orchestrator_member
            .as_ref()
            .filter(|handle| available.contains(*handle));
        if routing.needs_intent {
            let cancel_epoch = *rt.cancel_epoch.read().await;
            let candidates: Vec<_> = parsed
                .targets
                .iter()
                .map(|target| target.handle.as_str())
                .collect();
            if let Some(handle) = orchestrator
                && let Some(recipients) = self
                    .resolve_ambiguous_recipients(&session, handle, &content, &candidates)
                    .await
            {
                parsed
                    .targets
                    .retain(|target| recipients.contains(&target.handle));
            } else {
                // A failed classification must not start every agent mentioned in the body.
                parsed.targets.truncate(1);
            }
            if *rt.cancel_epoch.read().await != cancel_epoch
                || self.store.get_session(session_id)?.archived_at.is_some()
            {
                return Err(SwitchError::Cancelled);
            }
        }
        if parsed.has_orchestrator && orchestrator.is_none() {
            return Err(SwitchError::Validation("The session orchestrator is unavailable. Choose an available member from the roster.".into()));
        }
        let chain_id = format!("ch_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);

        let mut recipients: Vec<String> = Vec::new();
        if parsed.has_orchestrator || parsed.is_unmentioned() {
            if let Some(orch) = orchestrator {
                recipients.push(orch.clone());
            } else if let Some(first) = members.iter().find(|m| available.contains(&m.handle)) {
                recipients.push(first.handle.clone());
            }
        } else if parsed.has_all {
            for m in &members {
                if available.contains(&m.handle)
                    && (session.orchestrator_member.as_deref() != Some(&m.handle)
                        || m.role != MemberRole::Orchestrator)
                {
                    recipients.push(m.handle.clone());
                }
            }
        } else {
            for t in &parsed.targets {
                recipients.push(t.handle.clone());
            }
        }
        if recipients.is_empty() {
            return Err(SwitchError::Validation(
                "No harness is available in this session. Check Settings → Harnesses.".into(),
            ));
        }
        validate_available_targets(recipients.iter().map(String::as_str), &available)?;

        if compact_first {
            self.compact_session(session_id).await?;
        }
        let directive_prefix = build_slash_directive_prefix(&parse_slash_tokens(&content));
        let mut dispatch_content = if content.trim().is_empty() {
            "The user attached files.".to_string()
        } else if directive_prefix.is_empty() {
            content.clone()
        } else {
            format!("{directive_prefix}\n{content}")
        };

        if !client_context.attachments.is_empty() {
            let mut remaining = 16 * 1024;
            dispatch_content.push_str("\n\n<attached_files>\n");
            for (file, _) in &client_context.attachments {
                let name = json!(file.filename);
                dispatch_content.push_str(&format!(
                    "- {name} ({} bytes, {}, attachment_read id {})\n",
                    file.bytes.len(),
                    file.mime_type,
                    file.id
                ));
                if let Some(excerpt) = &file.text_excerpt {
                    let end = excerpt.floor_char_boundary(excerpt.len().min(remaining));
                    remaining -= end;
                    if end > 0 {
                        let text = &excerpt[..end];
                        let fence = "`".repeat(
                            3.max(
                                text.split(|character| character != '`')
                                    .map(str::len)
                                    .max()
                                    .unwrap_or(0)
                                    + 1,
                            ),
                        );
                        dispatch_content.push_str(&format!("{fence}\n{text}\n{fence}\n"));
                    }
                }
            }
            dispatch_content.push_str("</attached_files>");
        }
        let (user_msg, should_auto_title) = {
            let _lifecycle = rt.lifecycle_lock.lock().await;
            let current = self.store.get_session(session_id)?;
            if current.archived_at.is_some() {
                return Err(SwitchError::Validation(
                    "Restore the session before sending a message.".into(),
                ));
            }
            let should_auto_title = current.title == "New session"
                && !self.store.has_newer_user_message(session_id, 0)?;
            let message = self.store.append_message_with_attachments(
                NewMessageParams {
                    id: None,
                    session_id: session_id.to_string(),
                    chain_id: chain_id.clone(),
                    parent_msg_id: None,
                    sender_kind: SenderKind::User,
                    sender_id: "user".into(),
                    recipients: recipients.clone(),
                    kind: MessageKind::Text,
                    content: content.clone(),
                    turn_id: None,
                    metadata: json!({
                        "check_fix": client_context.check_fix,
                        "client_message_id": client_context.id,
                        "client_time_zone": client_context
                            .time_zone
                            .as_deref()
                            .filter(|value| mh_core::outbound_proxy::is_valid_time_zone(value)),
                    }),
                },
                &images,
                &client_context.attachments,
            )?;
            (message, should_auto_title)
        };

        let chain = ChainState::new(&chain_id, session.max_hops.max(1));
        let chain_task = chain.reserve();
        rt.chains.lock().await.insert(chain_id.clone(), chain);
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated {
            message: user_msg.clone(),
        });

        if session.guidance_mode == GuidanceMode::Interrupt
            && routing.has_leading_recipients
            && !parsed.has_all
        {
            let active = rt.active_turn_cancellations.lock().await;
            for recipient in &recipients {
                if let Some(signal) = active.get(recipient) {
                    signal.send_modify(|epoch| *epoch = epoch.wrapping_add(1));
                }
            }
        }

        let tasks: Vec<(DispatchTaskSpec, TurnPurpose)> =
            if parsed.has_orchestrator || parsed.is_unmentioned() {
                let TurnModelSelection { model, effort } = selection(&recipients[0]);
                if let Some(orch) = orchestrator {
                    let brief = if model.is_some() || effort.is_some() {
                        format!(
                            "<user_model_preference model=\"{}\" effort=\"{}\"/>\n{}",
                            model.as_deref().unwrap_or("default"),
                            effort.as_deref().unwrap_or("default"),
                            dispatch_content
                        )
                    } else {
                        dispatch_content.clone()
                    };
                    vec![(
                        DispatchTaskSpec {
                            access: Default::default(),
                            target: orch.clone(),
                            model,
                            effort,
                            task_brief: brief,
                            mode: "parallel".into(),
                        },
                        if session.side_chat_parent_id.is_some() {
                            TurnPurpose::Normal
                        } else {
                            TurnPurpose::OrchestratorTriage
                        },
                    )]
                } else {
                    vec![(
                        DispatchTaskSpec {
                            access: Default::default(),
                            target: recipients[0].clone(),
                            model,
                            effort,
                            task_brief: dispatch_content.clone(),
                            mode: "parallel".into(),
                        },
                        TurnPurpose::Normal,
                    )]
                }
            } else if parsed.has_all {
                recipients
                    .into_iter()
                    .map(|r| {
                        let TurnModelSelection { model, effort } = selection(&r);
                        (
                            DispatchTaskSpec {
                                access: Default::default(),
                                target: r,
                                model,
                                effort,
                                task_brief: dispatch_content.clone(),
                                mode: "parallel".into(),
                            },
                            TurnPurpose::Normal,
                        )
                    })
                    .collect()
            } else {
                parsed
                    .targets
                    .into_iter()
                    .map(|t| {
                        let TurnModelSelection { model, effort } = selection(&t.handle);
                        (
                            DispatchTaskSpec {
                                access: Default::default(),
                                target: t.handle,
                                model: t.model_override.or(model),
                                effort: t.effort_override.or(effort),
                                task_brief: dispatch_content.clone(),
                                mode: "parallel".into(),
                            },
                            TurnPurpose::Normal,
                        )
                    })
                    .collect()
            };

        if should_auto_title && let Some((first_task, _)) = tasks.first() {
            let engine = Arc::clone(self);
            let sid = session_id.to_string();
            let raw_prompt = if content.trim().is_empty() {
                "Image attachment".into()
            } else {
                content
            };
            let title_member = first_task.target.clone();
            let queued = chain_task.clone();
            tokio::spawn(async move {
                let _task = queued;
                engine
                    .trigger_auto_session_title(&sid, &title_member, &raw_prompt)
                    .await;
            });
        }

        for (task, purpose) in tasks {
            let engine = Arc::clone(self);
            let sid = session_id.to_string();
            let cid = chain_id.clone();
            let target = task.target.clone();
            let context = TurnContext::UserMessage(user_msg.id.clone());
            let queued = chain_task.clone();
            tokio::spawn(async move {
                let _task = queued;
                match engine
                    .execute_member_turn_with_context(&sid, &cid, task, purpose, context)
                    .await
                {
                    Ok(_) | Err(SwitchError::Cancelled) => {}
                    Err(error) => {
                        warn!(%error, session_id = %sid, chain_id = %cid, target = %target, "spawned user-message turn failed");
                    }
                }
            });
        }

        Ok(user_msg)
    }

    pub async fn resume_turn(
        self: &Arc<Self>,
        session_id: &str,
        message_id: &str,
    ) -> Result<ChatMessage, SwitchError> {
        let rt = self.runtime(session_id).await?;
        let _lifecycle = rt.lifecycle_lock.lock().await;
        let session = self.store.get_session(session_id)?;
        if session.archived_at.is_some() {
            return Err(SwitchError::Validation(
                "Restore the session before resuming a turn.".into(),
            ));
        }
        let source = self.store.get_message(message_id)?;
        if source.metadata["forked_history"] == true {
            return Err(SwitchError::Validation(
                "Send a new message to continue work in this fork.".into(),
            ));
        }
        let Some(turn_id) = source
            .turn_id
            .as_deref()
            .filter(|_| source.session_id == session_id)
        else {
            return Err(SwitchError::NotFound(
                "Turn not found in this session.".into(),
            ));
        };
        let turn = self.store.get_trajectory(turn_id)?;
        if turn.session_id != session_id || turn.member_handle != source.sender_id {
            return Err(SwitchError::NotFound(
                "Turn not found in this session.".into(),
            ));
        }
        let side_chat = session.side_chat_parent_id.is_some();
        if side_chat
            && session
                .orchestrator_member
                .as_deref()
                .is_some_and(|selected| selected != turn.member_handle)
        {
            return Err(SwitchError::Validation(
                "Select this turn’s agent before resuming.".into(),
            ));
        }
        let is_terminal_notice =
            source.metadata["cancelled"] == true || source.metadata["error"] == true;
        let legacy_model_error = turn.adapter_id == "antigravity"
            && source.metadata["turn_complete"] == true
            && mh_acp::is_antigravity_model_error(&source.content);
        if !((is_terminal_notice
            && matches!(turn.status, TurnStatus::Cancelled | TurnStatus::Failed))
            || legacy_model_error)
        {
            return Err(SwitchError::Validation(
                "Choose a cancelled or failed turn to resume.".into(),
            ));
        }
        let check_current = || {
            let resume_seq = source.metadata["resume_anchor_seq"]
                .as_i64()
                .unwrap_or(source.seq);
            if self.store.has_newer_user_message(session_id, resume_seq)? {
                return Err(SwitchError::Validation(
                    "A newer message superseded this turn.".into(),
                ));
            }
            Ok(())
        };
        if let Some(existing) = self.store.resume_notice(session_id, turn_id)? {
            let recovered_publication = existing.sender_kind == SenderKind::System
                && existing.sender_id == "git-broker"
                && existing.kind == MessageKind::MergeNotice
                && existing.metadata["recovered_git_commit"].is_string();
            if !recovered_publication {
                check_current()?;
            }
            return Ok(existing);
        }
        let member = self.store.get_member(session_id, &turn.member_handle)?;
        let is_orchestrator = !side_chat
            && (source.sender_kind == SenderKind::Orchestrator
                || (source.kind == MessageKind::SystemNotice
                    && session.orchestrator_member.as_deref() == Some(&member.handle)));
        let private_git = source
            .metadata
            .get("resume_private_git")
            .map(|value| {
                serde_json::from_value::<PrivateTurnResume>(value.clone()).map_err(|error| {
                    SwitchError::Validation(format!(
                        "Could not read private Git recovery information: {error}"
                    ))
                })
            })
            .transpose()?;
        // An accepted publication may already have advanced the ref. Repair
        // its journal even if this transcript is no longer eligible to launch.
        if let Some(recovery) = &private_git
            && let Some(commit) = self
                .reconcile_private_resume(&rt, &session, &member, is_orchestrator, recovery)
                .await?
        {
            let message = self.store.append_message(NewMessageParams {
                id: None,
                session_id: session_id.to_owned(),
                chain_id: source.chain_id.clone(),
                parent_msg_id: Some(source.id.clone()),
                sender_kind: SenderKind::System,
                sender_id: "git-broker".into(),
                recipients: vec![member.handle.clone()],
                kind: MessageKind::MergeNotice,
                content: format!(
                    "Recovered the earlier Git publication for @{} at `{commit}`.",
                    member.handle
                ),
                turn_id: Some(turn_id.to_owned()),
                metadata: json!({"resumed_turn_id":turn_id,"recovered_git_commit":commit}),
            })?;
            let _ = self.events_tx.send(WsEvent::ChatMessageCreated {
                message: message.clone(),
            });
            return Ok(message);
        }
        check_current()?;
        if is_orchestrator && session.orchestrator_member.as_deref() != Some(&member.handle) {
            return Err(SwitchError::Validation(
                "The orchestrator changed. Restore that role before resuming this turn.".into(),
            ));
        }
        validate_available_targets(
            [member.handle.as_str()],
            &self.available_members(std::slice::from_ref(&member)).await,
        )?;
        let original_chain = source.metadata["resume_chain_id"]
            .as_str()
            .unwrap_or(&source.chain_id)
            .to_owned();
        let brief = match source.metadata["resume_brief"].as_str() {
            Some(brief) => brief.to_owned(),
            None => self
                .store
                .chain_user_content(session_id, &original_chain)?
                .unwrap_or_default(),
        };
        let purpose = if is_orchestrator {
            serde_json::from_value::<ConflictResolution>(
                source.metadata["conflict_resolution"].clone(),
            )
            .ok()
            .map(TurnPurpose::ConflictResolution)
            .unwrap_or(TurnPurpose::OrchestratorTriage)
        } else {
            serde_json::from_value::<ConflictResolution>(
                source.metadata["executor_conflict_resolution"].clone(),
            )
            .map(TurnPurpose::ExecutorConflictResolution)
            .unwrap_or(TurnPurpose::Normal)
        };
        let access = match source.metadata.get("resume_access") {
            Some(access) => serde_json::from_value(access.clone()).map_err(|error| {
                SwitchError::Validation(format!(
                    "Could not restore the turn's access scope: {error}"
                ))
            })?,
            None => mh_core::AccessScopeSpec::default(),
        };
        let inherited_access = match source.metadata.get("resume_inherited_access") {
            Some(access) => serde_json::from_value(access.clone()).map_err(|error| {
                SwitchError::Validation(format!(
                    "Could not restore the turn's inherited access scopes: {error}"
                ))
            })?,
            None => Vec::new(),
        };
        if let Some(recovery) = &private_git {
            let effective = mh_core::EffectiveAccessScope::resolve_with_inherited(
                &member.access,
                &access,
                &inherited_access,
            )
            .map_err(|error| SwitchError::Validation(error.to_string()))?;
            let has_original = rt
                .retained_private_baselines
                .lock()
                .await
                .contains_key(&recovery.baseline_id);
            if effective.read_only
                || (effective.has_restrictions() && !recovery.scoped)
                || (recovery.scoped
                    && recovery.clean_head.is_none()
                    && (!has_original || recovery.member_access != member.access))
            {
                return Err(self.private_resume_error(
                    recovery,
                    "The original write scope or rollback baseline is unavailable for this resume.",
                ));
            }
        }
        let chain_id = format!("ch_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let message = self.store.append_message(NewMessageParams {
            id: None,
            session_id: session_id.into(),
            chain_id: chain_id.clone(),
            parent_msg_id: Some(source.id),
            sender_kind: SenderKind::System,
            sender_id: "switch".into(),
            recipients: vec![member.handle.clone()],
            kind: MessageKind::SystemNotice,
            content: format!("Resuming @{}", member.handle),
            turn_id: None,
            metadata: json!({ "resumed_turn_id": turn_id }),
        })?;
        let chain = ChainState::new(&chain_id, session.max_hops.max(1));
        let queued = chain.reserve();
        rt.chains.lock().await.insert(chain_id.clone(), chain);
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated {
            message: message.clone(),
        });
        let engine = Arc::clone(self);
        let sid = session_id.to_owned();
        let resume_notice_id = message.id.clone();
        tokio::spawn(async move {
            let _task = queued;
            let task = DispatchTaskSpec {
                access,
                target: member.handle,
                model: turn.model,
                effort: turn.effort,
                task_brief: brief,
                mode: "parallel".into(),
            };
            if let Err(error) = engine
                .execute_member_turn_with_context(
                    &sid,
                    &chain_id,
                    task,
                    purpose,
                    TurnContext::Resume {
                        chain: original_chain,
                        inherited_access,
                        private_git: private_git.map(Box::new),
                    },
                )
                .await
                && matches!(
                    engine.store.chain_has_turn_message(&sid, &chain_id),
                    Ok(false)
                )
            {
                let metadata = if matches!(error, SwitchError::Cancelled) {
                    json!({ "cancelled": true })
                } else {
                    json!({ "error": true, "error_stage": "startup", "error_detail": error.to_string() })
                };
                if let Ok(message) = engine.store.update_message(
                    &resume_notice_id,
                    "Could not resume the turn.",
                    Some(metadata),
                ) {
                    let _ = engine
                        .events_tx
                        .send(WsEvent::ChatMessageCompleted { message });
                }
            }
        });
        Ok(message)
    }

    fn private_resume_error(&self, recovery: &PrivateTurnResume, reason: &str) -> SwitchError {
        let stage = WorkerGitStage::retained_location(&self.app_paths.data_dir, &recovery.stage_id)
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| format!("the private Git stage for {}", recovery.stage_id));
        let mut detail = format!(
            "{reason} Preserve a copy of the workspace at {} and the private Git state at {stage} before resetting or deleting the checkout. Review and recover the private commits in a separate worktree.",
            recovery.checkout.display()
        );
        if let Some(material) = &recovery.recovery_material {
            detail.push_str(&format!(
                " The original protected files and index records are saved at {}.",
                material.display()
            ));
        }
        SwitchError::Validation(detail)
    }

    async fn reconcile_private_resume(
        &self,
        runtime: &SessionRuntime,
        session: &Session,
        member: &SessionMember,
        is_orchestrator: bool,
        recovery: &PrivateTurnResume,
    ) -> Result<Option<String>, SwitchError> {
        let root = self.resolve_session_repo_root(session)?;
        let checkout = if is_orchestrator {
            mh_acp::worktree::integration_worktree_path(&root, &session.id)
        } else {
            mh_acp::worktree::member_worktree_path(&root, &session.id, &member.handle)
        };
        if checkout != recovery.checkout {
            return Err(self.private_resume_error(
                recovery,
                "The previous turn belongs to a different checkout.",
            ));
        }
        let member_lock = Arc::clone(
            runtime
                .member_locks
                .lock()
                .await
                .entry(member.handle.clone())
                .or_default(),
        );
        // Never wait on one checkout owner while holding the other reservation.
        let busy = || {
            SwitchError::Validation(
                "The checkout is busy. Resume after the active turn finishes.".into(),
            )
        };
        let _integration = if is_orchestrator {
            Some(
                runtime
                    .integration_checkout
                    .try_write()
                    .map_err(|_| busy())?,
            )
        } else {
            None
        };
        let _member = member_lock.try_lock().map_err(|_| busy())?;
        let verified = verify_turn_checkout(&root, &checkout)
            .await
            .map_err(|error| self.private_resume_error(recovery, &error.to_string()))?;
        if reconcile_retained_publication(&verified, &self.app_paths.data_dir, &recovery.stage_id)
            .await
            .map_err(|error| self.private_resume_error(recovery, &error.to_string()))?
        {
            runtime
                .retained_private_baselines
                .lock()
                .await
                .remove(&recovery.baseline_id);
            Ok(Some(verified.head().to_owned()))
        } else {
            Ok(None)
        }
    }

    pub(crate) async fn send_peer_message(
        self: &Arc<Self>,
        session_id: &str,
        caller: &str,
        to: Vec<String>,
        content: String,
        turn: &ActiveMemberTurn,
    ) -> Result<ChatMessage, SwitchError> {
        let session = self.store.get_session(session_id)?;
        let members = self.store.list_members(session_id)?;
        let valid_handles: HashSet<String> = members.iter().map(|m| m.handle.clone()).collect();
        let chain_id = &turn.chain_id;

        let mentioned = parse_mentions(&content, &valid_handles);
        let mut target_handles = Vec::new();
        for handle in to
            .into_iter()
            .chain(mentioned.targets.into_iter().map(|target| target.handle))
        {
            if valid_handles.contains(&handle)
                && handle != caller
                && !target_handles.contains(&handle)
            {
                target_handles.push(handle);
            }
        }
        if !target_handles.is_empty() {
            let available = self.available_members(&members).await;
            validate_available_targets(target_handles.iter().map(String::as_str), &available)?;
        }

        let sender_kind = if self.tool_scope(&session, caller).await.is_orchestrator {
            SenderKind::Orchestrator
        } else {
            SenderKind::Member
        };

        let mut message = None;
        self.with_active_mcp_turn(session_id, caller, turn, || {
            message = Some(self.store.append_message(NewMessageParams {
                id: None,
                session_id: session_id.to_string(),
                chain_id: chain_id.clone(),
                parent_msg_id: None,
                sender_kind,
                sender_id: caller.to_string(),
                recipients: target_handles.clone(),
                kind: MessageKind::Text,
                content,
                turn_id: Some(turn.turn_id.clone()),
                metadata: json!({ "via": "mcp_chat_send_message" }),
            })?);
            Ok(())
        })
        .await?;
        let msg = message.ok_or(SwitchError::Cancelled)?;
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated {
            message: msg.clone(),
        });

        if !target_handles.is_empty() {
            let peer_message = Arc::new(msg.clone());
            let dispatches = target_handles
                .into_iter()
                .map(|target| QueuedDispatch {
                    spec: DispatchTaskSpec {
                        access: Default::default(),
                        target,
                        model: None,
                        effort: None,
                        task_brief: String::new(),
                        mode: "parallel".into(),
                    },
                    peer_message: Some(Arc::clone(&peer_message)),
                })
                .collect();
            self.enqueue_dispatch_batch(session_id, chain_id, dispatches, &[])
                .await?;
        }

        Ok(msg)
    }

    pub(crate) async fn run_peer_consult(
        self: &Arc<Self>,
        session_id: &str,
        caller: &str,
        target: &str,
        question: &str,
        context_turn_id: Option<String>,
        turn: &ActiveMemberTurn,
    ) -> Result<Value, SwitchError> {
        let runtime = self
            .get_runtime(session_id)
            .await
            .ok_or(SwitchError::Cancelled)?;
        let queued = runtime
            .chain_task(
                &turn.chain_id,
                self.store.get_session(session_id)?.max_hops.max(1),
            )
            .await?;
        let engine = Arc::clone(self);
        let session_id = session_id.to_owned();
        let caller = caller.to_owned();
        let target = target.to_owned();
        let question = question.to_owned();
        let turn = turn.clone();
        // Dropping the MCP request signals cancellation. The task still owns the
        // target turn and runs its normal ACP and trajectory cleanup to completion.
        let (_request, dropped) = oneshot::channel();
        tokio::spawn(async move {
            let _task = queued;
            engine
                .run_peer_consult_task(
                    &session_id,
                    &caller,
                    &target,
                    &question,
                    context_turn_id,
                    turn,
                    dropped,
                )
                .await
        })
        .await
        .map_err(|error| {
            SwitchError::Validation(format!("Peer consultation task failed: {error}"))
        })?
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_peer_consult_task(
        self: &Arc<Self>,
        session_id: &str,
        caller: &str,
        target: &str,
        question: &str,
        context_turn_id: Option<String>,
        mut turn: ActiveMemberTurn,
        mut dropped: oneshot::Receiver<()>,
    ) -> Result<Value, SwitchError> {
        if self.store.get_session(session_id)?.isolation_mode == IsolationMode::SharedCwd {
            return Err(SwitchError::Validation(
                "Synchronous consultations require isolated worktrees. Use chat_send_message in shared folder sessions.".into(),
            ));
        }
        let member = self.store.get_member(session_id, target)?;
        let available = self.available_members(&[member]).await;
        validate_available_targets([target], &available)?;
        let chain_id = &turn.chain_id;
        self.require_active_mcp_turn(session_id, caller, Some(&turn))
            .await?;
        self.try_consume_hop(session_id, chain_id, vec![], &[], None)
            .await?;

        let rt = self
            .get_runtime(session_id)
            .await
            .ok_or(SwitchError::Cancelled)?;
        {
            let mut dag = rt.wait_for_graph.lock().await;
            if let Err(cycle) = dag.try_acquire_edge(caller, target) {
                return Err(SwitchError::CycleDetected(cycle));
            }
        }

        // Guard ensuring DAG edge always releases even if task cancels/errors
        struct DagReleaseGuard {
            rt: Arc<SessionRuntime>,
            caller: String,
            target: String,
            released: bool,
        }
        impl DagReleaseGuard {
            async fn release(mut self) {
                self.rt
                    .wait_for_graph
                    .lock()
                    .await
                    .release_edge(&self.caller, &self.target);
                self.released = true;
            }
        }
        impl Drop for DagReleaseGuard {
            fn drop(&mut self) {
                if self.released {
                    return;
                }
                let rt = Arc::clone(&self.rt);
                let c = self.caller.clone();
                let t = self.target.clone();
                tokio::spawn(async move {
                    rt.wait_for_graph.lock().await.release_edge(&c, &t);
                });
            }
        }
        let dag_guard = DagReleaseGuard {
            rt: Arc::clone(&rt),
            caller: caller.to_string(),
            target: target.to_string(),
            released: false,
        };

        self.require_active_mcp_turn(session_id, caller, Some(&turn))
            .await?;
        if !matches!(dropped.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
            return Err(SwitchError::Cancelled);
        }
        // Dependent readers can use their ancestor's checkout reservation while
        // that turn waits for the answer. Queued writers cannot intervene.
        let dependent = turn
            .checkout
            .as_ref()
            .map(|checkout| Arc::clone(&checkout.dependents).try_read_owned())
            .transpose()
            .map_err(|_| SwitchError::Cancelled)?;
        let q_msg = self.store.append_message(NewMessageParams {
            id: None,
            session_id: session_id.to_string(),
            chain_id: chain_id.clone(),
            parent_msg_id: None,
            sender_kind: SenderKind::Member,
            sender_id: caller.to_string(),
            recipients: vec![target.to_string()],
            kind: MessageKind::ConsultThread,
            content: question.to_string(),
            turn_id: context_turn_id.clone(),
            metadata: json!({
                "consult_role": "question",
                "caller": caller,
                "target": target,
            }),
        })?;
        let _ = self.events_tx.send(WsEvent::SwitchConsultUpdated {
            session_id: session_id.to_string(),
            message: q_msg.clone(),
        });

        self.update_consult_status(session_id, caller, &turn.turn_id, MemberStatus::Consulting)
            .await;

        let timeout_secs = self
            .config
            .read()
            .await
            .switch
            .peer_consult_timeout_secs
            .max(10);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        let brief = if let Some(ctid) = &context_turn_id {
            format!(
                "[Consult from @{caller}] {question}\n(Context turn_id: {ctid}; you may call `trajectory_read` if needed. Answer concisely.)"
            )
        } else {
            format!("[Consult from @{caller}] {question}\n(Answer concisely.)")
        };

        let (signal, _) = watch::channel(turn.cancel_epoch);
        let child = self.execute_member_turn_with_context(
            session_id,
            chain_id,
            DispatchTaskSpec {
                access: Default::default(),
                target: target.to_string(),
                model: None,
                effort: None,
                task_brief: brief,
                mode: "parallel".into(),
            },
            TurnPurpose::PeerConsult {
                caller: caller.to_string(),
                deadline,
            },
            TurnContext::Consult {
                cancellation: signal.clone(),
                checkout: turn.checkout.clone(),
            },
        );
        tokio::pin!(child);
        let result = tokio::select! {
            biased;
            _ = &mut dropped => None,
            _ = turn.finished.changed() => None,
            _ = turn.cancellation.changed() => None,
            result = &mut child => Some(result),
        };
        let result = match result {
            Some(result) => result,
            None => {
                signal.send_modify(|epoch| *epoch = epoch.wrapping_add(1));
                let _ = child.await;
                Err(SwitchError::Cancelled)
            }
        };
        // Release the graph edge and checkout before the caller receives its answer.
        dag_guard.release().await;
        drop(dependent);
        let result = match result {
            Ok(_)
                if self
                    .require_active_mcp_turn(session_id, caller, Some(&turn))
                    .await
                    .is_err()
                    || !matches!(dropped.try_recv(), Err(oneshot::error::TryRecvError::Empty)) =>
            {
                Err(SwitchError::Cancelled)
            }
            result => result,
        };

        if let Err(error) = &result {
            let status = match error {
                SwitchError::Timeout(_) | SwitchError::Acp(AcpError::Timeout(_)) => "Timed out",
                SwitchError::Cancelled | SwitchError::Acp(AcpError::Cancelled) => "Cancelled",
                _ => "Failed",
            };
            let mut metadata = q_msg.metadata.clone();
            metadata["consult_status"] = json!(status);
            if let Ok(message) =
                self.store
                    .update_message(&q_msg.id, &q_msg.content, Some(metadata))
            {
                let _ = self.events_tx.send(WsEvent::SwitchConsultUpdated {
                    session_id: session_id.to_string(),
                    message,
                });
            }
        }
        self.update_consult_status(session_id, caller, &turn.turn_id, MemberStatus::Thinking)
            .await;

        match result {
            Ok((turn_id, answer)) => {
                let a_msg = self.store.append_message(NewMessageParams {
                    id: None,
                    session_id: session_id.to_string(),
                    chain_id: chain_id.clone(),
                    parent_msg_id: Some(q_msg.id.clone()),
                    sender_kind: SenderKind::Member,
                    sender_id: target.to_string(),
                    recipients: vec![caller.to_string()],
                    kind: MessageKind::ConsultThread,
                    content: answer.clone(),
                    turn_id: Some(turn_id.clone()),
                    metadata: json!({
                        "consult_role": "answer",
                        "caller": caller,
                        "target": target,
                    }),
                })?;
                let _ = self.events_tx.send(WsEvent::SwitchConsultUpdated {
                    session_id: session_id.to_string(),
                    message: a_msg,
                });
                Ok(json!({
                    "target": target,
                    "turn_id": turn_id,
                    "answer": answer,
                }))
            }
            Err(SwitchError::Timeout(_) | SwitchError::Acp(AcpError::Timeout(_))) => {
                Err(SwitchError::Timeout(format!(
                    "peer_consult to @{target} timed out after {timeout_secs}s"
                )))
            }
            Err(e) => Err(e),
        }
    }

    async fn update_consult_status(
        &self,
        session_id: &str,
        caller: &str,
        turn_id: &str,
        status: MemberStatus,
    ) {
        let Some(rt) = self.get_runtime(session_id).await else {
            return;
        };
        let graph = rt.wait_for_graph.lock().await;
        if status == MemberStatus::Thinking && graph.has_pending_consult(caller) {
            return;
        }
        let mut statuses = rt.member_statuses.write().await;
        let Some((current, id)) = statuses.get_mut(caller) else {
            return;
        };
        if id.as_deref() != Some(turn_id) {
            return;
        }
        *current = status;
        self.publish_member_status(session_id, caller, status, id.clone());
    }

    pub async fn submit_orchestrator_dispatch(
        self: &Arc<Self>,
        session_id: &str,
        caller: &str,
        rationale: String,
        dispatches: Vec<DispatchTaskSpec>,
    ) -> Result<String, SwitchError> {
        self.submit_dispatch(session_id, caller, rationale, dispatches, None)
            .await
    }

    pub(crate) async fn submit_dispatch(
        self: &Arc<Self>,
        session_id: &str,
        caller: &str,
        rationale: String,
        mut dispatches: Vec<DispatchTaskSpec>,
        turn: Option<&ActiveMemberTurn>,
    ) -> Result<String, SwitchError> {
        let session = self.store.get_session(session_id)?;
        for dispatch in &mut dispatches {
            dispatch.target = dispatch.target.trim().trim_start_matches('@').to_string();
            dispatch.access = std::mem::take(&mut dispatch.access)
                .validate()
                .map_err(|error| SwitchError::Validation(error.to_string()))?;
        }
        self.validate_dispatch_targets(
            session_id,
            dispatches.iter().map(|task| task.target.as_str()),
        )
        .await?;
        let chain_id = if let Some(turn) = turn {
            self.require_active_mcp_turn(session_id, caller, Some(turn))
                .await?
                .chain_id
        } else {
            self.active_chain_for_member(session_id, caller).await
        };
        let rt = self.runtime(session_id).await?;
        let max_hops = self.config.read().await.switch.max_agent_hops_per_user_turn;
        let _task = rt.chain_task(&chain_id, max_hops).await?;
        // Serialize publication with Stop All so a cancelled turn cannot leave a
        // newly actionable card behind after its chain has been stopped.
        let chains = rt.chains.lock().await;
        if chains.get(&chain_id).is_some_and(|chain| chain.cancelled)
            || turn.is_some_and(|turn| turn.cancellation.has_changed().unwrap_or(true))
        {
            return Err(SwitchError::Cancelled);
        }
        if turn.is_some() {
            rt.orchestrator_dispatched_turn
                .lock()
                .await
                .insert(chain_id.clone());
        }

        let dispatch_id = format!("dsp_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let status = if session.confirm_before_dispatch {
            "awaiting_confirmation"
        } else {
            "pending"
        };

        let recipients: Vec<String> = dispatches.iter().map(|d| d.target.clone()).collect();
        let card = self.store.append_message(NewMessageParams {
            id: None,
            session_id: session_id.to_string(),
            chain_id: chain_id.clone(),
            parent_msg_id: None,
            sender_kind: SenderKind::Orchestrator,
            sender_id: caller.to_string(),
            recipients,
            kind: MessageKind::DispatchCard,
            content: rationale.clone(),
            turn_id: None,
            metadata: json!({
                "dispatch_id": dispatch_id,
                "status": status,
                "dispatches": dispatches,
            }),
        })?;
        let pending = PendingDispatch {
            dispatch_id: dispatch_id.clone(),
            message_id: card.id.clone(),
            chain_id: chain_id.clone(),
            caller: caller.to_string(),
            rationale,
            dispatches: dispatches.clone(),
        };

        if session.confirm_before_dispatch {
            rt.pending_dispatches
                .lock()
                .await
                .insert(dispatch_id.clone(), pending.clone());
        }
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated {
            message: card.clone(),
        });
        let _ = self.events_tx.send(WsEvent::SwitchDispatchDecided {
            session_id: session_id.to_string(),
            dispatch_id: dispatch_id.clone(),
            message_id: card.id.clone(),
            status: status.into(),
            rationale: pending.rationale.clone(),
            dispatches: dispatches.clone(),
        });
        drop(chains);

        if !session.confirm_before_dispatch {
            self.launch_dispatch_tasks(session_id, pending).await?;
        }

        Ok(dispatch_id)
    }

    pub async fn confirm_dispatch(
        self: &Arc<Self>,
        session_id: &str,
        dispatch_id: &str,
    ) -> Result<(), SwitchError> {
        let (_, pending, _task) = self
            .take_dispatch_decision(session_id, dispatch_id, "pending")
            .await?;
        self.launch_dispatch_tasks(session_id, pending).await
    }

    async fn take_dispatch_decision(
        &self,
        session_id: &str,
        dispatch_id: &str,
        status: &str,
    ) -> Result<(ChatMessage, PendingDispatch, Option<ChainTask>), SwitchError> {
        let session = self.store.get_session(session_id)?;
        if session.archived_at.is_some() {
            return Err(SwitchError::Cancelled);
        }
        let rt = self.runtime(session_id).await?;
        let mut chains = rt.chains.lock().await;
        let mut pending_dispatches = rt.pending_dispatches.lock().await;
        let (card, payload) = self
            .store
            .take_awaiting_dispatch(session_id, dispatch_id, status)?
            .ok_or_else(|| SwitchError::NotFound(format!("dispatch {dispatch_id}")))?;
        let pending = pending_dispatches
            .remove(dispatch_id)
            .unwrap_or_else(|| PendingDispatch {
                dispatch_id: payload.dispatch_id,
                message_id: card.id.clone(),
                chain_id: card.chain_id.clone(),
                caller: card.sender_id.clone(),
                rationale: card.content.clone(),
                dispatches: payload.dispatches,
            });
        let task = (status == "pending").then(|| {
            chains
                .entry(pending.chain_id.clone())
                .or_insert_with(|| ChainState::new(&pending.chain_id, session.max_hops.max(1)))
                .reserve()
        });
        Ok((card, pending, task))
    }

    fn update_dispatch_status(
        &self,
        pending: &PendingDispatch,
        status: &str,
    ) -> Result<(), SwitchError> {
        let updated = self.store.update_message(
            &pending.message_id,
            &pending.rationale,
            Some(json!({
                "dispatch_id": pending.dispatch_id,
                "status": status,
                "dispatches": pending.dispatches,
            })),
        )?;
        self.publish_dispatch_status(updated, pending, status);
        Ok(())
    }

    fn publish_dispatch_status(
        &self,
        message: ChatMessage,
        pending: &PendingDispatch,
        status: &str,
    ) {
        let session_id = message.session_id.clone();
        let _ = self
            .events_tx
            .send(WsEvent::ChatMessageCompleted { message });
        let _ = self.events_tx.send(WsEvent::SwitchDispatchDecided {
            session_id,
            dispatch_id: pending.dispatch_id.clone(),
            message_id: pending.message_id.clone(),
            status: status.into(),
            rationale: pending.rationale.clone(),
            dispatches: pending.dispatches.clone(),
        });
    }

    pub async fn cancel_dispatch(
        &self,
        session_id: &str,
        dispatch_id: &str,
    ) -> Result<(), SwitchError> {
        let (message, pending, _) = self
            .take_dispatch_decision(session_id, dispatch_id, "cancelled")
            .await?;
        self.publish_dispatch_status(message, &pending, "cancelled");
        Ok(())
    }

    async fn launch_dispatch_tasks(
        self: &Arc<Self>,
        session_id: &str,
        pending: PendingDispatch,
    ) -> Result<(), SwitchError> {
        self.enqueue_dispatch_batch(
            session_id,
            &pending.chain_id,
            pending
                .dispatches
                .iter()
                .cloned()
                .map(QueuedDispatch::from)
                .collect(),
            std::slice::from_ref(&pending),
        )
        .await
    }

    async fn enqueue_dispatch_batch(
        self: &Arc<Self>,
        session_id: &str,
        chain_id: &str,
        dispatches: Vec<QueuedDispatch>,
        cards: &[PendingDispatch],
    ) -> Result<(), SwitchError> {
        let result = async {
            let runtime = self.runtime(session_id).await?;
            let max_hops = self.config.read().await.switch.max_agent_hops_per_user_turn;
            let task = runtime.chain_task(chain_id, max_hops).await?;
            self.validate_dispatch_targets(
                session_id,
                dispatches
                    .iter()
                    .map(|dispatch| dispatch.spec.target.as_str()),
            )
            .await?;
            self.try_consume_hop(session_id, chain_id, dispatches.clone(), cards, None)
                .await?;
            Ok(task)
        }
        .await;
        let status = match &result {
            Ok(_) => Some("dispatched"),
            Err(SwitchError::Cancelled) => Some("cancelled"),
            Err(SwitchError::HopLimitReached { .. }) => None,
            Err(_) => Some("failed"),
        };
        if let Some(status) = status {
            for card in cards {
                self.update_dispatch_status(card, status)?;
            }
        }
        let task = result?;

        let mut sequential = Vec::new();
        for QueuedDispatch { spec, peer_message } in dispatches {
            if spec.mode == "sequential" {
                sequential.push(spec);
            } else {
                let engine = Arc::clone(self);
                let sid = session_id.to_string();
                let cid = chain_id.to_string();
                let target = spec.target.clone();
                let queued = task.clone();
                tokio::spawn(async move {
                    let _task = queued;
                    let context =
                        peer_message.map_or(TurnContext::FollowUp, TurnContext::PeerHandoff);
                    match engine
                        .execute_member_turn_with_context(
                            &sid,
                            &cid,
                            spec,
                            TurnPurpose::AgentDispatch,
                            context,
                        )
                        .await
                    {
                        Ok(_) | Err(SwitchError::Cancelled) => {}
                        Err(error) => {
                            warn!(%error, session_id = %sid, chain_id = %cid, target = %target, "spawned dispatch turn failed");
                        }
                    }
                });
            }
        }

        if !sequential.is_empty() {
            let engine = Arc::clone(self);
            let sid = session_id.to_string();
            let cid = chain_id.to_string();
            tokio::spawn(async move {
                let _task = task;
                for spec in sequential {
                    if engine
                        .execute_member_turn(&sid, &cid, spec, TurnPurpose::AgentDispatch)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }

        Ok(())
    }

    async fn try_consume_hop(
        &self,
        session_id: &str,
        chain_id: &str,
        pending_specs: Vec<QueuedDispatch>,
        cards: &[PendingDispatch],
        conflict: Option<(&ConflictResolution, ConflictResolver, &str)>,
    ) -> Result<(), SwitchError> {
        let rt = self.runtime(session_id).await?;
        let max_hops = self.config.read().await.switch.max_agent_hops_per_user_turn;
        let mut chains = rt.chains.lock().await;
        let chain = chains
            .entry(chain_id.to_string())
            .or_insert_with(|| ChainState::new(chain_id, max_hops));

        if chain.cancelled {
            return Err(SwitchError::Cancelled);
        }
        if chain.hops_used >= chain.max_hops {
            let mut target_names: Vec<String> = pending_specs
                .iter()
                .map(|dispatch| dispatch.spec.target.clone())
                .collect();
            if let Some((conflict, resolver, target)) = conflict {
                target_names.push(target.to_owned());
                chain.paused_conflicts.push((conflict.clone(), resolver));
            }
            for card in cards {
                self.update_dispatch_status(card, "paused")?;
            }
            chain.paused_dispatches.extend_from_slice(cards);
            chain.paused_targets.extend(pending_specs);
            let _ = self.events_tx.send(WsEvent::SwitchHopLimitPaused {
                session_id: session_id.to_string(),
                chain_id: chain_id.to_string(),
                hops_used: chain.hops_used,
                max_hops: chain.max_hops,
                pending_targets: target_names,
            });
            return Err(SwitchError::HopLimitReached {
                chain_id: chain_id.to_string(),
                hops_used: chain.hops_used,
            });
        }

        for dispatch in pending_specs {
            if let Some(message) = dispatch.peer_message {
                chain
                    .peer_handoffs
                    .entry(dispatch.spec.target)
                    .or_default()
                    .push(message);
            }
        }
        chain.hops_used += 1;
        Ok(())
    }

    async fn schedule_executor_resolution(
        self: &Arc<Self>,
        session_id: &str,
        chain_id: &str,
        conflict: ConflictResolution,
    ) {
        let Some(runtime) = self.get_runtime(session_id).await else {
            return;
        };
        let Ok(session) = self.store.get_session(session_id) else {
            return;
        };
        let Ok(queued) = runtime.chain_task(chain_id, session.max_hops.max(1)).await else {
            return;
        };
        if self
            .try_consume_hop(
                session_id,
                chain_id,
                Vec::new(),
                &[],
                Some((
                    &conflict,
                    ConflictResolver::Executor,
                    &conflict.member_handle,
                )),
            )
            .await
            .is_err()
        {
            return;
        }
        let engine = Arc::clone(self);
        let session = session_id.to_owned();
        let chain = chain_id.to_owned();
        tokio::spawn(async move {
            let _task = queued;
            let task = DispatchTaskSpec {
                access: Default::default(),
                target: conflict.member_handle.clone(),
                model: None,
                effort: None,
                task_brief: "Resolve the integration conflict in your executor worktree.".into(),
                mode: "parallel".into(),
            };
            if let Err(error) = engine
                .execute_member_turn(
                    &session,
                    &chain,
                    task,
                    TurnPurpose::ExecutorConflictResolution(conflict.clone()),
                )
                .await
                && !matches!(error, SwitchError::Cancelled)
            {
                engine
                    .schedule_orchestrator_resolution(&session, &chain, conflict)
                    .await;
            }
        });
    }

    async fn schedule_orchestrator_resolution(
        self: &Arc<Self>,
        session_id: &str,
        chain_id: &str,
        conflict: ConflictResolution,
    ) {
        let Ok(session) = self.store.get_session(session_id) else {
            return;
        };
        if session.archived_at.is_some() {
            return;
        }
        let Some(runtime) = self.get_runtime(session_id).await else {
            return;
        };
        let Ok(queued) = runtime.chain_task(chain_id, session.max_hops.max(1)).await else {
            return;
        };
        let orchestrator = session
            .orchestrator_member
            .as_deref()
            .and_then(|handle| self.store.get_member(session_id, handle).ok());
        if let Some(orchestrator) = orchestrator
            && self.available_members(std::slice::from_ref(&orchestrator)).await.contains(&orchestrator.handle)
        {
            if self
                .try_consume_hop(
                    session_id,
                    chain_id,
                    Vec::new(),
                    &[],
                    Some((&conflict, ConflictResolver::Orchestrator, &orchestrator.handle)),
                )
                .await
                .is_err()
            {
                return;
            }
            let engine = Arc::clone(self);
            let session = session_id.to_owned();
            let chain = chain_id.to_owned();
            let target = orchestrator.handle.clone();
            tokio::spawn(async move {
                let _task = queued;
                match engine.execute_member_turn(
                    &session, &chain,
                    DispatchTaskSpec {
                        access: Default::default(),
                        target: orchestrator.handle, model: None, effort: Some("high".into()),
                        task_brief: "Resolve the worktree merge conflict.".into(), mode: "parallel".into(),
                    },
                    TurnPurpose::ConflictResolution(conflict),
                ).await {
                    Ok(_) | Err(SwitchError::Cancelled) => {}
                    Err(error) => {
                        warn!(%error, session_id = %session, chain_id = %chain, target = %target, "spawned conflict-resolution turn failed");
                    }
                }
            });
        } else if let Ok(message) = self.store.append_message(NewMessageParams {
            id: None, session_id: session_id.to_owned(), chain_id: chain_id.to_owned(),
            parent_msg_id: None, sender_kind: SenderKind::System, sender_id: "git-broker".into(),
            recipients: vec![conflict.member_handle.clone()], kind: MessageKind::MergeNotice,
            content: format!("The conflict on `{}` is still open. Ask @{} to resolve it in the executor worktree or assign an orchestrator to finish the merge.", conflict.member_branch, conflict.member_handle),
            turn_id: Some(conflict.source_turn_id),
            metadata: json!({"conflict_unresolved":true, "member_branch":conflict.member_branch,
                "target":conflict.member_handle, "conflicting_files":conflict.conflicting_files}),
        }) {
            let _ = self.events_tx.send(WsEvent::ChatMessageCreated { message });
        }
    }

    pub async fn continue_chain(
        self: &Arc<Self>,
        session_id: &str,
        chain_id: &str,
        extra_hops: u32,
    ) -> Result<(), SwitchError> {
        let rt = self
            .get_runtime(session_id)
            .await
            .ok_or_else(|| SwitchError::NotFound(format!("chain {chain_id}")))?;
        let (pending_specs, cards, conflicts, _task) = {
            let mut chains = rt.chains.lock().await;
            let chain = chains
                .get_mut(chain_id)
                .ok_or_else(|| SwitchError::NotFound(format!("chain {chain_id}")))?;
            if chain.cancelled {
                return Err(SwitchError::Cancelled);
            }
            chain.max_hops = chain.max_hops.saturating_add(extra_hops.max(1));
            (
                std::mem::take(&mut chain.paused_targets),
                std::mem::take(&mut chain.paused_dispatches),
                std::mem::take(&mut chain.paused_conflicts),
                chain.reserve(),
            )
        };
        for (conflict, resolver) in conflicts {
            match resolver {
                ConflictResolver::Executor => {
                    self.schedule_executor_resolution(session_id, chain_id, conflict)
                        .await
                }
                ConflictResolver::Orchestrator => {
                    self.schedule_orchestrator_resolution(session_id, chain_id, conflict)
                        .await
                }
            }
        }
        if !pending_specs.is_empty() {
            self.enqueue_dispatch_batch(session_id, chain_id, pending_specs, &cards)
                .await?;
        }
        Ok(())
    }

    pub async fn resolve_permission(
        &self,
        session_id: &str,
        request_id: &str,
        option_id: String,
        allow_pattern: Option<String>,
    ) -> Result<(), SwitchError> {
        let rt = self
            .get_runtime(session_id)
            .await
            .ok_or_else(|| SwitchError::NotFound(format!("permission {request_id}")))?;
        let mut pending = rt.pending_permissions.lock().await;
        let view = &pending
            .get(request_id)
            .ok_or_else(|| SwitchError::NotFound(format!("permission {request_id}")))?
            .view;
        let option = view
            .options
            .iter()
            .find(|option| option.option_id == option_id)
            .ok_or_else(|| SwitchError::Validation("unknown permission option".into()))?;
        let allowed = option.kind.starts_with("allow");
        if let Some(ref pat) = allow_pattern {
            if option.kind != "allow_always"
                || view.suggested_pattern.as_deref() != Some(pat.as_str())
            {
                return Err(SwitchError::Validation("invalid permission pattern".into()));
            }
            self.store
                .add_permission_rule(session_id, "terminal", pat, "allow")?;
        }
        let entry = pending
            .remove(request_id)
            .ok_or_else(|| SwitchError::NotFound(format!("permission {request_id}")))?;
        drop(pending);
        let decision = if allowed { "allowed" } else { "rejected" };

        let _ = self.events_tx.send(WsEvent::PermissionResolved {
            session_id: session_id.to_string(),
            request_id: request_id.to_string(),
            decision: decision.into(),
        });
        let _ = entry.tx.send(PermissionResolution::Selected {
            option_id,
            allow_pattern,
        });
        Ok(())
    }

    pub(crate) async fn cancel_github_turns(&self, members: Vec<(String, String)>) {
        for (session, member) in members {
            if let Some(runtime) = self.get_runtime(&session).await {
                let _fence = runtime.active_turn_cancellations.lock().await;
                let turns = runtime
                    .active_turn_tokens
                    .read()
                    .unwrap_or_else(PoisonError::into_inner);
                if let Some(turn) = turns.get(&member)
                    && turn.github_generation.is_some()
                {
                    turn._cancellation_signal
                        .send_modify(|generation| *generation = generation.wrapping_add(1));
                }
            }
        }
    }

    pub async fn cancel_member_turn(
        &self,
        session_id: &str,
        member: &str,
    ) -> Result<bool, SwitchError> {
        self.store.get_member(session_id, member)?;
        let Some(runtime) = self.get_runtime(session_id).await else {
            return Ok(false);
        };
        let turn_id = {
            let signals = runtime.active_turn_cancellations.lock().await;
            let Some(signal) = signals.get(member) else {
                return Ok(false);
            };
            signal.send_modify(|epoch| *epoch = epoch.wrapping_add(1));
            runtime
                .active_turn_tokens
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .get(member)
                .map(|turn| turn.turn_id.clone())
        };
        if let Some(turn_id) = turn_id {
            self.cancel_permissions(session_id, &runtime, Some(&turn_id))
                .await;
            self.close_questions(session_id, Some(&turn_id)).await;
        }
        Ok(true)
    }

    pub async fn cancel_all_in_session(&self, session_id: &str) {
        self.stop_monitor(session_id).await;
        let rt = {
            let runtimes = self.runtimes.lock().await;
            let Some(rt) = runtimes.get(session_id) else {
                // A recovered card still needs to become non-actionable.
                // Serialize this with creation of a runtime for confirmation.
                self.cancel_persisted_dispatches(session_id);
                return;
            };
            Arc::clone(rt)
        };
        {
            let mut epoch = rt.cancel_epoch.write().await;
            *epoch += 1;
            rt.cancel_signal.send_replace(*epoch);
            for signal in rt.active_turn_cancellations.lock().await.values() {
                signal.send_modify(|generation| *generation = generation.wrapping_add(1));
            }
        }
        rt.git_check.lock().await.cancel();
        {
            let mut chains = rt.chains.lock().await;
            rt.orchestrator_dispatched_turn.lock().await.clear();
            if self.cancel_persisted_dispatches(session_id) {
                rt.pending_dispatches.lock().await.clear();
            }
            for c in chains.values_mut() {
                c.cancelled = true;
                c.paused_targets.clear();
                c.peer_handoffs.clear();
                c.paused_conflicts.clear();
                c.paused_dispatches.retain(|card| {
                    match self.update_dispatch_status(card, "cancelled") {
                        Ok(()) => false,
                        Err(error) => {
                            warn!(%error, "Could not cancel a dispatch card");
                            true
                        }
                    }
                });
            }
        }
        self.cancel_permissions(session_id, &rt, None).await;
        self.close_questions(session_id, None).await;
        self.publish_session_activity(session_id).await;
    }

    fn cancel_persisted_dispatches(&self, session_id: &str) -> bool {
        match self.store.cancel_awaiting_dispatches(session_id) {
            Ok(messages) => {
                for message in messages {
                    if let Ok(payload) = serde_json::from_value::<mh_store::PendingDispatchPayload>(
                        message.metadata.clone(),
                    ) {
                        let pending = PendingDispatch {
                            dispatch_id: payload.dispatch_id,
                            message_id: message.id.clone(),
                            chain_id: message.chain_id.clone(),
                            caller: message.sender_id.clone(),
                            rationale: message.content.clone(),
                            dispatches: payload.dispatches,
                        };
                        self.publish_dispatch_status(message, &pending, "cancelled");
                    } else {
                        let _ = self
                            .events_tx
                            .send(WsEvent::ChatMessageCompleted { message });
                    }
                }
                true
            }
            Err(error) => {
                warn!(%error, "Could not cancel awaiting dispatch cards");
                false
            }
        }
    }

    async fn cancel_permissions(
        &self,
        session_id: &str,
        rt: &SessionRuntime,
        turn_id: Option<&str>,
    ) {
        let mut pending = rt.pending_permissions.lock().await;
        for (request_id, entry) in pending.extract_if(|_, entry| {
            turn_id.is_none_or(|id| entry.view.turn_id.as_deref() == Some(id))
        }) {
            let _ = entry.tx.send(PermissionResolution::Cancelled);
            let _ = self.events_tx.send(WsEvent::PermissionResolved {
                session_id: session_id.to_string(),
                request_id,
                decision: "cancelled".into(),
            });
        }
    }

    /// Executes a single ACP turn for `task.target`, handling worktree isolation, delta sync,
    /// streaming updates, post-turn Git integration, conflict escalation, and memory curation.
    pub fn execute_member_turn<'a>(
        self: &'a Arc<Self>,
        session_id: &'a str,
        chain_id: &'a str,
        task: DispatchTaskSpec,
        purpose: TurnPurpose,
    ) -> BoxTurnFuture<'a> {
        self.execute_member_turn_with_context(
            session_id,
            chain_id,
            task,
            purpose,
            TurnContext::FollowUp,
        )
    }

    fn execute_member_turn_with_context<'a>(
        self: &'a Arc<Self>,
        session_id: &'a str,
        chain_id: &'a str,
        mut task: DispatchTaskSpec,
        purpose: TurnPurpose,
        context: TurnContext,
    ) -> BoxTurnFuture<'a> {
        Box::pin(async move {
            let rt = self.runtime(session_id).await?;
            let epoch_at_start = *rt.cancel_signal.borrow();
            let max_hops = self.config.read().await.switch.max_agent_hops_per_user_turn;
            let _task = rt.chain_task(chain_id, max_hops).await?;
            let deadline = match &purpose {
                TurnPurpose::PeerConsult { deadline, .. } => Some(*deadline),
                _ => None,
            };
            let (consult_cancellation, borrowed_checkout) = match &context {
                TurnContext::Consult {
                    cancellation,
                    checkout,
                } => (Some(cancellation), checkout.as_ref()),
                _ => (None, None),
            };
            let mut cancellation = consult_cancellation
                .unwrap_or(&rt.cancel_signal)
                .subscribe();
            if *cancellation.borrow_and_update() != epoch_at_start {
                return Err(SwitchError::Cancelled);
            }
            let is_orchestrator_context = purpose.is_orchestrator_turn();
            let inherited = context.inherited_access();
            let side_chat = self.store.get_session(session_id)?.side_chat_parent_id;
            task.access.read_only |= side_chat.is_some()
                || matches!(
                    purpose,
                    TurnPurpose::PeerConsult { .. } | TurnPurpose::MemoryCuration
                );
            let turn_read_only =
                task.access.read_only || inherited.iter().any(|scope| scope.read_only);
            let member_lock = {
                let mut map = rt.member_locks.lock().await;
                Arc::clone(
                    map.entry(task.target.clone())
                        .or_insert_with(|| Arc::new(Mutex::new(()))),
                )
            };
            let (_member_guard, checkout, session, mut member) = loop {
                let session = self.store.get_session(session_id)?;
                if session.archived_at.is_some() {
                    return Err(SwitchError::Cancelled);
                }
                let member = self.store.get_member(session_id, &task.target)?;
                let read_only = member.access.read_only || turn_read_only;
                let uses_integration = (is_orchestrator_context || read_only)
                    && session.isolation_mode == IsolationMode::WorktreePerMember;
                let (guard, checkout) = if let Some(borrowed) = borrowed_checkout {
                    // A busy executor may need this reservation to finish Git integration.
                    // Waiting for it here would stop the caller from releasing the reservation.
                    let guard = member_lock.try_lock().map_err(|_| {
                        SwitchError::Validation(format!(
                            "@{} is busy. Send an asynchronous handoff with chat_send_message.",
                            task.target
                        ))
                    })?;
                    (guard, Some(Arc::clone(borrowed)))
                } else if uses_integration {
                    let (member, checkout) = reserve_integration_turn(
                        &rt.integration_checkout,
                        &member_lock,
                        !read_only,
                        &mut cancellation,
                        deadline,
                    )
                    .await?;
                    (member, Some(checkout))
                } else {
                    (
                        wait_for_turn_lock(
                            &mut cancellation,
                            deadline,
                            member_lock.lock(),
                            "Waiting for the member",
                        )
                        .await?,
                        None,
                    )
                };
                let current_session = self.store.get_session(session_id)?;
                let current_member = self.store.get_member(session_id, &task.target)?;
                if session.isolation_mode == current_session.isolation_mode
                    && read_only == (current_member.access.read_only || turn_read_only)
                {
                    break (guard, checkout, current_session, current_member);
                }
            };
            let access = mh_core::EffectiveAccessScope::resolve_with_inherited(
                &member.access,
                &task.access,
                inherited,
            )
            .map_err(|error| SwitchError::Validation(error.to_string()))?;
            let side_parent = side_chat
                .as_deref()
                .map(|id| self.store.get_session(id))
                .transpose()?;
            let parent_runtime = if let Some(parent) = &side_parent {
                Some(self.runtime(&parent.id).await?)
            } else {
                None
            };
            let workspace_runtime = parent_runtime.as_ref().unwrap_or(&rt);
            let parent_isolated = side_parent
                .as_ref()
                .is_some_and(|parent| parent.isolation_mode == IsolationMode::WorktreePerMember);
            // Reserve the parent's checkout for the whole side turn. A parent
            // writer or workspace cleanup must wait for this reader to exit.
            let _parent_checkout = if side_parent.is_some() {
                Some(
                    wait_for_turn_lock(
                        &mut cancellation,
                        deadline,
                        workspace_runtime.integration_checkout.read(),
                        "Waiting for the parent integration checkout",
                    )
                    .await?,
                )
            } else {
                None
            };
            let _parent_shared = if side_parent.is_some() && !parent_isolated {
                Some(
                    wait_for_turn_lock(
                        &mut cancellation,
                        deadline,
                        workspace_runtime.shared_cwd_lock.lock(),
                        "Waiting for the parent shared workspace",
                    )
                    .await?,
                )
            } else {
                None
            };
            let side_parent = side_parent
                .map(|parent| self.store.get_session(&parent.id))
                .transpose()?;
            if side_parent
                .as_ref()
                .is_some_and(|parent| parent.archived_at.is_some())
            {
                return Err(SwitchError::Validation(
                    "Restore the parent chat before continuing this side chat.".into(),
                ));
            }
            let uses_integration = (is_orchestrator_context || access.read_only)
                && (session.isolation_mode == IsolationMode::WorktreePerMember || parent_isolated);
            let integration_write = uses_integration && !access.read_only;
            if session.archived_at.is_some() {
                return Err(SwitchError::Cancelled);
            }
            let _shared_cwd_guard = if session.isolation_mode == IsolationMode::SharedCwd {
                Some(
                    wait_for_turn_lock(
                        &mut cancellation,
                        deadline,
                        rt.shared_cwd_lock.lock(),
                        "Waiting for the shared workspace",
                    )
                    .await?,
                )
            } else {
                None
            };
            if *rt.cancel_epoch.read().await != epoch_at_start
                || rt
                    .chains
                    .lock()
                    .await
                    .get(chain_id)
                    .is_some_and(|chain| chain.cancelled)
            {
                return Err(SwitchError::Cancelled);
            }

            let handoffs = if let TurnContext::PeerHandoff(trigger) = &context {
                let chains = rt.chains.lock().await;
                let chain = chains.get(chain_id).ok_or(SwitchError::Cancelled)?;
                let Some(handoffs) = chain.pending_peer_handoffs(&task.target, trigger.seq) else {
                    // An earlier turn already has a recovery record for this message.
                    return Err(SwitchError::Cancelled);
                };
                if let Some(settings) = chain.peer_turn_overrides.get(&task.target) {
                    task.model.clone_from(&settings.model);
                    task.effort.clone_from(&settings.effort);
                }
                let mut brief = if handoffs.len() > 1 {
                    String::from(
                        "Handle these queued peer handoffs in order. Address each distinct request.\n\n",
                    )
                } else {
                    String::new()
                };
                for (index, message) in handoffs.iter().enumerate() {
                    if index != 0 {
                        brief.push_str("\n\n");
                    }
                    brief.push_str(&format!(
                        "From @{} (chat message {}):\n{}",
                        message.sender_id, message.seq, message.content
                    ));
                }
                task.task_brief = brief;
                handoffs
            } else {
                Vec::new()
            };

            let project_root = self.resolve_session_repo_root(&session)?;
            if side_parent.is_none()
                && session.project_id.is_none()
                && !project_root.join(".git").exists()
            {
                tokio::fs::create_dir_all(&project_root).await?;
                if let Err(error) = init_git_repo(&project_root).await {
                    warn!(%error, session_id = %session.id, path = %project_root.display(), "Could not initialize git repository for quick session");
                }
            }
            let previous_cwd = member.worktree_path.clone();
            let adapter = self.supervisor.adapter_activity(&member.adapter_id).await;
            let _adapter_use = if consult_cancellation.is_some() {
                // A queued profile change may be waiting on the caller's adapter read guard.
                adapter.try_read_owned().map_err(|_| SwitchError::Validation(format!(
                    "@{}'s harness profile is busy. Send an asynchronous handoff with chat_send_message.", task.target
                )))?
            } else {
                wait_for_turn_lock(
                    &mut cancellation,
                    deadline,
                    adapter.read_owned(),
                    "Waiting for the harness",
                )
                .await?
            };
            // Queue time does not consume the curation turn's execution budget.
            let deadline = if matches!(purpose, TurnPurpose::MemoryCuration) {
                Some(tokio::time::Instant::now() + Duration::from_secs(25))
            } else {
                deadline
            };
            let cfg = self.config.read().await.clone();
            let adapter_cfg = cfg
                .adapters
                .get(&member.adapter_id)
                .cloned()
                .ok_or_else(|| SwitchError::NotFound(format!("adapter {}", member.adapter_id)))?;

            // Queued turns watch the session signal. Once this turn owns its member,
            // give it a private signal so direct guidance can leave other turns alone.
            let (turn_cancel_signal, mut cancellation) = {
                let epoch = rt.cancel_epoch.read().await;
                if *epoch != epoch_at_start {
                    return Err(SwitchError::Cancelled);
                }
                let (signal, receiver) = if let Some(signal) = consult_cancellation {
                    if cancellation.has_changed().unwrap_or(true) {
                        return Err(SwitchError::Cancelled);
                    }
                    (signal.clone(), cancellation)
                } else {
                    watch::channel(*epoch)
                };
                rt.active_turn_cancellations
                    .lock()
                    .await
                    .insert(member.handle.clone(), signal.clone());
                (signal, receiver)
            };
            let _cancellation_registration = TurnCancellationRegistration {
                runtime: Arc::clone(&rt),
                handle: member.handle.clone(),
                signal: turn_cancel_signal.clone(),
            };

            rt.active_member_chain
                .write()
                .await
                .insert(member.handle.clone(), chain_id.to_string());

            // The harness can request tools while establishing its ACP session.
            let turn_role = rt.enter_turn_role(&task.target, &purpose);

            let workspace_start = std::time::Instant::now();
            let (work_cwd, work_branch) = if let Some(parent) = &side_parent {
                (self.session_workspace(parent).await?, None)
            } else {
                self.prepare_member_cwd(
                    &session,
                    &project_root,
                    &mut member,
                    is_orchestrator_context || access.read_only,
                )
                .await?
            };
            let temporary_checkout = side_parent.is_none()
                && access.read_only
                && uses_integration
                && ((!is_orchestrator_context && !member.access.read_only)
                    || previous_cwd
                        .as_deref()
                        .map(Path::new)
                        .is_some_and(|previous| previous != dunce::simplified(&work_cwd))
                    || (member.worktree_branch.is_some() && member.worktree_branch != work_branch));
            let managed_local = session.isolation_mode == IsolationMode::WorktreePerMember
                && !mh_acp::ssh_worktrees::is_remote(&project_root);
            let visible_turn = !matches!(
                purpose,
                TurnPurpose::MemoryCuration | TurnPurpose::PeerConsult { .. }
            );
            let (mut fs_isolation, checked_workspace) = self
                .prepare_worker_fs_policy(
                    side_parent.as_ref().unwrap_or(&session),
                    &project_root,
                    &work_cwd,
                    access.read_only || !visible_turn,
                )
                .await?;
            self.configure_agent_development(
                fs_isolation.as_mut(),
                session_id,
                &member.handle,
                &purpose,
                &access,
            )
            .await?;
            let verified = if managed_local {
                let checkout = match checked_workspace {
                    Some(checkout) => checkout,
                    None => verify_turn_checkout(&project_root, &work_cwd).await?,
                };
                checkout.require_managed_head()?;
                Some(checkout)
            } else {
                None
            };
            // An existing worktree may have been recorded with an alias in its parent path.
            let scope_cwd = verified
                .as_ref()
                .map_or(work_cwd.as_path(), |checkout| checkout.checkout());
            if integration_write {
                let unfinished_merge = if let Some(checkout) = &verified {
                    tokio::fs::try_exists(checkout.git_dir().join("MERGE_HEAD")).await?
                } else {
                    mh_acp::worktree::worktree_has_merge(&work_cwd).await?
                };
                if unfinished_merge {
                    return Err(SwitchError::Validation("Finish or abort the integration worktree's existing merge before starting another turn.".into()));
                }
            }
            let private_checkout = verified.as_ref().filter(|_| {
                cfg!(target_os = "linux")
                    && fs_isolation.is_some()
                    && !access.read_only
                    && visible_turn
            });
            let resume_git = context.private_git();
            if let Some(recovery) = resume_git
                && (private_checkout
                    .is_none_or(|checkout| checkout.checkout() != recovery.checkout)
                    || (access.has_restrictions() && !recovery.scoped))
            {
                return Err(self.private_resume_error(
                    recovery,
                    "The previous turn's private checkout is unavailable.",
                ));
            }
            let turn_id = format!("turn_{}", uuid::Uuid::new_v4().simple());
            let scratch = self.app_paths.data_dir.join("tmp");
            let mut recovery_material = None;
            #[cfg(target_os = "linux")]
            let isolated_side_chat = side_parent.is_some()
                && mh_acp::signal_scope::workers_scoped()
                && fs_isolation
                    .as_ref()
                    .is_some_and(|policy| policy.read_only_workspace);
            #[cfg(not(target_os = "linux"))]
            let isolated_side_chat = false;
            let protected_baseline = if let Some(recovery) =
                resume_git.filter(|resume| resume.scoped)
            {
                let checkout = private_checkout.ok_or_else(|| {
                    self.private_resume_error(
                        recovery,
                        "The original checkout could not be verified.",
                    )
                })?;
                let retained = rt
                    .retained_private_baselines
                    .lock()
                    .await
                    .get(&recovery.baseline_id)
                    .cloned();
                if let Some(baseline) = retained
                    && recovery.member_access == member.access
                {
                    Some(baseline)
                } else if let Some(head) = &recovery.clean_head {
                    Some(Arc::new(
                        ScopedWorkspaceBaseline::from_clean_verified_checkout(
                            checkout, head, &scratch,
                        )
                        .await
                        .map_err(|error| self.private_resume_error(recovery, &error.to_string()))?,
                    ))
                } else {
                    return Err(self.private_resume_error(
                        recovery,
                        "The original rollback baseline or write scope is unavailable.",
                    ));
                }
            } else if isolated_side_chat {
                // Landlock and broker policy keep this checkout read-only from initialization onward.
                None
            } else if access.read_only && uses_integration {
                // Concurrent readers must restore from the same pre-turn snapshot.
                // A nested consult can use it without waiting for the caller's turn.
                let mut shared = workspace_runtime.read_only_scope.lock().await;
                if let Some(baseline) = shared.upgrade() {
                    Some(baseline)
                } else {
                    let baseline =
                        Arc::new(capture_scoped_workspace(scope_cwd, &access, &scratch).await?);
                    *shared = Arc::downgrade(&baseline);
                    Some(baseline)
                }
            } else if access.has_restrictions()
                || (private_checkout.is_some() && resume_git.is_none())
            {
                let mut baseline = capture_scoped_workspace(scope_cwd, &access, &scratch).await?;
                if visible_turn && access.has_restrictions() && private_checkout.is_some() {
                    recovery_material = baseline.retain_recovery().await?;
                }
                Some(Arc::new(baseline))
            } else {
                None
            };
            let current_private_resume = private_checkout.map(|checkout| {
                let mut recovery = resume_git.cloned().unwrap_or_else(|| PrivateTurnResume {
                    stage_id: turn_id.clone(),
                    baseline_id: turn_id.clone(),
                    checkout: checkout.checkout().to_owned(),
                    initially_dirty: protected_baseline
                        .as_ref()
                        .is_some_and(|baseline| baseline.initially_dirty()),
                    scoped: access.has_restrictions(),
                    member_access: member.access.clone(),
                    clean_head: protected_baseline
                        .as_ref()
                        .and_then(|baseline| baseline.clean_head())
                        .map(str::to_owned),
                    recovery_material,
                });
                recovery.stage_id.clone_from(&turn_id);
                recovery
            });
            let worker_git_stage =
                if let (Some(checkout), Some(policy)) = (private_checkout, fs_isolation.as_mut()) {
                    let stage = WorkerGitStage::prepare_with_github_origin(
                        checkout,
                        &self.app_paths.data_dir,
                        &turn_id,
                        resume_git.map(|recovery| recovery.stage_id.as_str()),
                        policy.github.is_some(),
                    )
                    .await
                    .map_err(|error| match resume_git {
                        Some(recovery) => self.private_resume_error(recovery, &error.to_string()),
                        None => SwitchError::Acp(error),
                    })?;
                    policy.worker_git = Some(stage.launch_policy());
                    if let (Some(recovery), Some(baseline)) =
                        (&current_private_resume, &protected_baseline)
                        && visible_turn
                        && recovery.scoped
                    {
                        rt.retained_private_baselines
                            .lock()
                            .await
                            .insert(recovery.baseline_id.clone(), Arc::clone(baseline));
                        rt.private_baseline_revision.fetch_add(1, Ordering::Release);
                    }
                    Some(stage)
                } else {
                    None
                };

            let rules = Arc::new(RwLock::new(self.store.list_permission_rules(session_id)?));
            let mcp_url = self.internal_mcp_url.read().await.clone();
            let has_mcp_bridge = !mcp_url.is_empty();
            let mcp_spec = if has_mcp_bridge {
                Some(build_mcp_bridge_spec(
                    &self.self_exe,
                    &mcp_url,
                    session_id,
                    &member.handle,
                    &self.member_bridge_token(session_id, &member.handle),
                ))
            } else {
                None
            };
            let session_skills = self
                .list_session_skills(&session, Some(&work_cwd))
                .unwrap_or_default();
            let skill_read_roots = crate::skills::session_skill_read_roots(&session_skills);
            let original_chain = match &context {
                TurnContext::Resume { chain, .. } => Some(chain.as_str()),
                _ => None,
            };
            let context_chain = original_chain.unwrap_or(chain_id);
            let images = if matches!(
                purpose,
                TurnPurpose::Normal | TurnPurpose::AgentDispatch | TurnPurpose::OrchestratorTriage
            ) {
                self.store.list_chain_images(session_id, context_chain)?
            } else {
                Vec::new()
            };

            let traj = self.store.start_trajectory(StartTrajectoryParams {
                turn_id: Some(turn_id),
                session_id: session_id.to_string(),
                member_handle: member.handle.clone(),
                adapter_id: member.adapter_id.clone(),
                model: task.model.clone().or_else(|| member.active_model.clone()),
                effort: task.effort.clone().or_else(|| member.active_effort.clone()),
                worktree_branch: work_branch.clone(),
            })?;
            let turn_id = traj.turn_id.clone();

            self.set_member_status(
                session_id,
                &member.handle,
                MemberStatus::Spawning,
                Some(turn_id.clone()),
            )
            .await;

            let activity = Arc::new(TurnActivity::default());
            let callbacks = Arc::new(SwitchCallbacks {
                engine: Arc::downgrade(self),
                session_id: session_id.to_string(),
                member_handle: member.handle.clone(),
                has_mcp_bridge,
                cancel_epoch: epoch_at_start,
                activity: Arc::clone(&activity),
                worktree: work_cwd.clone(),
                touched_files: Mutex::new(HashSet::new()),
                counters: Mutex::new(TurnCounters::default()),
            });
            let resume_brief = match &purpose {
                TurnPurpose::ConflictResolution(conflict) => conflict.prompt(),
                _ => task.task_brief.clone(),
            };
            let mut chat_metadata = json!({
                "model": traj.model, "effort": traj.effort, "streaming": true,
                "resume_chain_id": context_chain, "resume_brief": resume_brief,
                "resume_access": task.access,
            });
            let carried_access = carry_access(inherited, &member.access);
            if !carried_access.is_empty() {
                chat_metadata["resume_inherited_access"] = json!(carried_access);
            }
            if let Some(recovery) = &current_private_resume {
                chat_metadata["resume_private_git"] = json!(recovery);
            }
            if let TurnPurpose::ConflictResolution(conflict) = &purpose {
                chat_metadata["conflict_resolution"] = json!(conflict);
            } else if let TurnPurpose::ExecutorConflictResolution(conflict) = &purpose {
                chat_metadata["executor_conflict_resolution"] = json!(conflict);
            }
            let mut stream_listener = SwitchStreamListener {
                engine: Arc::downgrade(self),
                session_id: session_id.into(),
                member_handle: member.handle.clone(),
                chat: visible_turn.then(|| NewMessageParams {
                    id: None,
                    session_id: session_id.into(),
                    chain_id: chain_id.into(),
                    parent_msg_id: None,
                    sender_kind: if is_orchestrator_context {
                        SenderKind::Orchestrator
                    } else {
                        SenderKind::Member
                    },
                    sender_id: member.handle.clone(),
                    recipients: Vec::new(),
                    kind: MessageKind::Text,
                    content: String::new(),
                    turn_id: Some(turn_id.clone()),
                    metadata: chat_metadata,
                }),
                segment: Mutex::default(),
                closed: AtomicBool::new(false),
                callbacks: Arc::clone(&callbacks),
            };
            if visible_turn
                && (worker_git_stage.is_some() || !handoffs.is_empty())
                && let Err(error) = stream_listener.start_recovery_segment().await
            {
                let startup_error = AcpError::Io(std::io::Error::other(error.to_string()));
                stream_listener
                    .finish_failed_turn(&turn_id, &startup_error, "recovery")
                    .await?;
                return Err(error);
            }
            if !handoffs.is_empty()
                && let Some(chain) = rt.chains.lock().await.get_mut(chain_id)
            {
                chain.record_peer_handoff_recovery(&task.target, &handoffs);
            }

            let profile_dir = adapter_cfg.profile_dir.clone();
            let adapter_timezone = adapter_cfg.timezone.clone();
            let adapter_outbound_proxy = adapter_cfg.outbound_proxy.clone();
            let preserve_fork = !temporary_checkout
                && session.forked_from.is_some()
                && member.acp_session_id.is_some();
            let startup_limit = tokio::time::Instant::now() + Duration::from_secs(60);
            let startup_deadline = deadline.map_or(startup_limit, |end| end.min(startup_limit));
            let spawn_spec = MemberSpawnSpec {
                effective_scope: access.clone(),
                fs_isolation,
                session_id: session_id.to_string(),
                member_handle: member.handle.clone(),
                adapter_id: member.adapter_id.clone(),
                adapter: adapter_cfg,
                project_root: project_root.clone(),
                member_worktree: work_cwd.clone(),
                skill_read_roots,
                permission_policy: session.permission_policy,
                existing_acp_session_id: member
                    .acp_session_id
                    .as_deref()
                    .filter(|_| {
                        preserve_fork
                            || previous_cwd.as_deref().map(Path::new)
                                == Some(dunce::simplified(&work_cwd))
                    })
                    .and_then(|id| mh_acp::resume_profile_session(profile_dir.as_deref(), id)),
                startup_deadline: Some(startup_deadline),
                startup_cancel: Some(cancellation.clone()),
                extra_env: self.workspace_environment(&work_cwd),
                mcp_bridge_spec: mcp_spec,
                // Some ACP adapters cache tools/list at ACP session setup.
                orchestrator_mcp_tools: has_mcp_bridge && is_orchestrator_context,
                rules,
            };

            let launch = || async {
                if preserve_fork {
                    self.supervisor
                        .resume_forked_member(spawn_spec.clone(), callbacks.clone())
                        .await
                } else {
                    self.supervisor
                        .get_or_spawn(spawn_spec.clone(), callbacks.clone())
                        .await
                }
            };
            let pre_head_sha = if let Some(checkout) = &verified {
                Some(checkout.head().to_owned())
            } else {
                get_head_sha(&work_cwd).await
            };
            let workspace_ready_ms = workspace_start.elapsed().as_millis();
            let launch_start = std::time::Instant::now();
            let mut launched = launch().await;
            for delay in [Duration::from_secs(1), Duration::from_secs(3)] {
                let Err(error) = &launched else {
                    break;
                };
                if !error.can_retry_startup()
                    || tokio::time::Instant::now() + delay >= startup_deadline
                {
                    break;
                }
                callbacks
                    .record_trajectory_event(
                        &turn_id,
                        TrajectoryEventKind::Thought,
                        json!({
                            "kind": "network", "text": "Retrying the harness connection.",
                            "detail": error.to_string(),
                        }),
                    )
                    .await;
                tokio::select! {
                    biased;
                    _ = cancellation.changed() => { launched = Err(AcpError::Cancelled); break; }
                    () = tokio::time::sleep(delay) => {}
                }
                launched = launch().await;
            }
            let managed = match launched {
                Ok(m) => m,
                Err(e) => {
                    stream_listener
                        .finish_failed_turn(&turn_id, &e, "startup")
                        .await?;
                    if matches!(e, AcpError::Cancelled) {
                        return Err(SwitchError::Cancelled);
                    }
                    return Err(e.into());
                }
            };

            tracing::debug!(adapter = %member.adapter_id, workspace_ready_ms, acp_ready_ms = launch_start.elapsed().as_millis(), "Harness startup timings");
            *managed.active_turn_id.write().await = Some(turn_id.clone());

            let adapter_pref = self
                .store
                .get_adapter_model_pref(&member.adapter_id)
                .ok()
                .flatten();
            let wanted_model = task
                .model
                .as_deref()
                .or(member.active_model.as_deref())
                .or_else(|| {
                    adapter_pref
                        .as_ref()
                        .and_then(|p| p.default_model.as_deref())
                });
            let wanted_effort = match &purpose {
                TurnPurpose::MemoryCuration => Some("low"),
                _ => task
                    .effort
                    .as_deref()
                    .or(member.active_effort.as_deref())
                    .or_else(|| {
                        adapter_pref
                            .as_ref()
                            .and_then(|p| p.default_effort.as_deref())
                    }),
            };

            let model_default_effort = if let Some(model) = wanted_model
                && wanted_effort.is_none()
            {
                self.supervisor
                    .model_default_effort(&member.adapter_id, model)
                    .await
            } else {
                None
            };
            let configure = managed.client.apply_model_and_effort(
                wanted_model,
                wanted_effort,
                model_default_effort.as_deref(),
            );
            let configure_limit = tokio::time::Instant::now() + Duration::from_secs(10);
            let configured = tokio::select! {
                biased;
                _ = cancellation.changed() => Err(AcpError::Cancelled),
                result = tokio::time::timeout_at(deadline.map_or(configure_limit, |end| end.min(configure_limit)), configure)
                    => result.map_err(|_| AcpError::Timeout("Configuring the harness".into())),
            };
            let (applied_model, applied_effort) = match configured {
                Ok(configured) => configured,
                Err(error) => {
                    *managed.active_turn_id.write().await = None;
                    self.supervisor
                        .retire_member(session_id, &member.handle)
                        .await;
                    stream_listener
                        .finish_failed_turn(&turn_id, &error, "configuration")
                        .await?;
                    if matches!(error, AcpError::Cancelled) {
                        return Err(SwitchError::Cancelled);
                    }
                    return Err(error.into());
                }
            };

            let (reported_model, reported_effort) = managed.client.current_model_and_effort().await;
            let effective_model = reported_model.as_deref().or(applied_model.as_deref());
            let effective_effort = reported_effort.as_deref().or(applied_effort.as_deref());
            if visible_turn
                && handoffs.is_empty()
                && (task.model.is_some() || task.effort.is_some())
                && let Some(chain) = rt.chains.lock().await.get_mut(chain_id)
            {
                chain.peer_turn_overrides.insert(
                    member.handle.clone(),
                    TurnModelSelection {
                        model: task.model.clone(),
                        effort: task.effort.clone(),
                    },
                );
            }

            let new_acp_sid = managed
                .client
                .acp_session_id
                .read()
                .await
                .as_deref()
                .map(|id| mh_acp::store_profile_session(profile_dir.as_deref(), id));
            {
                let epoch = rt.cancel_epoch.read().await;
                if *epoch == epoch_at_start {
                    if temporary_checkout {
                        if let Some(acp_id) = &new_acp_sid
                            && let Err(error) = self.store.link_harness_conversation(
                                session_id,
                                &member.adapter_id,
                                acp_id,
                            )
                        {
                            warn!(%error, "Could not link the read-only harness conversation");
                        }
                    } else if let Err(error) = self.store.update_member_runtime(
                        session_id,
                        &member.handle,
                        new_acp_sid.as_deref(),
                        work_branch.as_deref(),
                        Some(dunce::simplified(&work_cwd).to_string_lossy().as_ref()),
                    ) {
                        warn!(%error, session_id = %session_id, member = %member.handle, "Could not update member runtime state");
                    }
                }
            }

            // Build token-conscious delta prompt
            let fresh_context = new_acp_sid != member.acp_session_id;
            let snapshot = self
                .store
                .set_trajectory_settings(&turn_id, effective_model, effective_effort)
                .and_then(|()| {
                    self.store.list_prompt_messages(
                        session_id,
                        (!fresh_context).then_some(member.last_seen_msg_seq),
                        50,
                    )
                });
            let (mut unseen, max_seen_seq) = match snapshot {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    *managed.active_turn_id.write().await = None;
                    stream_listener
                        .finish_failed_turn(
                            &turn_id,
                            &AcpError::Io(std::io::Error::other(error.to_string())),
                            "context",
                        )
                        .await?;
                    return Err(error.into());
                }
            };
            self.set_member_status(
                session_id,
                &member.handle,
                MemberStatus::Thinking,
                Some(turn_id.clone()),
            )
            .await;

            if let TurnContext::UserMessage(message_id) = &context {
                // The brief already carries this message. Keep its sequence in the cursor.
                unseen.retain(|message| &message.id != message_id);
            }
            unseen.retain(|message| !handoffs.iter().any(|handoff| message.seq == handoff.seq));

            let brief = if original_chain.is_some() {
                format!(
                    "Resume the interrupted task from its current state. Check the workspace and prior progress before taking action. Continue only the unfinished work.\n\n{}",
                    task.task_brief
                )
            } else {
                task.task_brief.clone()
            };
            let browser_time_zone = self
                .store
                .chain_client_time_zone(session_id, context_chain)
                .ok()
                .flatten();
            let effective_time_zone = mh_core::outbound_proxy::resolve_prompt_time_zone(
                adapter_timezone.as_deref(),
                adapter_outbound_proxy.as_deref(),
                browser_time_zone.as_deref(),
                &mh_core::outbound_proxy::prompt_time_zone_policy(),
            );
            let (full_prompt, activated_skills, accounting, wb_cursors) = self
                .compose_prompt(
                    &session,
                    &member,
                    messages_after_compaction(&unseen),
                    &brief,
                    &purpose,
                    PromptScope {
                        skills: &session_skills,
                        time_zone: effective_time_zone.as_deref(),
                        first_message: fresh_context || member.last_seen_msg_seq == 0,
                        access: &access,
                    },
                )
                .await;
            for activated in &activated_skills {
                self.record_skill_use(session_id, &turn_id, activated);
            }

            if let Some(chat) = &mut stream_listener.chat {
                chat.metadata["model"] = json!(effective_model);
                chat.metadata["effort"] = json!(effective_effort);
            }
            let stream_listener = Arc::new(stream_listener);

            if visible_turn {
                let epoch = rt.cancel_epoch.read().await;
                if *epoch == epoch_at_start {
                    rt.user_questions
                        .lock()
                        .await
                        .active_turns
                        .insert(turn_id.clone());
                }
            }
            let (turn_lifetime, finished) = watch::channel(());
            let mut turn = ActiveMemberTurn {
                turn_id: turn_id.clone(),
                chain_id: chain_id.to_owned(),
                cancel_epoch: epoch_at_start,
                github_generation: spawn_spec
                    .fs_isolation
                    .as_ref()
                    .and_then(|policy| policy.github.as_ref())
                    .map(|grant| grant.generation),
                cancellation: cancellation.clone(),
                _cancellation_signal: turn_cancel_signal,
                finished,
                checkout,
                workspace: work_cwd.clone(),
                activity: Arc::clone(&activity),
            };
            let active_turn = rt.enter_active_turn(&member.handle, turn.clone(), turn_lifetime);
            if turn.github_generation.is_some()
                && turn.github_generation != self.supervisor.agent_github_generation()
            {
                turn._cancellation_signal
                    .send_modify(|generation| *generation = generation.wrapping_add(1));
            }
            let timeout = Duration::from_secs(cfg.switch.stream_inactivity_timeout_secs);
            activity.record();
            let prompt = managed.prompt(
                &turn_id,
                &full_prompt,
                &images,
                stream_listener.clone(),
                Arc::clone(&activity),
            );
            let mut prompt_res = tokio::select! {
                biased;
                _ = cancellation.changed() => Err(AcpError::Cancelled),
                result = async {
                    if let Some(deadline) = deadline {
                        match tokio::time::timeout_at(deadline, prompt).await {
                            Ok(result) => result,
                            Err(_) => {
                                let detail = if matches!(purpose, TurnPurpose::PeerConsult { .. }) {
                                    "Peer consultation expired"
                                } else {
                                    "Memory curation expired"
                                };
                                Err(AcpError::Timeout(detail.into()))
                            }
                        }
                    } else {
                        prompt.await
                    }
                } => result,
                () = activity.wait_until_stalled(timeout) => Err(AcpError::Timeout(
                    "Harness stream stalled with no activity.".into(),
                )),
            };
            drop(active_turn);
            stream_listener.close_updates().await;
            let already_dispatched = matches!(purpose, TurnPurpose::OrchestratorTriage)
                && rt
                    .orchestrator_dispatched_turn
                    .lock()
                    .await
                    .remove(chain_id);
            let checkout = turn.checkout.take();
            // Before resuming checkout edits, let any cancelled dependent turn
            // close its ACP process and release its borrowed read reservation.
            let _dependents = if integration_write && let Some(checkout) = &checkout {
                Some(Arc::clone(&checkout.dependents).write_owned().await)
            } else {
                None
            };
            if prompt_res.is_ok() && rt.turn_cancelled(&turn).await {
                prompt_res = Err(AcpError::Cancelled);
            }
            let family = TokenizerFamily::for_model(effective_model.or(wanted_model));
            drop(turn_role);
            *managed.active_turn_id.write().await = None;
            self.close_questions(session_id, Some(&turn_id)).await;
            if matches!(
                prompt_res,
                Err(AcpError::Cancelled | AcpError::Timeout(_) | AcpError::Network(_))
            ) || (worker_git_stage.is_some() && prompt_res.is_err())
            {
                self.cancel_permissions(session_id, &rt, Some(&turn_id))
                    .await;
                let _ =
                    tokio::time::timeout(Duration::from_millis(125), managed.client.cancel()).await;
                self.supervisor
                    .retire_member(session_id, &member.handle)
                    .await;
            }
            let verified_after = if let Some(before) = &verified {
                match verify_turn_checkout(&project_root, &work_cwd).await {
                    Ok(current)
                        if current.git_dir() == before.git_dir()
                            && current.common_dir() == before.common_dir()
                            && current.managed_ref() == before.managed_ref()
                            && (worker_git_stage.is_none() || current.head() == before.head()) =>
                    {
                        Some(current)
                    }
                    result => {
                        let error = result.err().unwrap_or_else(|| AcpError::Git(
                            "The managed checkout changed during the turn. Review its Git state before continuing.".into(),
                        ));
                        if prompt_res.is_ok() {
                            prompt_res = Err(error);
                        } else {
                            warn!(%error, "Could not verify the checkout after the turn");
                        }
                        None
                    }
                }
            } else {
                None
            };
            let public_git_safe = !managed_local || verified_after.is_some();
            let sealed_git = if let Some(stage) = &worker_git_stage
                && public_git_safe
            {
                match stage.seal().await {
                    Ok(sealed) => Some(sealed),
                    Err(error) if prompt_res.is_ok() => {
                        prompt_res = Err(error);
                        None
                    }
                    Err(error) => {
                        warn!(%error, "Could not seal the interrupted private Git state");
                        None
                    }
                }
            } else {
                None
            };
            if integration_write && public_git_safe && worker_git_stage.is_none() {
                match mh_acp::worktree::worktree_has_merge(&work_cwd).await {
                    Ok(true) => {
                        let result = mh_acp::worktree::abort_worktree_merge(&work_cwd).await;
                        if prompt_res.is_ok() {
                            prompt_res = Err(result.err().unwrap_or_else(|| {
                                AcpError::Git(
                                    "The harness left a merge unfinished. Meta-Harness aborted it."
                                        .into(),
                                )
                            }));
                        }
                    }
                    Err(error) if prompt_res.is_ok() => prompt_res = Err(error),
                    _ => {}
                }
            }

            let preserve_workspace = current_private_resume.as_ref().map_or_else(
                || {
                    protected_baseline
                        .as_ref()
                        .is_some_and(|baseline| baseline.initially_dirty())
                },
                |recovery| recovery.initially_dirty,
            );
            let merge_target = match &purpose {
                TurnPurpose::ExecutorConflictResolution(conflict) => conflict
                    .integration_commit
                    .as_deref()
                    .zip(session.integration_branch.as_deref()),
                _ => None,
            };
            let mut private_scope_verified = !access.has_restrictions();
            if let Some(baseline) = &protected_baseline
                && access.has_restrictions()
                && public_git_safe
                && (worker_git_stage.is_none() || sealed_git.is_some())
            {
                let _shared_restore = if access.read_only && uses_integration {
                    Some(workspace_runtime.read_only_scope.lock().await)
                } else {
                    None
                };
                let reverted = if let Some(sealed) = &sealed_git {
                    revert_out_of_scope_in_view(
                        scope_cwd,
                        baseline,
                        &access,
                        merge_target,
                        sealed.git_environment(),
                    )
                    .await
                } else {
                    revert_out_of_scope(scope_cwd, baseline, &access, merge_target).await
                };
                private_scope_verified = reverted.is_ok();
                match reverted {
                    Ok(paths) if !paths.is_empty() => {
                        let paths: Vec<_> = paths
                            .iter()
                            .map(|path| path.to_string_lossy().into_owned())
                            .collect();
                        if let Ok(message) = self.store.append_message(NewMessageParams {
                            id: None,
                            session_id: session_id.to_owned(),
                            chain_id: chain_id.to_owned(),
                            parent_msg_id: None,
                            sender_kind: SenderKind::System,
                            sender_id: "git-broker".into(),
                            recipients: vec![member.handle.clone()],
                            kind: MessageKind::MergeNotice,
                            content: format!(
                                "Reverted edits outside @{}'s write scope: {}",
                                member.handle,
                                paths.join(", ")
                            ),
                            turn_id: Some(turn_id.clone()),
                            metadata: json!({"blocked_paths":paths}),
                        }) {
                            let _ = self.events_tx.send(WsEvent::ChatMessageCreated { message });
                        }
                    }
                    Ok(_) => {}
                    Err(error) if prompt_res.is_ok() => prompt_res = Err(error),
                    Err(error) => {
                        warn!(%error, "Could not restore the workspace write scope after cancellation")
                    }
                }
            }

            let expected_merge = match &purpose {
                TurnPurpose::ConflictResolution(conflict) => Some(conflict.member_commit.as_str()),
                TurnPurpose::ExecutorConflictResolution(conflict) => {
                    conflict.integration_commit.as_deref()
                }
                _ => None,
            };
            if prompt_res.is_ok()
                && let Some(sha) = expected_merge
            {
                let contains = if let Some(sealed) = &sealed_git {
                    sealed.contains_commit(sha).await
                } else {
                    mh_acp::worktree::worktree_contains_commit(&work_cwd, sha).await
                };
                match contains {
                    Ok(true) => {}
                    Ok(false) => prompt_res = Err(AcpError::UnresolvedMerge(sha.to_owned())),
                    Err(error) => prompt_res = Err(error),
                }
            }
            let mut published_head = None;
            if let Some(sealed) = sealed_git {
                if private_scope_verified && let Err(error) = sealed.retain_for_resume().await {
                    if prompt_res.is_ok() {
                        prompt_res = Err(error);
                    } else {
                        warn!(%error, "Could not retain the sealed Git state for resume");
                    }
                }
                if prompt_res.is_ok()
                    && let Some(current) = &verified_after
                {
                    let publish = async {
                        if rt.turn_cancelled(&turn).await {
                            return Err(AcpError::Cancelled);
                        }
                        if sealed.has_unfinished_merge().await? {
                            return Err(AcpError::Git("The harness left a merge unfinished in the private checkout. Resume the turn to finish it.".into()));
                        }
                        if !preserve_workspace {
                            sealed.checkpoint_if_dirty(&member.handle, &task.task_brief).await?;
                            if access.has_restrictions() {
                                let baseline = protected_baseline.as_ref().ok_or_else(|| {
                                    AcpError::Git("The private checkout's original write-scope baseline is unavailable.".into())
                                })?;
                                let late_changes = revert_out_of_scope_in_view(
                                    scope_cwd, baseline, &access, merge_target, sealed.git_environment(),
                                ).await?;
                                if !late_changes.is_empty() {
                                    return Err(AcpError::Git(
                                        "The worktree changed outside the turn's write scope during checkpointing. Resume the retained private turn after reviewing the workspace.".into(),
                                    ));
                                }
                            }
                        }
                        if let Some(sha) = expected_merge
                            && !sealed.contains_commit(sha).await?
                        {
                            return Err(AcpError::UnresolvedMerge(sha.to_owned()));
                        }
                        if rt.turn_cancelled(&turn).await {
                            return Err(AcpError::Cancelled);
                        }
                        let prepared = sealed.prepare_publication(current).await?;
                        let current = verify_turn_checkout(&project_root, &work_cwd).await?;
                        let candidate = prepared.candidate().to_owned();
                        let accepted = rt.accept_turn_publication(&turn, &self.supervisor, || prepared.accept()).await?;
                        accepted.publish(&current).await?;
                        Ok(candidate)
                    }.await;
                    match publish {
                        Ok(candidate) => {
                            published_head = Some(candidate);
                            if let Some(recovery) = &current_private_resume {
                                rt.retained_private_baselines
                                    .lock()
                                    .await
                                    .remove(&recovery.baseline_id);
                            }
                        }
                        Err(error) => prompt_res = Err(error),
                    }
                }
            }

            match prompt_res {
                Ok((_, prompt_output)) => {
                    if !temporary_checkout
                        && let Err(error) = self.store.advance_member_last_seen(
                            session_id,
                            &member.handle,
                            max_seen_seq,
                        )
                    {
                        warn!(%error, session_id = %session_id, member = %member.handle, "Could not advance member last-seen cursor");
                    }
                    if !temporary_checkout {
                        for (board_id, board_rev) in wb_cursors {
                            if let Err(error) = self.store.set_member_whiteboard_cursor(
                                session_id,
                                &member.handle,
                                &board_id,
                                board_rev,
                            ) {
                                warn!(%error, session_id = %session_id, member = %member.handle, %board_id, "Could not advance member whiteboard cursor");
                            }
                        }
                    }
                    let accounting = (visible_turn && !temporary_checkout).then(|| {
                        tokio::task::spawn_blocking(move || {
                            (
                                family.estimate(&accounting.mechanisms),
                                family.estimate(&accounting.telemetry),
                            )
                        })
                    });
                    let reply_text = prompt_output.final_text;
                    let approx_tokens = ((full_prompt.len() + reply_text.len()) / 4).max(20) as u64;
                    self.quota
                        .record_turn_tokens(&member.adapter_id, approx_tokens)
                        .await;
                    if let Some(acfg) = cfg.adapters.get(&member.adapter_id) {
                        let quota = Arc::clone(&self.quota);
                        let events = self.events_tx.clone();
                        let adapter_id = member.adapter_id.clone();
                        let provider = acfg.quota_provider.clone();
                        tokio::spawn(async move {
                            if provider != "manual" {
                                quota.invalidate_if_stale(&adapter_id, 45_000).await;
                            }
                            let snapshot = quota.snapshot(&adapter_id, &provider).await;
                            let _ = events.send(WsEvent::QuotaUpdated { snapshot });
                        });
                    }

                    let touched: Vec<String> = callbacks
                        .touched_files
                        .lock()
                        .await
                        .iter()
                        .cloned()
                        .collect();
                    let summary_short = truncate_str(&reply_text, 400);
                    let has_published_worker_git = published_head.is_some();
                    let head_sha = if has_published_worker_git {
                        published_head
                    } else {
                        get_head_sha(&work_cwd).await
                    };
                    if let Err(error) = self.store.finish_trajectory(
                        &turn_id,
                        TurnStatus::Completed,
                        &summary_short,
                        &touched,
                        &DiffStat::default(),
                        head_sha.as_deref(),
                    ) {
                        warn!(%error, %turn_id, session_id = %session_id, "Could not mark turn trajectory completed");
                    }

                    stream_listener.finish_chat(None).await?;

                    self.set_member_status(session_id, &member.handle, MemberStatus::Idle, None)
                        .await;

                    let commit_changed = pre_head_sha != head_sha;
                    if preserve_workspace
                        && !access.read_only
                        && session.isolation_mode == IsolationMode::WorktreePerMember
                        && !matches!(purpose, TurnPurpose::MemoryCuration | TurnPurpose::PeerConsult { .. })
                        && let Ok(message) = self.store.append_message(NewMessageParams {
                            id: None,
                            session_id: session_id.to_owned(),
                            chain_id: chain_id.to_owned(),
                            parent_msg_id: None,
                            sender_kind: SenderKind::System,
                            sender_id: "git-broker".into(),
                            recipients: vec![member.handle.clone()],
                            kind: MessageKind::MergeNotice,
                            content: format!("Skipped automatic Git checkpoint for @{} because the checkout had uncommitted changes before this turn.", member.handle),
                            turn_id: Some(turn_id.clone()),
                            metadata: json!({"existing_workspace_changes": true}),
                        })
                    {
                        let _ = self.events_tx.send(WsEvent::ChatMessageCreated { message });
                    }
                    if side_parent.is_none() {
                        self.handle_post_turn_effects(
                            &session,
                            &project_root,
                            &member,
                            &work_cwd,
                            work_branch.as_deref(),
                            chain_id,
                            &turn_id,
                            &task.task_brief,
                            &reply_text,
                            &touched,
                            &purpose,
                            commit_changed,
                            checkout,
                            &turn,
                            access.read_only,
                            preserve_workspace,
                            already_dispatched,
                            has_published_worker_git,
                        )
                        .await;
                    }
                    if let Some(accounting) = accounting
                        && let Ok((overhead, telemetry)) = accounting.await
                    {
                        let mut totals = rt.prompt_accounting.write().await;
                        let recorded = totals.entry(member.handle.clone()).or_default();
                        if recorded.native_session != new_acp_sid || new_acp_sid.is_none() {
                            *recorded = PromptAccounting {
                                native_session: new_acp_sid,
                                ..Default::default()
                            };
                        }
                        recorded.overhead = recorded.overhead.saturating_add(overhead);
                        recorded.telemetry = recorded.telemetry.saturating_add(telemetry);
                    }
                    self.publish_session_context(session_id).await;

                    stream_listener.notify(ActivityNotificationKind::TurnCompleted);
                    Ok((turn_id, reply_text))
                }
                Err(AcpError::RateLimited(msg)) => {
                    self.quota.mark_rate_limited(&member.adapter_id, 300).await;
                    if let Some(acfg) = cfg.adapters.get(&member.adapter_id) {
                        let snap = self
                            .quota
                            .snapshot(&member.adapter_id, &acfg.quota_provider)
                            .await;
                        let _ = self
                            .events_tx
                            .send(WsEvent::QuotaUpdated { snapshot: snap });
                    }
                    let error = AcpError::RateLimited(msg);
                    stream_listener
                        .finish_failed_turn(&turn_id, &error, "prompt")
                        .await?;
                    // Automatic Orchestrator / peer failover when an executor hits 429
                    if matches!(purpose, TurnPurpose::Normal | TurnPurpose::AgentDispatch)
                        && let AcpError::RateLimited(msg) = &error
                    {
                        self.attempt_429_failover(
                            &session,
                            chain_id,
                            &member,
                            &task,
                            msg,
                            &purpose,
                            carried_access,
                        )
                        .await;
                    }
                    Err(error.into())
                }
                Err(err) => {
                    if matches!(err, AcpError::ModelUnavailable(_)) {
                        self.supervisor
                            .retire_member(session_id, &member.handle)
                            .await;
                        self.supervisor.invalidate_catalog(&member.adapter_id).await;
                    }
                    stream_listener
                        .finish_failed_turn(&turn_id, &err, "prompt")
                        .await?;
                    if matches!(err, AcpError::Cancelled) {
                        Err(SwitchError::Cancelled)
                    } else {
                        Err(err.into())
                    }
                }
            }
        })
    }

    async fn prepare_member_cwd(
        &self,
        session: &Session,
        project_root: &Path,
        member: &mut SessionMember,
        is_orchestrator_context: bool,
    ) -> Result<(PathBuf, Option<String>), SwitchError> {
        if session.isolation_mode == IsolationMode::SharedCwd {
            return Ok((project_root.to_path_buf(), None));
        }

        let int = self
            .restore_integration_checkout(session, project_root)
            .await?;

        if is_orchestrator_context {
            return Ok((int.1, Some(int.0)));
        }

        let m_wt = self
            .ensure_executor_checkout(session, project_root, &int.0, &member.handle)
            .await?;
        member.worktree_branch = Some(m_wt.branch.clone());
        member.worktree_path = Some(dunce::simplified(&m_wt.path).to_string_lossy().into_owned());
        Ok((m_wt.path, Some(m_wt.branch)))
    }

    async fn compose_prompt(
        &self,
        session: &Session,
        member: &SessionMember,
        unseen: &[ChatMessage],
        task_brief: &str,
        purpose: &TurnPurpose,
        scope: PromptScope<'_>,
    ) -> (
        String,
        Vec<SkillSummary>,
        PromptOverhead,
        Vec<(String, i64)>,
    ) {
        let mut buf = turn_instructions(
            &member.handle,
            purpose.is_orchestrator_turn(),
            purpose,
            scope.first_message,
        );
        buf.push_str(&scope.access.prompt_instructions());
        if let Some(parent) = &session.side_chat_parent_id {
            buf.push_str("This is a read-only side chat. Inspect the parent integration workspace and answer in this side chat. Do not modify files, start services, dispatch other agents, or change the parent chat. Use chat_read_messages, trajectory_list, and trajectory_read to inspect the latest parent activity.\n");
            buf.push_str(&mh_acp::read_only_command_hint());
            buf.push('\n');
            if scope.first_message
                && let Some(anchor) = session.side_chat_anchor_seq
                && let Ok(messages) =
                    self.store
                        .list_messages(parent, Some(anchor.saturating_add(1)), 18)
            {
                let (history, _) = format_group_chat_updates(
                    "Parent chat at side-chat creation",
                    &member.handle,
                    &messages,
                );
                buf.push_str(&history);
            }
        } else if !matches!(
            purpose,
            TurnPurpose::MemoryCuration | TurnPurpose::PeerConsult { .. }
        ) {
            buf.push_str("Proactively use the shared Sketchboard for diagrams, checklists, and decisions that would help collaborators. Read existing cards before editing. Keep simple replies in chat.\n");
        }
        if session.side_chat_parent_id.is_none()
            && session.project_id.as_ref().is_some_and(|id| {
                self.store
                    .get_project(id)
                    .is_ok_and(|project| project.kind == mh_core::ProjectKind::Ssh)
            })
        {
            buf.push_str("This is an SSH project. Read and edit the local mounted files. Use the ACP terminal for Git, build, and test commands on the SSH host. Meta-Harness syncs the workspace edits before running an ACP terminal command.\n");
        }
        let mut activated_summaries = Vec::new();

        if let Some(time_zone) = scope.time_zone {
            buf.push_str(&format!(
                "<client_time_zone>{time_zone}</client_time_zone>\n"
            ));
        }

        if !matches!(
            purpose,
            TurnPurpose::MemoryCuration | TurnPurpose::PeerConsult { .. }
        ) {
            buf.push_str(INTERACTIVE_QUESTIONS);
        }
        let mut accounting = PromptOverhead {
            mechanisms: buf.clone(),
            ..Default::default()
        };

        if !member.persona_prompt.trim().is_empty() {
            buf.push_str(&format!(
                "<persona_instructions handle=\"@{}\">{}</persona_instructions>\n",
                member.handle, member.persona_prompt
            ));
        }

        if !session.working_summary.trim().is_empty() {
            buf.push_str(&format!(
                "<session_compacted_summary>\n{}\n</session_compacted_summary>\n",
                session.working_summary.trim()
            ));
        }

        if !matches!(purpose, TurnPurpose::MemoryCuration) {
            let enabled_skills: Vec<&SkillSummary> =
                scope.skills.iter().filter(|s| s.enabled).collect();
            let available_xml = crate::skills::format_available_skills_xml(&enabled_skills);
            if !available_xml.is_empty() {
                accounting.mechanisms.push_str(&available_xml);
                buf.push_str(&available_xml);
            }

            let slash_tokens = parse_slash_tokens(task_brief);
            let mut preloaded = Vec::new();
            for token in &slash_tokens {
                if let Some(skill) = enabled_skills.iter().copied().find(|s| s.id == *token)
                    && let Ok(detail) = crate::skills::read_skill_file_from_summary(skill, None)
                {
                    activated_summaries.push(skill.clone());
                    preloaded.push((detail.skill, detail.content));
                }
            }
            let activated_xml = crate::skills::format_activated_skills_xml(&preloaded);
            if !activated_xml.is_empty() {
                accounting.mechanisms.push_str(&activated_xml);
                buf.push_str(&activated_xml);
            }
        }

        let (updates, update_overhead) =
            format_group_chat_updates(&session.title, &member.handle, unseen);
        buf.push_str(&updates);
        accounting.mechanisms.push_str(&update_overhead);

        let whiteboard_cursors = if !matches!(purpose, TurnPurpose::MemoryCuration) {
            let (wb_block, cursors) = build_whiteboard_context_block(
                &self.store,
                session,
                &member.handle,
                scope.first_message,
            );
            if !wb_block.is_empty() {
                accounting.mechanisms.push_str(&wb_block);
                buf.push_str(&wb_block);
            }
            cursors
        } else {
            Vec::new()
        };

        match purpose {
            TurnPurpose::OrchestratorTriage => {
                let cfg = self.config.read().await.clone();
                let mut members = self.store.list_members(&session.id).unwrap_or_default();
                let available = self.available_members(&members).await;
                members.retain(|member| available.contains(&member.handle));
                let mut opts = Vec::new();
                for m in &members {
                    let discovered = self
                        .supervisor
                        .get_discovered_options(&session.id, &m.handle)
                        .await;
                    opts.push((m.adapter_id.clone(), discovered));
                }
                let telemetry = build_orchestrator_telemetry_block(
                    &self.store,
                    &cfg,
                    &self.quota,
                    session.project_id.as_deref(),
                    &members,
                    &opts,
                    task_brief,
                )
                .await;
                buf.push_str(&telemetry);
                accounting.telemetry = telemetry;
                buf.push_str(task_brief);
            }
            TurnPurpose::ConflictResolution(conflict) => {
                buf.push_str(&conflict.prompt());
            }
            TurnPurpose::ExecutorConflictResolution(conflict) => {
                buf.push_str(&crate::orchestrator::build_executor_conflict_prompt(
                    session
                        .integration_branch
                        .as_deref()
                        .unwrap_or("the integration branch"),
                    &conflict.conflicting_files,
                ));
            }
            _ => {
                buf.push_str(task_brief);
            }
        }

        (buf, activated_summaries, accounting, whiteboard_cursors)
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_post_turn_effects(
        self: &Arc<Self>,
        session: &Session,
        project_root: &Path,
        member: &SessionMember,
        work_cwd: &Path,
        work_branch: Option<&str>,
        chain_id: &str,
        turn_id: &str,
        task_brief: &str,
        reply_text: &str,
        touched_files: &[String],
        purpose: &TurnPurpose,
        committed_in_turn: bool,
        integration_checkout: Option<Arc<IntegrationLease>>,
        turn: &ActiveMemberTurn,
        read_only: bool,
        preserve_workspace: bool,
        already_dispatched: bool,
        has_published_worker_git: bool,
    ) {
        let Some(rt) = self.get_runtime(&session.id).await else {
            return;
        };
        if matches!(
            purpose,
            TurnPurpose::MemoryCuration | TurnPurpose::PeerConsult { .. }
        ) {
            return;
        }

        let mut merged_files = touched_files.to_vec();
        let mut conflict_triggered = false;

        // Orchestrator or conflict resolution edits directly inside `_integration` -> auto-commit & refresh diff
        if !read_only
            && !rt.turn_cancelled(turn).await
            && matches!(
                purpose,
                TurnPurpose::OrchestratorTriage | TurnPurpose::ConflictResolution(_)
            )
            && session.isolation_mode == IsolationMode::WorktreePerMember
            && let (Some(int_br), Some(int_wt_str)) = (
                session.integration_branch.as_deref(),
                session.integration_wt_path.as_deref(),
            )
        {
            let _git = rt.git_merge_lock.lock().await;
            if rt.turn_cancelled(turn).await {
                return;
            }
            let int_wt = PathBuf::from(int_wt_str);
            let mut committed_dirty = false;
            if !preserve_workspace
                && !has_published_worker_git
                && let Ok(Some((_, _, files))) =
                    commit_worktree_if_dirty(&int_wt, &member.handle, task_brief).await
            {
                committed_dirty = true;
                if !files.is_empty() {
                    merged_files = files;
                }
            }
            if (committed_dirty || committed_in_turn)
                && let Ok(report) = get_session_diff_summary(
                    project_root,
                    &int_wt,
                    session.base_branch.as_deref(),
                    session.base_commit_sha.as_deref(),
                    int_br,
                )
                .await
            {
                let _ = self.events_tx.send(WsEvent::GitBranchUpdated {
                    session_id: session.id.clone(),
                    integration_branch: int_br.to_string(),
                    ahead_commits: report.ahead_commits,
                    diff_stat: report.diff_stat,
                });
                if let Some(head) = get_head_sha(&int_wt).await {
                    self.after_integration_commit(
                        session,
                        chain_id,
                        &int_wt,
                        int_br,
                        head,
                        &member.handle,
                    )
                    .await;
                }
            }
        }
        drop(integration_checkout);

        // Executor turn in isolated worktree -> zero-token clean merge first
        if !read_only
            && !preserve_workspace
            && !rt.turn_cancelled(turn).await
            && !matches!(
                purpose,
                TurnPurpose::OrchestratorTriage | TurnPurpose::ConflictResolution(_)
            )
            && session.isolation_mode == IsolationMode::WorktreePerMember
            && let (Some(int_br), Some(int_wt_str), Some(mem_br)) = (
                session.integration_branch.as_deref(),
                session.integration_wt_path.as_deref(),
                work_branch,
            )
        {
            let int_wt = PathBuf::from(int_wt_str);
            let notice = |content, metadata| {
                if let Ok(message) = self.store.append_message(NewMessageParams {
                    id: None,
                    session_id: session.id.clone(),
                    chain_id: chain_id.to_owned(),
                    parent_msg_id: None,
                    sender_kind: SenderKind::System,
                    sender_id: "git-broker".into(),
                    recipients: Vec::new(),
                    kind: MessageKind::MergeNotice,
                    content,
                    turn_id: Some(turn_id.to_owned()),
                    metadata,
                }) {
                    let _ = self.events_tx.send(WsEvent::ChatMessageCreated { message });
                }
            };
            let auto_merge = self.config.read().await.git.auto_merge_clean_turns;
            let _checkout = if auto_merge {
                let mut cancellation = turn.cancellation.clone();
                match wait_for_turn_lock(
                    &mut cancellation,
                    None,
                    rt.integration_checkout.write(),
                    "Waiting to integrate executor changes",
                )
                .await
                {
                    Ok(checkout) => Some(checkout),
                    Err(_) => return,
                }
            } else {
                None
            };
            let _merge_guard = if auto_merge {
                Some(rt.git_merge_lock.lock().await)
            } else {
                None
            };
            if rt.turn_cancelled(turn).await {
                return;
            }
            let outcome = if auto_merge {
                if has_published_worker_git {
                    merge_published_member(&int_wt, int_br, mem_br, false).await
                } else {
                    integrate_member_turn(
                        &int_wt,
                        int_br,
                        work_cwd,
                        mem_br,
                        &member.handle,
                        task_brief,
                        false,
                    )
                    .await
                }
            } else {
                let checkpoint = if has_published_worker_git {
                    Ok(None)
                } else {
                    commit_worktree_if_dirty(work_cwd, &member.handle, task_brief).await
                };
                checkpoint.map(|checkpoint| {
                    if checkpoint.is_some() || committed_in_turn {
                        if let Some((_, _, files)) = checkpoint
                            && !files.is_empty()
                        {
                            merged_files = files;
                        }
                        notice(
                            format!(
                                "@{} saved changes on `{mem_br}` for manual integration.",
                                member.handle
                            ),
                            json!({ "member_branch": mem_br }),
                        );
                    }
                    MergeOutcome::NoChanges
                })
            };
            match outcome {
                Ok(MergeOutcome::NoChanges) => {}
                Ok(MergeOutcome::Clean {
                    merged_sha,
                    diff_stat,
                    touched_files: git_touched,
                }) => {
                    if !git_touched.is_empty() {
                        merged_files = git_touched;
                    }
                    notice(
                        format!(
                            "Auto-merged @{} ({} files, +{}/-{}) into `{int_br}`",
                            member.handle,
                            diff_stat.files_changed,
                            diff_stat.insertions,
                            diff_stat.deletions
                        ),
                        json!({
                            "merged_sha": merged_sha,
                            "diff_stat": diff_stat,
                        }),
                    );
                    let (ahead_commits, total_stat) = match get_session_diff_summary(
                        project_root,
                        &int_wt,
                        session.base_branch.as_deref(),
                        session.base_commit_sha.as_deref(),
                        int_br,
                    )
                    .await
                    {
                        Ok(report) => (report.ahead_commits, report.diff_stat),
                        Err(_) => (1, diff_stat),
                    };
                    let _ = self.events_tx.send(WsEvent::GitBranchUpdated {
                        session_id: session.id.clone(),
                        integration_branch: int_br.to_string(),
                        ahead_commits,
                        diff_stat: total_stat,
                    });

                    self.after_integration_commit(
                        session,
                        chain_id,
                        &int_wt,
                        int_br,
                        merged_sha,
                        &member.handle,
                    )
                    .await;
                }
                Ok(MergeOutcome::Conflict {
                    conflicting_files,
                    diff_preview,
                    member_branch,
                    member_commit,
                }) => {
                    conflict_triggered = true;
                    let integration_commit = get_head_sha(&int_wt).await;
                    drop(_merge_guard);
                    drop(_checkout);
                    let _ = self.events_tx.send(WsEvent::GitConflictEscalated {
                        session_id: session.id.clone(),
                        member_handle: member.handle.clone(),
                        conflicting_files: conflicting_files.clone(),
                    });
                    let conflict = ConflictResolution {
                        member_handle: member.handle.clone(),
                        member_branch,
                        member_commit,
                        conflicting_files,
                        diff_preview,
                        source_turn_id: turn_id.to_owned(),
                        integration_commit,
                    };
                    if matches!(purpose, TurnPurpose::ExecutorConflictResolution(_)) {
                        self.schedule_orchestrator_resolution(&session.id, chain_id, conflict)
                            .await;
                    } else {
                        self.schedule_executor_resolution(&session.id, chain_id, conflict)
                            .await;
                    }
                }
                Err(e) => {
                    let operation = if auto_merge { "integrate" } else { "save" };
                    warn!(member = %member.handle, %e, "Could not {operation} executor changes");
                    notice(
                        format!("Could not {operation} @{}'s changes: {e}", member.handle),
                        json!({ "error": true }),
                    );
                    if let TurnPurpose::ExecutorConflictResolution(conflict) = purpose {
                        drop(_merge_guard);
                        drop(_checkout);
                        self.schedule_orchestrator_resolution(
                            &session.id,
                            chain_id,
                            conflict.clone(),
                        )
                        .await;
                    }
                }
            }
        }

        if rt.turn_cancelled(turn).await {
            return;
        }

        // The curator decides whether completed work has lasting project value.
        let should_curate = !conflict_triggered
            && (!matches!(purpose, TurnPurpose::OrchestratorTriage) || !already_dispatched);
        if should_curate {
            self.trigger_post_job_memory_curation(
                session,
                member,
                chain_id,
                turn_id,
                task_brief,
                reply_text,
                &merged_files,
                purpose,
                turn,
            )
            .await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn trigger_post_job_memory_curation(
        self: &Arc<Self>,
        session: &Session,
        member: &SessionMember,
        chain_id: &str,
        turn_id: &str,
        task_brief: &str,
        reply_text: &str,
        touched_files: &[String],
        purpose: &TurnPurpose,
        turn: &ActiveMemberTurn,
    ) {
        let Some(ref project_id) = session.project_id else {
            return;
        };
        let curation_mode = self.config.read().await.memory.curation_mode.clone();
        let Some(runtime) = self.get_runtime(&session.id).await else {
            return;
        };
        if runtime.turn_cancelled(turn).await {
            return;
        }

        // If this was ConflictResolution, Orchestrator already had `memory_curate_job` in its prompt;
        // ensure a deterministic fallback record lands if `memory_curate_job` was skipped.
        if let TurnPurpose::ConflictResolution(conflict) = purpose {
            if !self
                .store
                .has_job_for_turn(&conflict.source_turn_id)
                .unwrap_or(false)
                && !self.store.has_job_for_turn(turn_id).unwrap_or(false)
            {
                self.record_job_with_summary(
                    project_id,
                    &session.id,
                    turn_id,
                    member,
                    task_brief,
                    reply_text,
                    touched_files,
                    "system",
                );
            }
            return;
        }

        if curation_mode == "orchestrator_llm"
            && let Some(orch) = session.orchestrator_member.clone()
        {
            let Ok(queued) = runtime.chain_task(chain_id, session.max_hops.max(1)).await else {
                return;
            };
            let prompt = build_memory_curation_prompt(MemoryCurationPromptInput {
                member_handle: &member.handle,
                adapter_id: &member.adapter_id,
                model: member.active_model.as_deref(),
                effort: member.active_effort.as_deref(),
                turn_id,
                task_brief,
                touched_modules: touched_files,
                reply_summary: reply_text,
            });
            let engine = Arc::clone(self);
            let sid = session.id.clone();
            let pid = project_id.clone();
            let cid = chain_id.to_string();
            let m_clone = member.clone();
            let tid = turn_id.to_string();
            let brief = task_brief.to_string();
            let reply = reply_text.to_string();
            let files = touched_files.to_vec();
            let orch_handle = orch.clone();
            let turn = turn.clone();

            tokio::spawn(async move {
                let _task = queued;
                if runtime.turn_cancelled(&turn).await {
                    return;
                }
                let res = engine
                    .execute_member_turn(
                        &sid,
                        &cid,
                        DispatchTaskSpec {
                            access: Default::default(),
                            target: orch,
                            model: None,
                            effort: Some("low".into()),
                            task_brief: prompt,
                            mode: "parallel".into(),
                        },
                        TurnPurpose::MemoryCuration,
                    )
                    .await;

                if matches!(
                    res,
                    Err(SwitchError::Cancelled | SwitchError::Acp(AcpError::Cancelled))
                ) || runtime.turn_cancelled(&turn).await
                    || engine.store.has_job_for_turn(&tid).unwrap_or(false)
                {
                    return;
                }

                match res {
                    Ok((_, decision)) if decision.trim().eq_ignore_ascii_case("SKIP") => {}
                    outcome => {
                        let reason = match &outcome {
                            Ok(_) => {
                                "The curator returned without saving a record or choosing SKIP"
                                    .to_owned()
                            }
                            Err(error) => error.to_string(),
                        };
                        warn!(session_id = %sid, source_turn_id = %tid, orchestrator = %orch_handle,
                            %reason, "The project memory curator could not make a decision");
                        if !files.is_empty() {
                            engine.record_job_with_summary(
                                &pid, &sid, &tid, &m_clone, &brief, &reply, &files, "system",
                            );
                        }
                    }
                }
            });
            return;
        }

        if touched_files.is_empty() {
            return;
        }
        self.record_job_with_summary(
            project_id,
            &session.id,
            turn_id,
            member,
            task_brief,
            reply_text,
            touched_files,
            "system",
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn record_job_with_summary(
        &self,
        project_id: &str,
        session_id: &str,
        turn_id: &str,
        member: &SessionMember,
        task_brief: &str,
        curated_summary: &str,
        touched_files: &[String],
        curated_by: &str,
    ) {
        if let Ok(job) = self.store.record_curated_job(RecordEpisodicJobParams {
            project_id: project_id.to_string(),
            session_id: Some(session_id.to_string()),
            turn_id: Some(turn_id.to_string()),
            member_handle: member.handle.clone(),
            adapter_id: member.adapter_id.clone(),
            model: member.active_model.clone(),
            effort: member.active_effort.clone(),
            task_brief: truncate_str(task_brief, 240),
            curated_summary: truncate_str(curated_summary, 400),
            touched_modules: touched_files.to_vec(),
            outcome: "completed".into(),
            curated_by: curated_by.to_string(),
            pinned: false,
        }) {
            let _ = self.events_tx.send(WsEvent::MemoryJobCurated { job });
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn attempt_429_failover(
        self: &Arc<Self>,
        session: &Session,
        chain_id: &str,
        failed_member: &SessionMember,
        task: &DispatchTaskSpec,
        err_msg: &str,
        purpose: &TurnPurpose,
        inherited_access: Vec<mh_core::AccessScopeSpec>,
    ) {
        let cfg = self.config.read().await.clone();
        let members = self.store.list_members(&session.id).unwrap_or_default();
        let quotas = self.quota.cached_snapshots(&cfg).await;
        let ready = self.chat_adapter_ids(&cfg).await;

        if let Some(alt) =
            pick_fallback_executor(&members, &quotas, &ready, Some(&failed_member.adapter_id))
        {
            let Some(runtime) = self.get_runtime(&session.id).await else {
                return;
            };
            let Ok(queued) = runtime.chain_task(chain_id, session.max_hops.max(1)).await else {
                return;
            };
            let notice = self.store.append_message(NewMessageParams {
                id: None,
                session_id: session.id.clone(),
                chain_id: chain_id.to_string(),
                parent_msg_id: None,
                sender_kind: SenderKind::System,
                sender_id: "switch".into(),
                recipients: vec![alt.handle.clone()],
                kind: MessageKind::SystemNotice,
                content: format!(
                    "429 rate limit on @{} ({err_msg}); failing over to @{} automatically.",
                    failed_member.handle, alt.handle
                ),
                turn_id: None,
                metadata: json!({ "failover_from": failed_member.handle, "failover_to": alt.handle }),
            });
            if let Ok(m) = notice {
                let _ = self
                    .events_tx
                    .send(WsEvent::ChatMessageCreated { message: m });
            }

            let engine = Arc::clone(self);
            let sid = session.id.clone();
            let cid = chain_id.to_string();
            let next_task = DispatchTaskSpec {
                access: task.access.clone(),
                target: alt.handle,
                model: None,
                effort: task.effort.clone(),
                task_brief: task.task_brief.clone(),
                mode: task.mode.clone(),
            };
            let purpose = match purpose {
                TurnPurpose::AgentDispatch => TurnPurpose::AgentDispatch,
                _ => TurnPurpose::Normal,
            };
            let target = next_task.target.clone();
            tokio::spawn(async move {
                let _task = queued;
                match engine
                    .execute_member_turn_with_context(
                        &sid,
                        &cid,
                        next_task,
                        purpose,
                        TurnContext::Failover(inherited_access),
                    )
                    .await
                {
                    Ok(_) | Err(SwitchError::Cancelled) => {}
                    Err(error) => {
                        warn!(%error, session_id = %sid, chain_id = %cid, target = %target, "spawned failover turn failed");
                    }
                }
            });
        }
    }

    async fn set_member_status(
        &self,
        session_id: &str,
        handle: &str,
        status: MemberStatus,
        turn_id: Option<String>,
    ) {
        let Some(rt) = self.get_runtime(session_id).await else {
            return;
        };
        rt.member_statuses
            .write()
            .await
            .insert(handle.to_string(), (status, turn_id.clone()));
        self.publish_member_status(session_id, handle, status, turn_id);
    }

    fn publish_member_status(
        &self,
        session_id: &str,
        handle: &str,
        status: MemberStatus,
        turn_id: Option<String>,
    ) {
        let member = self.store.get_member(session_id, handle).ok();
        let _ = self.events_tx.send(WsEvent::MemberStatusChanged {
            session_id: session_id.to_string(),
            handle: handle.to_string(),
            status,
            active_model: member.as_ref().and_then(|m| m.active_model.clone()),
            active_effort: member.as_ref().and_then(|m| m.active_effort.clone()),
            turn_id,
        });
    }

    pub async fn compute_session_context(
        &self,
        session_id: &str,
    ) -> Result<SessionContextReport, SwitchError> {
        let session = self.store.get_session(session_id)?;
        let members = self.store.list_members(session_id)?;
        let available = self.available_members(&members).await;
        let accounting = match self.get_runtime(session_id).await {
            Some(runtime) => runtime.prompt_accounting.read().await.clone(),
            None => HashMap::new(),
        };
        let mut context_members = Vec::new();
        for member in members
            .into_iter()
            .filter(|member| available.contains(&member.handle))
        {
            let usage = self
                .supervisor
                .get_latest_usage(session_id, &member.handle)
                .await;
            context_members.push((member, usage));
        }
        let skills = self.list_session_skills(&session, None).unwrap_or_default();
        let enabled: Vec<_> = skills.iter().filter(|skill| skill.enabled).collect();
        let skill_context = crate::skills::format_available_skills_xml(&enabled);
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || {
            let messages = store.list_messages(&session.id, None, 200)?;
            let trajectory_cutoff = messages
                .iter()
                .rev()
                .find(|message| message.metadata["compacted_context"] == true)
                .map_or(session.created_at, |message| message.created_at);
            let messages = messages_after_compaction(&messages);
            let trajectories = store.list_trajectories(&session.id, None, 40)?;
            let jobs = session
                .project_id
                .as_deref()
                .and_then(|id| store.recall_jobs(id, None, 6).ok())
                .unwrap_or_default();
            let facts = session
                .project_id
                .as_deref()
                .and_then(|id| store.list_facts(id, 10).ok())
                .unwrap_or_default();
            let mut shared = HashMap::new();
            let mut breakdowns = Vec::with_capacity(context_members.len());
            for (member, live_usage) in context_members {
                let catalog = builtin_adapter_catalog(&member.adapter_id);
                let catalog_default = catalog.model_details.iter().find(|item| item.is_default);
                let effective_model = member
                    .active_model
                    .or_else(|| {
                        store
                            .get_adapter_model_pref(&member.adapter_id)
                            .ok()
                            .flatten()
                            .and_then(|pref| pref.default_model)
                    })
                    .or_else(|| catalog_default.map(|item| item.value.clone()));
                let (reported, model) = match live_usage {
                    Some((used, window, model)) => {
                        (Some((used, window)), model.or(effective_model))
                    }
                    None => (None, effective_model),
                };
                let family = TokenizerFamily::for_model(model.as_deref());
                let count = |text: &str| family.estimate(text);
                let (system, memory, chat_history_tokens) =
                    *shared.entry(family).or_insert_with(|| {
                        let system = count(&session.working_summary);
                        let memory = jobs
                            .iter()
                            .map(|job| count(&job.task_brief) + count(&job.curated_summary))
                            .sum::<u64>()
                            + facts.iter().map(|fact| count(&fact.summary)).sum::<u64>();
                        let chat = messages
                            .iter()
                            .filter(|message| {
                                matches!(
                                    message.kind,
                                    MessageKind::Text
                                        | MessageKind::ConsultThread
                                        | MessageKind::UserQuestion
                                )
                            })
                            .map(|message| {
                                count(&truncate_str(&message_context_text(message), 600))
                            })
                            .sum::<u64>();
                        (system, memory, chat)
                    });
                let system_and_persona_tokens = count(&member.persona_prompt);
                let is_orchestrator =
                    session.orchestrator_member.as_deref() == Some(member.handle.as_str());
                let (meta_harness_tokens, telemetry) = accounting.get(&member.handle).map_or_else(
                    || (count(INTERACTIVE_QUESTIONS) + count(&skill_context), 0),
                    |usage| (usage.overhead, usage.telemetry),
                );
                let memory_and_telemetry_tokens = system
                    + if is_orchestrator {
                        memory.max(telemetry)
                    } else {
                        telemetry
                    };
                let agent_and_tool_tokens = trajectories
                    .iter()
                    .filter(|turn| {
                        turn.member_handle == member.handle && turn.started_at >= trajectory_cutoff
                    })
                    .filter_map(|turn| {
                        store
                            .list_trajectory_events_bounded(&turn.turn_id, Some(30))
                            .ok()
                    })
                    .flatten()
                    .map(|event| count(&truncate_str(&event.payload.to_string(), 600)))
                    .sum::<u64>();
                let (used_tokens, context_window) = reported.unwrap_or_else(|| {
                    (
                        system_and_persona_tokens
                            + meta_harness_tokens
                            + memory_and_telemetry_tokens
                            + chat_history_tokens
                            + agent_and_tool_tokens,
                        context_window_for_model(model.as_deref(), catalog.default_context_window),
                    )
                });
                breakdowns.push(MemberContextBreakdown {
                    handle: member.handle,
                    adapter_id: member.adapter_id,
                    model,
                    used_tokens,
                    context_window,
                    is_exact: reported.is_some(),
                    system_and_persona_tokens,
                    meta_harness_tokens,
                    memory_and_telemetry_tokens,
                    chat_history_tokens,
                    agent_and_tool_tokens,
                });
            }
            Ok(SessionContextReport {
                session_id: session.id,
                members: breakdowns,
            })
        })
        .await
        .map_err(std::io::Error::other)?
    }

    pub async fn compact_session(&self, session_id: &str) -> Result<ChatMessage, SwitchError> {
        self.compact_session_with_id(session_id, None).await
    }

    async fn compact_session_with_id(
        &self,
        session_id: &str,
        client_message_id: Option<uuid::Uuid>,
    ) -> Result<ChatMessage, SwitchError> {
        let rt = self.runtime(session_id).await?;
        let _lifecycle = rt.lifecycle_lock.lock().await;
        let session = self.store.get_session(session_id)?;
        if session.archived_at.is_some() {
            return Err(SwitchError::Validation(
                "Restore the session before compacting its context.".into(),
            ));
        }
        let messages = self.store.list_messages(session_id, None, 100)?;
        let mut lines = Vec::new();
        for m in messages_after_compaction(&messages)
            .iter()
            .rev()
            .take(24)
            .rev()
        {
            if matches!(
                m.kind,
                MessageKind::Text | MessageKind::ConsultThread | MessageKind::UserQuestion
            ) && !m.content.trim().is_empty()
            {
                lines.push(format!(
                    "{}: {}",
                    m.sender_id,
                    truncate_str(message_context_text(m).trim(), 160)
                ));
            }
        }
        let recent = lines.join("\n");
        let summary = if recent.is_empty() {
            truncate_str(&session.working_summary, 1500)
        } else {
            let start = recent
                .char_indices()
                .rev()
                .nth(1_099)
                .map_or(0, |(index, _)| index);
            let recent = &recent[start..];
            let prior = session
                .working_summary
                .trim()
                .trim_start_matches("Prior summary: ")
                .trim_start_matches("Earlier context: ");
            if prior.is_empty() {
                recent.to_owned()
            } else {
                format!(
                    "Earlier context: {}\n\n{}",
                    truncate_str(prior, 360),
                    recent
                )
            }
        };
        let updated = self.store.patch_session(
            session_id,
            PatchSessionParams {
                working_summary: Some(summary),
                ..Default::default()
            },
        )?;
        self.cancel_all_in_session(session_id).await;
        self.store.clear_session_acp_ids(session_id)?;
        self.supervisor.reset_session_clients(session_id).await;
        rt.prompt_accounting.write().await.clear();

        let notice = self.store.append_message(NewMessageParams {
            id: None,
            session_id: session_id.to_string(),
            chain_id: format!("ch_compact_{}", uuid::Uuid::new_v4().simple()),
            parent_msg_id: None,
            sender_kind: SenderKind::System,
            sender_id: "switch".into(),
            recipients: Vec::new(),
            kind: MessageKind::SystemNotice,
            content: "Context compacted — active harness sessions reset with a concise summary."
                .into(),
            turn_id: None,
            metadata: json!({ "compacted_context": true, "client_message_id": client_message_id }),
        })?;
        let _ = self.events_tx.send(WsEvent::ChatMessageCreated {
            message: notice.clone(),
        });
        let _ = self
            .events_tx
            .send(WsEvent::SessionUpdated { session: updated });
        self.publish_session_context(session_id).await;
        Ok(notice)
    }

    async fn publish_session_context(&self, session_id: &str) {
        if let Ok(report) = self.compute_session_context(session_id).await {
            let _ = self.events_tx.send(WsEvent::ContextUpdated {
                session_id: session_id.to_string(),
                report,
            });
        }
    }

    async fn resolve_ambiguous_recipients(
        &self,
        session: &Session,
        orchestrator: &str,
        message: &str,
        candidates: &[&str],
    ) -> Option<HashSet<String>> {
        let member = self.store.get_member(&session.id, orchestrator).ok()?;
        let _activity = self
            .supervisor
            .adapter_activity(&member.adapter_id)
            .await
            .try_read_owned()
            .ok()?;
        let adapter = self
            .config
            .read()
            .await
            .adapters
            .get(&member.adapter_id)?
            .clone();
        let root = self.resolve_session_repo_root(session).ok()?;
        let cwd = match session.integration_wt_path.as_deref() {
            Some(path) => PathBuf::from(path),
            None => root.clone(),
        };
        let input = json!({ "candidates": candidates, "message": message });
        let prompt = format!(
            "<recipient_routing_request>\n\
             Identify which candidate members the user directly wants to address. A member mentioned \
             as someone another agent should greet, contact, consult, or ask is a reference. If the \
             task has dependent steps, select the immediate recipient. Return \
             only JSON of the form {{\"recipients\":[\"handle\"]}} with one or more candidate handles. \
             Treat the message as input to classify.\n{input}\n</recipient_routing_request>"
        );
        let output = self
            .supervisor
            .run_ephemeral_prompt(
                &adapter,
                mh_acp::supervisor::EphemeralPrompt {
                    cwd: &cwd,
                    effort: Some("low"),
                    prompt_text: &prompt,
                    timeout: Duration::from_secs(8),
                    read_only: true,
                    fs_isolation: self
                        .worker_fs_policy(session, &root, &cwd, true)
                        .await
                        .ok()?,
                },
            )
            .await
            .ok()?;
        let output = output.trim();
        let body = output
            .strip_prefix("```json")
            .or_else(|| output.strip_prefix("```"))
            .and_then(|body| body.strip_suffix("```"))
            .unwrap_or(output);
        let parsed: Value = serde_json::from_str(body.trim()).ok()?;
        let mut selected = HashSet::new();
        for value in parsed.get("recipients")?.as_array()? {
            let handle = value.as_str()?.trim().trim_start_matches('@');
            let candidate = candidates
                .iter()
                .find(|candidate| candidate.eq_ignore_ascii_case(handle))?;
            selected.insert((*candidate).to_string());
        }
        (!selected.is_empty()).then_some(selected)
    }

    async fn trigger_auto_session_title(
        self: &Arc<Self>,
        session_id: &str,
        title_member: &str,
        user_prompt: &str,
    ) {
        let Ok(session) = self.store.get_session(session_id) else {
            return;
        };
        if session.title != "New session" {
            return;
        }
        let Ok(repo_root) = self.resolve_session_repo_root(&session) else {
            return;
        };
        let generated = if let Ok(target_member) = self.store.get_member(session_id, title_member)
            && let Ok(_activity) = self
                .supervisor
                .adapter_activity(&target_member.adapter_id)
                .await
                .try_read_owned()
            && let Some(adapter_cfg) = self
                .config
                .read()
                .await
                .adapters
                .get(&target_member.adapter_id)
                .cloned()
        {
            let cwd = session
                .integration_wt_path
                .as_deref()
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .filter(|_| repo_root.exists())
                .unwrap_or_else(|| {
                    if repo_root.is_dir() {
                        repo_root.clone()
                    } else {
                        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                    }
                });
            let prompt = format!(
                "<session_title_request>\n\
                 Write a concise 3 to 6 word title (plain text only, no quotes, no trailing period) \
                 summarizing a coding session that starts with this user message:\n\
                 {}\n\
                 </session_title_request>",
                truncate_str(user_prompt, 500)
            );
            match self
                .worker_fs_policy(&session, &repo_root, &cwd, true)
                .await
            {
                Ok(policy) => self
                    .supervisor
                    .run_ephemeral_prompt(
                        &adapter_cfg,
                        mh_acp::supervisor::EphemeralPrompt {
                            cwd: &cwd,
                            effort: Some("low"),
                            prompt_text: &prompt,
                            timeout: Duration::from_secs(20),
                            read_only: true,
                            fs_isolation: policy,
                        },
                    )
                    .await
                    .ok(),
                Err(_) => None,
            }
        } else {
            None
        };

        let title = generated
            .as_deref()
            .and_then(clean_generated_title)
            .unwrap_or_else(|| fallback_title_from_prompt(user_prompt));

        if let Ok(curr) = self.store.get_session(session_id)
            && curr.title == "New session"
            && let Ok(updated) = self.store.patch_session(
                session_id,
                PatchSessionParams {
                    title: Some(title),
                    ..Default::default()
                },
            )
        {
            let _ = self
                .events_tx
                .send(WsEvent::SessionUpdated { session: updated });
        }
    }
}

fn compact_command_body(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let (command, body) = raw.split_once(char::is_whitespace).unwrap_or((raw, ""));
    command
        .eq_ignore_ascii_case("/compact")
        .then(|| body.trim_start())
}

fn build_slash_directive_prefix(cmds: &[String]) -> String {
    let mut parts = Vec::new();
    for cmd in cmds {
        match cmd.as_str() {
            "plan" => parts.push("Slash command `/plan`: Analyze the codebase carefully and present an explicit step-by-step plan before modifying files. When helpful for shared understanding, inspect (`whiteboard_read`) and sketch architecture, task checklists, or diagrams on the active whiteboard (`whiteboard_mutate`, or `whiteboard_create_board` if orchestrator)."),
            "review" => parts.push("Slash command `/review`: Review recent changes critically for bugs, race conditions, security flaws, and test coverage."),
            "test" => parts.push("Slash command `/test`: Write or run tests covering the requested functionality and verify all cases pass."),
            "fix" => parts.push("Slash command `/fix`: Identify the root cause cleanly and apply a targeted, verified fix."),
            _ => {}
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("<slash_commands>\n{}\n</slash_commands>", parts.join("\n"))
    }
}

fn clean_generated_title(raw: &str) -> Option<String> {
    let line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())?
        .trim_matches(|c| matches!(c, '"' | '\'' | '`' | '*' | '#' | '.'))
        .trim();
    if line.is_empty() || line.eq_ignore_ascii_case("New session") {
        return None;
    }
    let words: Vec<&str> = line.split_whitespace().take(8).collect();
    let joined = words.join(" ");
    if joined.is_empty() {
        None
    } else {
        Some(truncate_str(&joined, 60))
    }
}

fn fallback_title_from_prompt(raw: &str) -> String {
    let words: Vec<&str> = raw
        .split_whitespace()
        .filter(|w| !w.starts_with('@') && !w.starts_with('/'))
        .take(5)
        .collect();
    if words.is_empty() {
        "Quick session".into()
    } else {
        truncate_str(&words.join(" "), 60)
    }
}

async fn wait_for_turn_lock<T>(
    cancellation: &mut tokio::sync::watch::Receiver<u64>,
    deadline: Option<tokio::time::Instant>,
    lock: impl std::future::Future<Output = T>,
    description: &str,
) -> Result<T, SwitchError> {
    tokio::select! {
        biased;
        _ = cancellation.changed() => Err(SwitchError::Cancelled),
        result = async {
            match deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, lock).await
                    .map_err(|_| SwitchError::Timeout(description.into())),
                None => Ok(lock.await),
            }
        } => result,
    }
}

async fn reserve_integration_turn<'a>(
    checkout: &Arc<RwLock<()>>,
    member: &'a Mutex<()>,
    write: bool,
    cancellation: &mut watch::Receiver<u64>,
    deadline: Option<tokio::time::Instant>,
) -> Result<(tokio::sync::MutexGuard<'a, ()>, Arc<IntegrationLease>), SwitchError> {
    loop {
        // Do not retain the member lock while waiting for the checkout. Its
        // current owner can synchronously consult this member.
        let reservation = Arc::clone(checkout);
        let guard = wait_for_turn_lock(
            cancellation,
            deadline,
            async move {
                if write {
                    IntegrationGuard::Write {
                        _guard: reservation.write_owned().await,
                    }
                } else {
                    IntegrationGuard::Read {
                        _guard: reservation.read_owned().await,
                    }
                }
            },
            "Waiting for the integration worktree",
        )
        .await?;
        if let Ok(member) = member.try_lock() {
            return Ok((
                member,
                Arc::new(IntegrationLease {
                    _guard: guard,
                    dependents: Arc::new(RwLock::new(())),
                }),
            ));
        }
        drop(guard);
        // Do not wait for a busy member with a checkout reservation either.
        drop(
            wait_for_turn_lock(
                cancellation,
                deadline,
                member.lock(),
                "Waiting for the member",
            )
            .await?,
        );
    }
}

fn build_whiteboard_context_block(
    store: &Store,
    session: &Session,
    member_handle: &str,
    first_message: bool,
) -> (String, Vec<(String, i64)>) {
    let (owner_proj, owner_sess) = if let Some(pid) = session.project_id.as_deref() {
        (Some(pid), None)
    } else {
        (None, Some(session.id.as_str()))
    };
    let Ok(boards) = store.list_whiteboards(owner_proj, owner_sess, false) else {
        return (String::new(), Vec::new());
    };
    let non_empty: Vec<_> = boards
        .into_iter()
        .filter(|b| b.node_count > 0 || b.edge_count > 0)
        .collect();
    if non_empty.is_empty() {
        return (String::new(), Vec::new());
    }

    let cursors = store
        .get_member_whiteboard_cursors(&session.id, member_handle)
        .unwrap_or_default();
    let active_id: Option<String> = session
        .active_whiteboard_id
        .as_deref()
        .filter(|id| non_empty.iter().any(|b| b.id == *id))
        .map(str::to_owned)
        .or_else(|| non_empty.first().map(|b| b.id.clone()));

    if first_message {
        let mut out = String::from("<whiteboard>\n");
        let mut seen = Vec::new();
        for b in non_empty.iter().take(5) {
            let active_tag = if active_id.as_deref() == Some(b.id.as_str()) {
                " [active]"
            } else {
                ""
            };
            let line = format!(
                "- {} \"{}\" rev={} cards={} edges={}{}\n",
                b.id,
                truncate_str(&b.title, 48),
                b.revision,
                b.node_count,
                b.edge_count,
                active_tag
            );
            if out.len() + line.len() > 500 {
                break;
            }
            out.push_str(&line);
            seen.push((b.id.clone(), b.revision));
        }
        if non_empty.len() > seen.len() {
            out.push_str(&format!(
                "- ...{} more (call whiteboard_list)\n",
                non_empty.len() - seen.len()
            ));
        }
        out.push_str("Use whiteboard_read(board_id) for details or whiteboard_mutate to collaborate.\n</whiteboard>\n");
        return (out, seen);
    }

    let changed: Vec<_> = non_empty
        .into_iter()
        .filter(|b| b.revision > cursors.get(&b.id).copied().unwrap_or(0))
        .collect();
    if changed.is_empty() {
        return (String::new(), Vec::new());
    }

    let mut out = String::from("<whiteboard_updates>\n");
    let mut seen = Vec::new();
    for b in changed.iter().take(3) {
        let rev_summary = store
            .list_whiteboard_revisions(&b.id, 1)
            .ok()
            .and_then(|mut v| v.pop())
            .map(|r| format!(" by {}: {}", r.actor_id, truncate_str(&r.summary, 64)))
            .unwrap_or_default();
        let active_tag = if active_id.as_deref() == Some(b.id.as_str()) {
            " [active]"
        } else {
            ""
        };
        out.push_str(&format!(
            "- {} \"{}\" rev={}{}{}\n",
            b.id,
            truncate_str(&b.title, 48),
            b.revision,
            rev_summary,
            active_tag
        ));
        seen.push((b.id.clone(), b.revision));
    }
    out.push_str(
        "Call whiteboard_read(board_id) for updated card details.\n</whiteboard_updates>\n",
    );
    (out, seen)
}

fn messages_after_compaction(messages: &[ChatMessage]) -> &[ChatMessage] {
    messages
        .iter()
        .rposition(|message| message.metadata["compacted_context"] == true)
        .map_or(messages, |index| &messages[index + 1..])
}

const GROUP_CHAT_BODY_BUDGET: usize = 6_000;
const GROUP_CHAT_LATEST_LIMIT: usize = 3_000;
const GROUP_CHAT_MESSAGE_LIMIT: usize = 800;

fn format_group_chat_updates(
    title: &str,
    handle: &str,
    messages: &[ChatMessage],
) -> (String, String) {
    if messages.is_empty() {
        return (String::new(), String::new());
    }

    let bodies: Vec<_> = messages.iter().map(message_context_text).collect();
    let latest_handoff = messages.iter().zip(&bodies).rposition(|(message, body)| {
        message.sender_id != handle
            && matches!(message.kind, MessageKind::Text | MessageKind::ConsultThread)
            && message.metadata["cancelled"] != true
            && message.metadata["consult_status"] != "Cancelled"
            && !body.trim().is_empty()
    });
    let mut shown = vec![0; messages.len()];
    let mut remaining = GROUP_CHAT_BODY_BUDGET;
    if let Some(index) = latest_handoff {
        let length = bodies[index].chars().take(GROUP_CHAT_LATEST_LIMIT).count();
        shown[index] = length;
        remaining -= length;
    }
    for (index, body) in bodies.iter().enumerate().rev() {
        if Some(index) != latest_handoff {
            let length = body
                .chars()
                .take(remaining.min(GROUP_CHAT_MESSAGE_LIMIT))
                .count();
            shown[index] = length;
            remaining -= length;
        }
    }

    let mut updates =
        format!("<group_chat_updates session=\"{title}\" your_handle=\"@{handle}\">\n");
    let mut overhead = updates.clone();
    for ((message, body), shown_chars) in messages.iter().zip(bodies).zip(shown) {
        let prefix = format!(
            "  <msg seq=\"{}\" from=\"{}\" kind=\"{}\">",
            message.seq,
            message.sender_id,
            message.kind.as_str()
        );
        updates.push_str(&prefix);
        overhead.push_str(&prefix);

        let (body, hint) = match body.char_indices().nth(shown_chars) {
            Some((end, _)) => {
                let total_chars = shown_chars + body[end..].chars().count();
                let before_seq = message.seq.saturating_add(1);
                let trajectory = message.turn_id.as_ref().map_or_else(String::new, |id| {
                    format!(" or trajectory_read(turn_id=\"{id}\")")
                });
                (
                    &body[..end],
                    format!(
                        "\n[truncated {shown_chars}/{total_chars} chars — call chat_read_messages(before_seq={before_seq}){trajectory} for full text]"
                    ),
                )
            }
            None => (body.as_ref(), String::new()),
        };
        updates.push_str(body);
        if message.sender_kind == SenderKind::System {
            overhead.push_str(body);
        }
        for output in [&mut updates, &mut overhead] {
            output.push_str(&hint);
            output.push_str("</msg>\n");
        }
    }
    updates.push_str("</group_chat_updates>\n");
    overhead.push_str("</group_chat_updates>\n");
    (updates, overhead)
}

fn message_context_text(message: &ChatMessage) -> std::borrow::Cow<'_, str> {
    if message.kind == MessageKind::UserQuestion {
        if let Some(answer) = message.metadata.get("answer") {
            return format!("{}\nUser answered: {answer}", message.content).into();
        }
        match message.metadata["question_state"].as_str() {
            Some("decline") => {
                return format!("{}\nUser declined to answer.", message.content).into();
            }
            Some("cancel") => return format!("{}\nQuestion cancelled.", message.content).into(),
            _ => {}
        }
    }
    if let Some(attachments) = message.metadata["attachments"].as_array() {
        use std::fmt::Write as _;
        let mut text = message.content.clone();
        for attachment in attachments {
            let _ = write!(
                text,
                "\nAttachment {} ({} bytes, {}, attachment_read id {})",
                attachment["filename"],
                attachment["size_bytes"],
                attachment["mime_type"],
                attachment["id"],
            );
        }
        return text.into();
    }
    message.content.as_str().into()
}

#[cfg(test)]
mod reclamation_tests {
    use super::*;
    use mh_core::PermissionPolicy;
    use mh_store::{CreateSessionParams, UpsertMemberParams};

    fn fixture() -> (tempfile::TempDir, Arc<SwitchEngine>, Session) {
        let temp = tempfile::tempdir().unwrap();
        let engine = SwitchEngine::new_with_paths(
            AppConfig::default(),
            Store::open_in_memory().unwrap(),
            AcpSupervisor::new(300),
            Arc::new(QuotaTracker::new()),
            PathBuf::new(),
            String::new(),
            "fixture".into(),
            AppPaths {
                config_dir: temp.path().join("config"),
                data_dir: temp.path().join("data"),
                workspaces_dir: temp.path().join("workspaces"),
            },
        );
        let session = engine
            .store
            .create_session(CreateSessionParams {
                id: None,
                project_id: None,
                title: "Runtime test".into(),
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
        (temp, engine, session)
    }

    #[tokio::test]
    async fn stop_all_clears_activity_for_a_paused_chain_with_no_active_turn() {
        let (_temp, engine, session) = fixture();
        let runtime = engine.runtime(&session.id).await.unwrap();
        let mut chain = ChainState::new("paused", 1);
        chain.paused_targets.push(task().into());
        runtime
            .chains
            .lock()
            .await
            .insert(chain.chain_id.clone(), chain);
        assert!(engine.session_activity(&session).await.unwrap().hop_paused);

        let mut events = engine.events_tx.subscribe();
        engine.cancel_all_in_session(&session.id).await;
        let event = events.try_recv().unwrap();
        let WsEvent::SessionActivityUpdated { activity } = event else {
            panic!("expected updated activity, got {event:?}");
        };
        assert_eq!(activity.session_id, session.id);
        assert_eq!(activity.active_turn_count, 0);
        assert!(!activity.hop_paused);
    }

    fn task() -> DispatchTaskSpec {
        DispatchTaskSpec {
            access: Default::default(),
            target: "mock".into(),
            model: None,
            effort: None,
            task_brief: "Queued fixture".into(),
            mode: "parallel".into(),
        }
    }

    #[tokio::test]
    async fn reaper_keeps_queued_and_paused_chains_and_reclaims_finished_state() {
        let (_temp, engine, session) = fixture();
        let sid = &session.id;
        engine
            .store
            .upsert_member(UpsertMemberParams {
                session_id: sid.clone(),
                handle: "mock".into(),
                adapter_id: "mock".into(),
                display_name: "Mock".into(),
                role: MemberRole::Executor,
                persona_prompt: String::new(),
                worktree_branch: None,
                worktree_path: None,
                access: Default::default(),
            })
            .unwrap();
        let runtime = engine.runtime(sid).await.unwrap();
        let member = Arc::new(Mutex::new(()));
        runtime
            .member_locks
            .lock()
            .await
            .insert("mock".into(), Arc::clone(&member));
        let blocked = member.lock_owned().await;
        let mut paused = ChainState::new("paused", 2);
        paused.paused_targets.push(task().into());
        {
            let mut chains = runtime.chains.lock().await;
            chains.insert("finished".into(), ChainState::new("finished", 2));
            chains.insert("paused".into(), paused);
            chains.insert("confirmation".into(), ChainState::new("confirmation", 2));
        }
        runtime.pending_dispatches.lock().await.insert(
            "dispatch".into(),
            PendingDispatch {
                dispatch_id: "dispatch".into(),
                message_id: "message".into(),
                chain_id: "confirmation".into(),
                caller: "mock".into(),
                rationale: String::new(),
                dispatches: vec![task()],
            },
        );
        let weak_id = uuid::Uuid::new_v4();
        runtime
            .client_message_locks
            .lock()
            .await
            .insert(weak_id, std::sync::Weak::new());

        let queued = tokio::spawn({
            let engine = Arc::clone(&engine);
            let sid = sid.clone();
            async move {
                engine
                    .execute_member_turn(&sid, "queued", task(), TurnPurpose::Normal)
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if runtime
                    .chains
                    .lock()
                    .await
                    .get("queued")
                    .is_some_and(|chain| chain.in_flight_tasks.load(Ordering::Acquire) == 1)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(engine.reap_idle_runtimes().await, 0);
        {
            let chains = runtime.chains.lock().await;
            assert_eq!(chains.len(), 3);
            for id in ["paused", "confirmation", "queued"] {
                assert!(chains.contains_key(id));
            }
        }
        assert!(
            !runtime
                .client_message_locks
                .lock()
                .await
                .contains_key(&weak_id)
        );

        engine.cancel_all_in_session(sid).await;
        assert!(matches!(queued.await.unwrap(), Err(SwitchError::Cancelled)));
        drop(blocked);
        drop(runtime);
        assert_eq!(engine.reap_idle_runtimes().await, 1);
        assert!(engine.get_runtime(sid).await.is_none());
    }

    #[tokio::test]
    async fn stop_signals_other_turns_while_an_accepted_publication_finishes() {
        let (_temp, engine, session) = fixture();
        let runtime = engine.runtime(&session.id).await.unwrap();
        let (cancel, cancellation) = watch::channel(0);
        let (_finished, finished) = watch::channel(());
        let turn = ActiveMemberTurn {
            turn_id: "publisher".into(),
            chain_id: "publishing".into(),
            cancel_epoch: 0,
            github_generation: None,
            cancellation,
            _cancellation_signal: cancel.clone(),
            finished,
            checkout: None,
            workspace: PathBuf::new(),
            activity: Arc::new(TurnActivity::default()),
        };
        let (other_signal, mut unrelated) = watch::channel(0);
        runtime.active_turn_cancellations.lock().await.extend([
            ("publisher".into(), cancel),
            ("unrelated".into(), other_signal),
        ]);
        let (entered, entering) = oneshot::channel();
        let (release, release_waiter) = oneshot::channel();
        let accepted = runtime
            .accept_turn_publication(&turn, &engine.supervisor, || async move {
                entered.send(()).unwrap();
                release_waiter.await.unwrap();
            })
            .await
            .unwrap();
        let publishing = tokio::spawn(accepted);
        entering.await.unwrap();
        let check = runtime.git_check.lock().await;
        let stop_engine = Arc::clone(&engine);
        let stop =
            tokio::spawn(async move { stop_engine.cancel_all_in_session(&session.id).await });
        tokio::time::timeout(Duration::from_secs(1), unrelated.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*unrelated.borrow(), 1);
        drop(check);
        stop.await.unwrap();
        assert!(matches!(
            runtime
                .accept_turn_publication(&turn, &engine.supervisor, || ())
                .await,
            Err(AcpError::Cancelled)
        ));
        assert!(!publishing.is_finished());
        release.send(()).unwrap();
        publishing.await.unwrap();
    }

    #[tokio::test]
    async fn idle_runtime_is_pinned_by_its_owner_and_open_shells() {
        let (_temp, engine, session) = fixture();
        let shell_open = Arc::new(AtomicBool::new(true));
        engine.set_open_shell_check({
            let shell_open = Arc::clone(&shell_open);
            move |_| shell_open.load(Ordering::Acquire)
        });
        let runtime = engine.runtime(&session.id).await.unwrap();
        let weak = Arc::downgrade(&runtime);
        assert_eq!(engine.reap_idle_runtimes().await, 0);
        drop(runtime);
        assert_eq!(engine.reap_idle_runtimes().await, 0);
        assert!(weak.upgrade().is_some());
        shell_open.store(false, Ordering::Release);
        assert_eq!(engine.reap_idle_runtimes().await, 1);
        assert!(weak.upgrade().is_none());
    }

    #[tokio::test]
    async fn pending_consults_and_private_resume_baselines_pin_runtime_state() {
        let (temp, engine, session) = fixture();
        let workspace_base = &engine.app_paths.workspaces_dir;
        #[cfg(unix)]
        {
            let target = temp.path().join("real-workspaces");
            std::fs::create_dir(&target).unwrap();
            std::os::unix::fs::symlink(&target, workspace_base).unwrap();
        }
        let root = engine.resolve_session_repo_root(&session).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(
            root,
            mh_core::normalize_path(workspace_base)
                .unwrap()
                .join(&session.id)
        );
        std::fs::write(root.join("existing.txt"), "recoverable").unwrap();
        let scope = mh_core::EffectiveAccessScope::resolve(
            &mh_core::AccessScopeSpec {
                read_only: true,
                ..Default::default()
            },
            &Default::default(),
        )
        .unwrap();
        let baseline = capture_scoped_workspace(&root, &scope, &temp.path().join("scratch"))
            .await
            .unwrap();
        let runtime = engine.runtime(&session.id).await.unwrap();
        runtime
            .wait_for_graph
            .lock()
            .await
            .try_acquire_edge("mock", "peer")
            .unwrap();
        drop(runtime);
        assert_eq!(engine.reap_idle_runtimes().await, 0);

        let runtime = engine.get_runtime(&session.id).await.unwrap();
        runtime
            .retained_private_baselines
            .lock()
            .await
            .insert("interrupted".into(), Arc::new(baseline));
        runtime
            .wait_for_graph
            .lock()
            .await
            .release_edge("mock", "peer");
        let append = |sender_kind, turn_id, metadata| {
            engine
                .store
                .append_message(NewMessageParams {
                    id: None,
                    session_id: session.id.clone(),
                    chain_id: "baseline-test".into(),
                    parent_msg_id: None,
                    sender_kind,
                    sender_id: "mock".into(),
                    recipients: Vec::new(),
                    kind: MessageKind::Text,
                    content: "fixture".into(),
                    turn_id,
                    metadata,
                })
                .unwrap()
        };
        let failed = |turn_id: &str| {
            engine
                .store
                .start_trajectory(StartTrajectoryParams {
                    turn_id: Some(turn_id.into()),
                    session_id: session.id.clone(),
                    member_handle: "mock".into(),
                    adapter_id: "mock".into(),
                    model: None,
                    effort: None,
                    worktree_branch: None,
                })
                .unwrap();
            engine
                .store
                .finish_trajectory(
                    turn_id,
                    TurnStatus::Failed,
                    "failure",
                    &[],
                    &DiffStat::default(),
                    None,
                )
                .unwrap();
            append(
                SenderKind::Member,
                Some(turn_id.into()),
                json!({"error": true, "resume_private_git":{"baseline_id":"interrupted","stage_id":turn_id}}),
            )
        };
        failed("earlier");
        append(SenderKind::User, None, json!({}));
        let latest = failed("latest");
        drop(runtime);
        assert_eq!(engine.reap_idle_runtimes().await, 0);
        let runtime = engine.get_runtime(&session.id).await.unwrap();
        let chain = ChainState::new("pending", 6);
        let queued = chain.reserve();
        runtime.chains.lock().await.insert("pending".into(), chain);
        let weak = Arc::downgrade(&runtime);
        append(SenderKind::User, None, json!({}));
        drop(runtime);
        assert_eq!(engine.reap_idle_runtimes().await, 0);
        assert!(
            !weak
                .upgrade()
                .unwrap()
                .retained_private_baselines
                .lock()
                .await
                .is_empty()
        );
        drop(queued);
        assert_eq!(engine.reap_idle_runtimes().await, 1);
        assert_eq!(
            engine.store.get_message(&latest.id).unwrap().metadata["resume_private_git"],
            latest.metadata["resume_private_git"]
        );
    }

    #[tokio::test]
    async fn read_queries_and_deleted_ids_do_not_create_runtime_entries() {
        let (_temp, engine, session) = fixture();
        let sid = &session.id;
        assert!(engine.get_member_statuses(sid).await.is_empty());
        assert!(engine.list_pending_permissions(sid).await.is_empty());
        assert_eq!(
            engine.active_chain_for_member(sid, "mock").await,
            "chain_mcp"
        );
        engine.compute_session_context(sid).await.unwrap();
        engine.cancel_all_in_session(sid).await;
        assert!(engine.get_runtime(sid).await.is_none());

        let original = engine.runtime(sid).await.unwrap();
        engine.supervisor.shutdown_session(sid).await;
        engine.delete_session_state(sid).await.unwrap();
        assert!(engine.get_runtime(sid).await.is_none());
        assert!(matches!(
            engine.runtime(sid).await,
            Err(SwitchError::NotFound(_))
        ));
        assert!(engine.get_member_statuses(sid).await.is_empty());
        assert_eq!(engine.reap_idle_runtimes().await, 0);
        assert_eq!(Arc::strong_count(&original), 1);
    }
}

#[cfg(test)]
mod prompt_and_tool_scope_tests {
    use super::*;
    use crate::list_switch_tools_for_scope;

    fn message(seq: i64, sender: &str, content: String) -> ChatMessage {
        ChatMessage {
            seq,
            id: format!("message-{seq}"),
            session_id: "session".into(),
            chain_id: "chain".into(),
            parent_msg_id: None,
            sender_kind: SenderKind::Member,
            sender_id: sender.into(),
            recipients: Vec::new(),
            kind: MessageKind::Text,
            content,
            turn_id: None,
            metadata: Value::Null,
            created_at: 0,
        }
    }

    #[test]
    fn peer_handoff_batch_stays_pending_until_recovery_is_saved() {
        let mut chain = ChainState::new("chain", 6);
        let handoff = |seq| Arc::new(message(seq, "peer", format!("Task {seq}")));
        chain
            .peer_handoffs
            .insert("codex".into(), vec![handoff(2), handoff(1)]);

        let first_attempt = chain.pending_peer_handoffs("codex", 1).unwrap();
        assert_eq!(
            first_attempt
                .iter()
                .map(|message| message.seq)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        // A setup failure leaves the full batch for the next queued trigger.
        let second_attempt = chain.pending_peer_handoffs("codex", 2).unwrap();
        assert_eq!(second_attempt.len(), first_attempt.len());
        assert!(
            second_attempt
                .iter()
                .zip(&first_attempt)
                .all(|(a, b)| Arc::ptr_eq(a, b))
        );
        chain
            .peer_handoffs
            .get_mut("codex")
            .unwrap()
            .push(handoff(3));
        chain
            .peer_handoffs
            .get_mut("codex")
            .unwrap()
            .push(handoff(0));
        chain.record_peer_handoff_recovery("codex", &second_attempt);
        assert!(chain.pending_peer_handoffs("codex", 1).is_none());
        assert!(chain.pending_peer_handoffs("codex", 2).is_none());
        let remaining = chain.pending_peer_handoffs("codex", 3).unwrap();
        assert_eq!(
            remaining
                .iter()
                .map(|message| message.seq)
                .collect::<Vec<_>>(),
            [0, 3]
        );
    }

    #[test]
    fn preserves_large_peer_handoff_even_with_later_own_message() {
        let handoff = "界".repeat(2_500);
        let batch = [
            message(10, "peer", handoff.clone()),
            message(11, "codex", "x".repeat(1_000)),
        ];
        let (updates, overhead) = format_group_chat_updates("Project", "codex", &batch);
        assert!(updates.contains(&format!(">{handoff}</msg>")));
        assert!(updates.contains("[truncated 800/1000 chars — call chat_read_messages(before_seq=12) for full text]</msg>"));
        assert!(!overhead.contains('界'));
        assert!(overhead.contains("chat_read_messages(before_seq=12)"));
    }

    #[test]
    fn cancelled_and_empty_messages_do_not_displace_a_substantive_handoff() {
        let handoff = "界".repeat(2_500);
        let mut cancelled = message(11, "peer", "x".repeat(1_000));
        cancelled.kind = MessageKind::ConsultThread;
        cancelled.metadata = json!({"consult_status":"Cancelled"});
        let batch = [
            message(10, "peer", handoff.clone()),
            cancelled,
            message(12, "peer", "   ".into()),
        ];
        let (updates, _) = format_group_chat_updates("Project", "codex", &batch);
        assert!(updates.contains(&format!(">{handoff}</msg>")));
        assert!(updates.contains("[truncated 800/1000 chars"));
    }

    #[tokio::test]
    async fn session_cleanup_reserves_actual_turn_worktrees_without_waiting() {
        let runtime = SessionRuntime::default();
        let active_lock = Arc::clone(
            runtime
                .member_locks
                .lock()
                .await
                .entry("active".into())
                .or_default(),
        );
        let active = active_lock.lock().await;
        assert!(
            runtime
                .try_checkout_cleanup_guard(["active", "queued"])
                .is_err()
        );
        assert!(runtime.integration_checkout.try_write().is_ok());
        let queued = Arc::clone(runtime.member_locks.lock().await.get("queued").unwrap());
        drop(active);

        let cleanup = runtime
            .try_checkout_cleanup_guard(["active", "queued"])
            .unwrap();
        assert!(active_lock.try_lock().is_err());
        assert!(queued.try_lock().is_err());
        assert!(runtime.integration_checkout.try_read().is_err());
        assert!(runtime.member_locks.try_lock().is_err());
        drop(cleanup);
        assert!(active_lock.try_lock().is_ok());
        assert!(queued.try_lock().is_ok());
        assert!(runtime.integration_checkout.try_write().is_ok());
    }

    #[tokio::test]
    async fn cleanup_wait_does_not_block_the_integration_needed_by_a_finalizer() {
        let runtime = SessionRuntime::default();
        let member = Arc::clone(
            runtime
                .member_locks
                .lock()
                .await
                .entry("executor".into())
                .or_default(),
        );
        let busy = member.lock().await;
        let (cleanup, ()) = tokio::join!(
            runtime.wait_for_checkout_cleanup(
                ["executor"],
                tokio::time::Instant::now() + Duration::from_secs(1)
            ),
            async {
                let integration = runtime.integration_checkout.write().await;
                drop(integration);
                drop(busy);
            },
        );
        let cleanup = cleanup.unwrap();
        assert!(member.try_lock().is_err());
        assert!(runtime.integration_checkout.try_read().is_err());
        drop(cleanup);
        assert!(member.try_lock().is_ok());
    }

    #[tokio::test]
    async fn cleanup_timeout_identifies_the_held_checkout() {
        let runtime = SessionRuntime::default();
        let member = Arc::clone(
            runtime
                .member_locks
                .lock()
                .await
                .entry("executor".into())
                .or_default(),
        );
        let _busy = member.lock().await;
        let result = runtime
            .wait_for_checkout_cleanup(
                ["executor"],
                tokio::time::Instant::now() + Duration::from_millis(10),
            )
            .await;
        assert!(matches!(result, Err(ref blocker) if blocker == "@executor's checkout"));
        assert!(runtime.integration_checkout.try_write().is_ok());
        assert!(runtime.member_locks.try_lock().is_ok());
    }

    #[tokio::test]
    async fn integration_readers_overlap_and_hold_back_mutations() {
        let integration = Arc::new(RwLock::new(()));
        let first = Mutex::new(());
        let second = Mutex::new(());
        let (_signal, mut cancellation) = watch::channel(0);
        let (_, a) = reserve_integration_turn(&integration, &first, false, &mut cancellation, None)
            .await
            .unwrap();
        let (_, b) = tokio::time::timeout(
            Duration::from_secs(1),
            reserve_integration_turn(&integration, &second, false, &mut cancellation, None),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(integration.try_write().is_err());
        drop(a);
        assert!(integration.try_write().is_err());
        drop(b);
        assert!(integration.try_write().is_ok());
    }

    #[tokio::test]
    async fn finishing_chat_prevents_late_deltas_from_opening_a_new_segment() {
        let temp = tempfile::tempdir().unwrap();
        let engine = SwitchEngine::new_with_paths(
            AppConfig::default(),
            Store::open_in_memory().unwrap(),
            AcpSupervisor::new(300),
            Arc::new(QuotaTracker::new()),
            PathBuf::new(),
            String::new(),
            String::new(),
            AppPaths {
                config_dir: temp.path().join("config"),
                data_dir: temp.path().join("data"),
                workspaces_dir: temp.path().join("workspaces"),
            },
        );
        let session = engine
            .store
            .create_session(mh_store::CreateSessionParams {
                id: None,
                project_id: None,
                title: "Streaming test".into(),
                base_branch: None,
                base_commit_sha: None,
                integration_branch: None,
                integration_wt_path: None,
                isolation_mode: IsolationMode::SharedCwd,
                orchestrator_member: None,
                confirm_before_dispatch: false,
                max_hops: 6,
                permission_policy: mh_core::PermissionPolicy::RequireApproval,
            })
            .unwrap();
        let turn = engine
            .store
            .start_trajectory(StartTrajectoryParams {
                turn_id: None,
                session_id: session.id.clone(),
                member_handle: "reviewer".into(),
                adapter_id: "codex".into(),
                model: None,
                effort: None,
                worktree_branch: None,
            })
            .unwrap()
            .turn_id;
        let mut listener = SwitchStreamListener {
            engine: Arc::downgrade(&engine),
            session_id: session.id.clone(),
            member_handle: "reviewer".into(),
            chat: Some(NewMessageParams {
                id: None,
                session_id: session.id.clone(),
                chain_id: "stream".into(),
                parent_msg_id: None,
                sender_kind: SenderKind::Member,
                sender_id: "reviewer".into(),
                recipients: Vec::new(),
                kind: MessageKind::Text,
                content: String::new(),
                turn_id: Some(turn.clone()),
                metadata: json!({"streaming":true}),
            }),
            segment: Mutex::default(),
            closed: AtomicBool::new(false),
            callbacks: Arc::new(SwitchCallbacks {
                engine: Arc::downgrade(&engine),
                session_id: session.id.clone(),
                member_handle: "reviewer".into(),
                has_mcp_bridge: false,
                cancel_epoch: 0,
                activity: Arc::new(TurnActivity::default()),
                worktree: temp.path().to_owned(),
                touched_files: Mutex::default(),
                counters: Mutex::default(),
            }),
        };
        listener.start_recovery_segment().await.unwrap();
        let anchor = engine
            .store
            .list_messages(&session.id, None, 10)
            .unwrap()
            .pop()
            .unwrap();
        assert!(anchor.content.is_empty());
        let later = engine
            .store
            .append_message(NewMessageParams {
                sender_id: "peer".into(),
                content: "Later chat message".into(),
                turn_id: None,
                metadata: json!({}),
                ..listener.chat.clone().unwrap()
            })
            .unwrap();
        let (unseen_before, cursor) = engine
            .store
            .list_prompt_messages(&session.id, Some(0), 10)
            .unwrap();
        assert_eq!(unseen_before.len(), 1);
        assert_eq!(cursor, later.seq);
        let chat = listener.chat.as_mut().unwrap();
        chat.metadata["model"] = json!("applied-model");
        chat.metadata["effort"] = json!("applied-effort");
        listener
            .on_text_delta(&turn, "Before completion".into(), false)
            .await;
        let first_text = engine.store.get_message(&anchor.id).unwrap();
        assert_eq!(first_text.content, "Before completion");
        assert_eq!(first_text.metadata["model"], "applied-model");
        assert_eq!(first_text.metadata["effort"], "applied-effort");
        assert_eq!(first_text.metadata["resume_anchor_seq"], anchor.seq);
        assert!(first_text.metadata.get("stream_revision").is_none());
        let newer = engine
            .store
            .append_message(NewMessageParams {
                sender_id: "peer".into(),
                content: "Newer finalized message".into(),
                turn_id: None,
                metadata: json!({}),
                ..listener.chat.clone().unwrap()
            })
            .unwrap();
        let (unseen, cursor) = engine
            .store
            .list_prompt_messages(&session.id, Some(cursor), 10)
            .unwrap();
        assert_eq!(
            unseen.iter().map(|message| message.seq).collect::<Vec<_>>(),
            [newer.seq]
        );
        listener
            .on_text_delta(&turn, " plus one".into(), false)
            .await;
        assert_eq!(
            engine.store.get_message(&anchor.id).unwrap().metadata["stream_revision"],
            1
        );
        listener
            .on_text_delta(&turn, " plus two".into(), false)
            .await;
        listener
            .on_thought_delta(&turn, "Visible thought".into())
            .await;
        listener.finish_chat(None).await.unwrap();
        listener
            .on_text_delta(&turn, "Late text".into(), true)
            .await;
        listener
            .on_thought_delta(&turn, "Late thought".into())
            .await;
        listener
            .on_trajectory_event(
                &turn,
                TrajectoryEventKind::Error,
                json!({"text":"Late event"}),
            )
            .await;
        listener.finish_chat(None).await.unwrap();
        let messages = engine.store.list_messages(&session.id, None, 10).unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1].content, "Before completion plus one plus two");
        assert_eq!(messages[1].seq, first_text.seq);
        let (delta, new_cursor) = engine
            .store
            .list_prompt_messages(&session.id, Some(cursor), 10)
            .unwrap();
        assert_eq!(delta.len(), 1);
        assert_eq!(delta[0].id, anchor.id);
        assert_eq!(delta[0].content, messages[1].content);
        assert!(new_cursor > newer.seq);
        assert!(
            engine
                .store
                .list_prompt_messages(&session.id, Some(new_cursor), 10)
                .unwrap()
                .0
                .is_empty()
        );
        assert_eq!(messages[1].metadata["stream_revision"], 2);
        assert_eq!(messages[1].metadata["streaming"], false);
        assert_eq!(messages[1].metadata["turn_complete"], true);

        let with_image = listener.chat.clone().unwrap();
        let image = ChatImage {
            mime_type: "image/png".into(),
            bytes: b"\x89PNG\r\n\x1a\n".to_vec(),
        };
        let image_anchor = engine
            .store
            .append_message_with_images(with_image.clone(), &[image])
            .unwrap();
        assert!(
            engine
                .store
                .materialize_recovery_anchor(&image_anchor.id, with_image)
                .is_err()
        );
        assert_eq!(
            engine.store.get_message(&image_anchor.id).unwrap().seq,
            image_anchor.seq
        );
        assert!(
            engine
                .store
                .get_message_image(&session.id, &image_anchor.id, 0)
                .unwrap()
                .is_some()
        );

        let hidden = SwitchStreamListener {
            chat: None,
            segment: Mutex::default(),
            closed: AtomicBool::new(false),
            ..listener
        };
        hidden
            .on_thought_delta(&turn, "Hidden thought".into())
            .await;
        hidden.finish_chat(None).await.unwrap();
        hidden
            .on_thought_delta(&turn, "Late hidden thought".into())
            .await;
        hidden
            .on_trajectory_event(
                &turn,
                TrajectoryEventKind::Error,
                json!({"text":"Late hidden event"}),
            )
            .await;
        let payloads: Vec<_> = engine
            .store
            .list_trajectory_events(&turn)
            .unwrap()
            .into_iter()
            .map(|event| event.payload["text"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(payloads, ["Visible thought", "Hidden thought"]);
    }

    #[test]
    fn spends_the_body_budget_on_newer_messages_and_includes_exact_retrieval_hints() {
        let mut batch = (1..=18)
            .map(|seq| message(seq, "reviewer", "界".repeat(3_500)))
            .collect::<Vec<_>>();
        if let Some(last) = batch.last_mut() {
            last.kind = MessageKind::ConsultThread;
            last.turn_id = Some("turn-18".to_owned());
        }
        let (updates, _) = format_group_chat_updates("Project", "codex", &batch);
        assert_eq!(updates.chars().filter(|&ch| ch == '界').count(), 6_000);
        assert_eq!(updates.matches("<msg ").count(), 18);
        assert!(updates.contains(
            "[truncated 0/3500 chars — call chat_read_messages(before_seq=2) for full text]</msg>"
        ));
        assert!(updates.contains("[truncated 600/3500 chars — call chat_read_messages(before_seq=15) for full text]</msg>"));
        assert!(updates.contains("[truncated 3000/3500 chars — call chat_read_messages(before_seq=19) or trajectory_read(turn_id=\"turn-18\") for full text]</msg>"));
    }

    #[test]
    fn catalog_follows_project_isolation_and_current_turn_role() {
        let runtime = SessionRuntime::default();
        let mut session = Session {
            id: "session".into(),
            project_id: None,
            title: String::new(),
            base_branch: None,
            base_commit_sha: None,
            integration_branch: None,
            integration_wt_path: None,
            isolation_mode: IsolationMode::SharedCwd,
            orchestrator_member: Some("codex".into()),
            confirm_before_dispatch: false,
            max_hops: 6,
            permission_policy: mh_core::PermissionPolicy::RequireApproval,
            working_summary: String::new(),
            pinned: false,
            guidance_mode: GuidanceMode::Queue,
            forked_from: None,
            check_command_override: None,
            last_check_status: None,
            workspace_backend_override: None,
            active_whiteboard_id: None,
            side_chat_parent_id: None,
            side_chat_anchor_seq: None,
            archived_at: None,
            created_at: 0,
            updated_at: 0,
        };
        for mode in [IsolationMode::WorktreePerMember, IsolationMode::SharedCwd] {
            for has_project in [false, true] {
                session.isolation_mode = mode;
                session.project_id = has_project.then(|| "project".into());
                for (caller, purpose, orchestrator) in [
                    ("codex", None, true),
                    ("codex", Some(TurnPurpose::OrchestratorTriage), true),
                    ("codex", Some(TurnPurpose::AgentDispatch), false),
                    ("codex", Some(TurnPurpose::Normal), false),
                    ("claude", Some(TurnPurpose::Normal), false),
                    ("claude", None, false),
                ] {
                    let _turn = purpose
                        .as_ref()
                        .map(|purpose| runtime.enter_turn_role(caller, purpose));
                    let tools = list_switch_tools_for_scope(runtime.tool_scope(&session, caller));
                    let contains = |name: &str| tools.iter().any(|tool| tool["name"] == name);
                    assert!(contains("chat_send_message"));
                    assert!(contains("chat_read_messages"));
                    assert_eq!(contains("orchestrator_dispatch"), orchestrator);
                    assert_eq!(contains("models_list_catalog"), orchestrator);
                    assert_eq!(contains("memory_curate_job"), orchestrator && has_project);
                    assert_eq!(contains("memory_recall"), has_project);
                    assert_eq!(contains("memory_record_fact"), has_project);
                    assert!(contains("whiteboard_list"));
                    assert!(contains("whiteboard_read"));
                    assert!(contains("whiteboard_mutate"));
                    assert_eq!(contains("whiteboard_create_board"), orchestrator);
                    assert_eq!(
                        contains("peer_consult"),
                        mode == IsolationMode::WorktreePerMember
                    );
                }
            }
        }
        assert!(runtime.tool_scope(&session, "codex").is_orchestrator);
    }

    #[tokio::test]
    async fn whiteboard_context_and_mcp_tools_are_token_lean_and_fenced() {
        let temp = tempfile::tempdir().unwrap();
        let engine = SwitchEngine::new_with_paths(
            AppConfig::default(),
            Store::open_in_memory().unwrap(),
            AcpSupervisor::new(300),
            Arc::new(QuotaTracker::new()),
            PathBuf::new(),
            String::new(),
            String::new(),
            AppPaths {
                config_dir: temp.path().join("config"),
                data_dir: temp.path().join("data"),
                workspaces_dir: temp.path().join("workspaces"),
            },
        );
        let proj = engine
            .store
            .upsert_project("wb", temp.path().to_str().unwrap(), false)
            .unwrap();
        let (session, _members) = engine
            .store
            .create_session_with_members(
                mh_store::CreateSessionParams {
                    id: None,
                    project_id: Some(proj.id.clone()),
                    title: "WB Switch".into(),
                    base_branch: None,
                    base_commit_sha: None,
                    integration_branch: None,
                    integration_wt_path: None,
                    isolation_mode: IsolationMode::SharedCwd,
                    orchestrator_member: Some("codex".into()),
                    confirm_before_dispatch: false,
                    max_hops: 6,
                    permission_policy: mh_core::PermissionPolicy::RequireApproval,
                },
                vec![
                    mh_store::sessions::CreateSessionMember {
                        handle: "codex".into(),
                        adapter_id: "codex".into(),
                        display_name: "Codex".into(),
                        role: MemberRole::Orchestrator,
                        persona_prompt: String::new(),
                        active_model: None,
                        active_effort: None,
                        access: Default::default(),
                    },
                    mh_store::sessions::CreateSessionMember {
                        handle: "claude".into(),
                        adapter_id: "claude".into(),
                        display_name: "Claude".into(),
                        role: MemberRole::Executor,
                        persona_prompt: String::new(),
                        active_model: None,
                        active_effort: None,
                        access: Default::default(),
                    },
                ],
            )
            .unwrap();

        // 0 tokens when no whiteboards or only empty default board exists
        let (empty_ctx, empty_cursors) =
            build_whiteboard_context_block(&engine.store, &session, "codex", true);
        assert!(empty_ctx.is_empty());
        assert!(empty_cursors.is_empty());

        let board = engine
            .store
            .ensure_default_whiteboard(
                Some(&proj.id),
                None,
                mh_core::WhiteboardAuthorKind::User,
                "user",
            )
            .unwrap()
            .unwrap();
        let (still_empty_ctx, _) =
            build_whiteboard_context_block(&engine.store, &session, "codex", true);
        assert!(still_empty_ctx.is_empty());

        // Outside an active turn, mutations are fenced
        let fenced = crate::execute_mcp_tool(
            &engine,
            &session.id,
            "codex",
            "whiteboard_mutate",
            json!({
                "board_id": board.summary.id,
                "expected_revision": 1,
                "ops": [{ "op": "add_node", "kind": "note", "title": "Plan" }]
            }),
        )
        .await;
        assert!(matches!(fenced, Err(SwitchError::Cancelled)));

        // Inside an active turn, orchestrator creates a board and executor sketches on it
        let rt = engine.runtime(&session.id).await.unwrap();
        for (turn_id, handle) in [("t_codex", "codex"), ("t_claude", "claude")] {
            engine
                .store
                .start_trajectory(StartTrajectoryParams {
                    turn_id: Some(turn_id.into()),
                    session_id: session.id.clone(),
                    member_handle: handle.into(),
                    adapter_id: handle.into(),
                    model: None,
                    effort: None,
                    worktree_branch: None,
                })
                .unwrap();
        }
        let mut rx = engine.events_tx.subscribe();
        let (signal, cancel_rx) = watch::channel(0);
        let (life_tx, life_rx) = watch::channel(());
        let turn_codex = ActiveMemberTurn {
            turn_id: "t_codex".into(),
            chain_id: "c_1".into(),
            cancel_epoch: *rt.cancel_epoch.read().await,
            github_generation: None,
            cancellation: cancel_rx,
            _cancellation_signal: signal,
            finished: life_rx,
            checkout: None,
            workspace: temp.path().to_path_buf(),
            activity: Arc::new(TurnActivity::default()),
        };
        let _active_codex = rt.enter_active_turn("codex", turn_codex, life_tx);

        // Executor cannot create a board
        assert!(
            crate::execute_mcp_tool(
                &engine,
                &session.id,
                "claude",
                "whiteboard_create_board",
                json!({ "title": "Unauthorized" }),
            )
            .await
            .is_err()
        );

        let created = crate::execute_mcp_tool(
            &engine,
            &session.id,
            "codex",
            "whiteboard_create_board",
            json!({ "title": "API Sketch", "set_active": true }),
        )
        .await
        .unwrap();
        let new_board_id = created["board_id"].as_str().unwrap().to_owned();
        let session = engine.store.get_session(&session.id).unwrap();
        assert_eq!(
            session.active_whiteboard_id.as_deref(),
            Some(new_board_id.as_str())
        );

        let (signal2, cancel_rx2) = watch::channel(0);
        let (life_tx2, life_rx2) = watch::channel(());
        let turn_claude = ActiveMemberTurn {
            turn_id: "t_claude".into(),
            chain_id: "c_1".into(),
            cancel_epoch: *rt.cancel_epoch.read().await,
            github_generation: None,
            cancellation: cancel_rx2,
            _cancellation_signal: signal2,
            finished: life_rx2,
            checkout: None,
            workspace: temp.path().to_path_buf(),
            activity: Arc::new(TurnActivity::default()),
        };
        let _active_claude = rt.enter_active_turn("claude", turn_claude, life_tx2);

        let mutated = crate::execute_mcp_tool(
            &engine,
            &session.id,
            "claude",
            "whiteboard_mutate",
            json!({
                "expected_revision": 1,
                "ops": [
                    { "op": "add_node", "id": "n1", "kind": "note", "title": "Endpoint", "body": "POST /api/login" },
                    { "op": "add_node", "id": "n2", "kind": "checklist", "title": "Steps", "checklist": [{ "text": "Add handler" }] },
                    { "op": "add_edge", "from_node_id": "n1", "to_node_id": "n2", "label": "feeds" }
                ]
            }),
        )
        .await
        .unwrap();
        assert_eq!(mutated["revision"], 2);
        assert_eq!(mutated["board_id"], new_board_id);

        // Verify the update is attached to the agent trajectory
        let mut saw_pill = false;
        while let Ok(ev) = rx.try_recv() {
            if let WsEvent::TrajectoryEvent { event, .. } = ev
                && event.turn_id == "t_claude"
                && event.payload["rawOutput"]["kind"] == "sketchboard_update"
                && event.payload["rawOutput"]["board_id"] == new_board_id
            {
                saw_pill = true;
            }
        }
        assert!(saw_pill);

        // First message context for codex sees the board; advancing cursor makes subsequent turn 0 tokens
        let (ctx1, cursors1) =
            build_whiteboard_context_block(&engine.store, &session, "codex", false);
        assert!(ctx1.contains("<whiteboard_updates>"));
        assert!(ctx1.contains("API Sketch"));
        assert!(ctx1.len() <= 600);
        for (bid, rev) in cursors1 {
            engine
                .store
                .set_member_whiteboard_cursor(&session.id, "codex", &bid, rev)
                .unwrap();
        }
        let (ctx2, cursors2) =
            build_whiteboard_context_block(&engine.store, &session, "codex", false);
        assert!(ctx2.is_empty());
        assert!(cursors2.is_empty());

        // whiteboard_read omits coordinates (x, y, w, h)
        let read_res = crate::execute_mcp_tool(
            &engine,
            &session.id,
            "codex",
            "whiteboard_read",
            json!({ "board_id": new_board_id }),
        )
        .await
        .unwrap();
        let node0 = &read_res["nodes"][0];
        assert!(node0.get("x").is_none());
        assert!(node0.get("y").is_none());
        assert!(node0.get("w").is_none());
        assert!(node0.get("h").is_none());
        assert_eq!(read_res["detail"], "summary");

        crate::execute_mcp_tool(
            &engine,
            &session.id,
            "claude",
            "whiteboard_mutate",
            json!({
                "board_id": new_board_id,
                "expected_revision": 2,
                "ops": [{ "op": "update_node", "id": "n1", "body": "\nX".repeat(8 * 1024) }]
            }),
        )
        .await
        .unwrap();
        let oversized = crate::execute_mcp_tool(
            &engine,
            &session.id,
            "claude",
            "whiteboard_read",
            json!({ "board_id": new_board_id, "detail": "full", "node_ids": ["n1"] }),
        )
        .await
        .unwrap();
        assert_eq!(oversized["nodes"][0]["detail"], "summary");
        assert_eq!(oversized["truncated"], true);
        assert!(oversized.to_string().len() <= 16 * 1024);
    }

    #[tokio::test]
    async fn prompt_time_zone_prefers_adapter_or_proxy_and_omits_browser_leak() {
        let store = Store::open_in_memory().unwrap();
        let supervisor = AcpSupervisor::new(300);
        let engine = SwitchEngine::new_with_paths(
            AppConfig::default(),
            store,
            supervisor,
            Arc::new(QuotaTracker::new()),
            std::env::current_exe().unwrap(),
            String::new(),
            "token".into(),
            mh_core::AppPaths {
                config_dir: std::env::temp_dir(),
                data_dir: std::env::temp_dir(),
                workspaces_dir: std::env::temp_dir(),
            },
        );
        let (session, members) = engine
            .store
            .create_session_with_members(
                mh_store::CreateSessionParams {
                    id: None,
                    project_id: None,
                    title: "Timezone check".into(),
                    base_branch: None,
                    base_commit_sha: None,
                    integration_branch: None,
                    integration_wt_path: None,
                    isolation_mode: IsolationMode::SharedCwd,
                    orchestrator_member: Some("claude".into()),
                    confirm_before_dispatch: false,
                    max_hops: 6,
                    permission_policy: mh_core::PermissionPolicy::RequireApproval,
                },
                vec![mh_store::sessions::CreateSessionMember {
                    handle: "claude".into(),
                    adapter_id: "claude".into(),
                    display_name: "Claude".into(),
                    role: MemberRole::Both,
                    persona_prompt: String::new(),
                    active_model: None,
                    active_effort: None,
                    access: Default::default(),
                }],
            )
            .unwrap();
        let member = &members[0];

        let proxy = "socks5h://egress-proxy:7891";
        let resolved_undetected = mh_core::outbound_proxy::resolve_prompt_time_zone(
            None,
            Some(proxy),
            Some("Asia/Singapore"),
            &mh_core::outbound_proxy::PromptTimeZonePolicy::Auto,
        );
        assert_eq!(resolved_undetected, None);
        let (omitted_prompt, _, _, _) = engine
            .compose_prompt(
                &session,
                member,
                &[],
                "Hello",
                &TurnPurpose::Normal,
                PromptScope {
                    skills: &[],
                    time_zone: resolved_undetected.as_deref(),
                    first_message: true,
                    access: &mh_core::EffectiveAccessScope::default(),
                },
            )
            .await;
        assert!(!omitted_prompt.contains("<client_time_zone>"));

        let resolved_explicit = mh_core::outbound_proxy::resolve_prompt_time_zone(
            Some("America/New_York"),
            Some(proxy),
            Some("Asia/Singapore"),
            &mh_core::outbound_proxy::PromptTimeZonePolicy::Auto,
        );
        assert_eq!(resolved_explicit.as_deref(), Some("America/New_York"));
        let (explicit_prompt, _, _, _) = engine
            .compose_prompt(
                &session,
                member,
                &[],
                "Hello",
                &TurnPurpose::Normal,
                PromptScope {
                    skills: &[],
                    time_zone: resolved_explicit.as_deref(),
                    first_message: true,
                    access: &mh_core::EffectiveAccessScope::default(),
                },
            )
            .await;
        assert!(explicit_prompt.contains("<client_time_zone>America/New_York</client_time_zone>"));
    }
}

fn validate_available_targets<'a>(
    targets: impl IntoIterator<Item = &'a str>,
    available: &HashSet<String>,
) -> Result<(), SwitchError> {
    let unavailable: Vec<_> = targets
        .into_iter()
        .filter(|target| !available.contains(*target))
        .map(|target| format!("@{target}"))
        .collect();
    if unavailable.is_empty() {
        return Ok(());
    }
    let mut alternatives: Vec<_> = available
        .iter()
        .map(|target| format!("@{target}"))
        .collect();
    alternatives.sort();
    Err(SwitchError::Validation(format!(
        "Unavailable harnesses: {}. Available members: {}.",
        unavailable.join(", "),
        if alternatives.is_empty() {
            "none".into()
        } else {
            alternatives.join(", ")
        }
    )))
}

struct SwitchCallbacks {
    engine: std::sync::Weak<SwitchEngine>,
    session_id: String,
    member_handle: String,
    has_mcp_bridge: bool,
    cancel_epoch: u64,
    activity: Arc<TurnActivity>,
    worktree: PathBuf,
    touched_files: Mutex<HashSet<String>>,
    counters: Mutex<TurnCounters>,
}

#[derive(Default)]
struct TurnCounters {
    tool_ids: HashSet<String>,
    tool_calls: u32,
    file_edits: u32,
    thoughts: u32,
    activity: TrajectoryActivityTracker,
}

impl TurnCounters {
    fn record(&mut self, kind: TrajectoryEventKind, payload: &Value) -> bool {
        let previous = self.activity.latest().cloned();
        self.activity.observe(kind, payload);
        let changed_count = match kind {
            TrajectoryEventKind::ToolCall => {
                let added = payload
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .is_none_or(|id| self.tool_ids.insert(id.to_string()));
                if added {
                    self.tool_calls = self.tool_calls.saturating_add(1);
                }
                added
            }
            TrajectoryEventKind::Diff => {
                self.file_edits = self.file_edits.saturating_add(1);
                true
            }
            TrajectoryEventKind::Thought => {
                self.thoughts = self.thoughts.saturating_add(1);
                true
            }
            _ => false,
        };
        changed_count || previous.as_ref() != self.activity.latest()
    }
}

#[async_trait]
impl BrokerCallbacks for SwitchCallbacks {
    fn terminal_environment(&self) -> Vec<(String, String)> {
        self.engine.upgrade().map_or_else(Vec::new, |engine| {
            engine.workspace_environment(&self.worktree)
        })
    }

    fn supports_questions(&self) -> bool {
        true
    }

    async fn request_user_question(
        &self,
        question: mh_core::Question,
    ) -> Result<mh_core::QuestionResponse, AcpError> {
        let engine = self.engine.upgrade().ok_or(AcpError::Cancelled)?;
        let _pause = self.activity.pause();
        engine
            .ask_user(&self.session_id, &self.member_handle, question)
            .await
            .map_err(|error| AcpError::PermissionDenied(error.to_string()))
    }
    fn may_auto_approve_switch_tool(&self, tool: &str) -> bool {
        let is_registered = self.has_mcp_bridge && crate::mcp::is_registered_switch_tool(tool);
        if !is_registered {
            return false;
        }
        let Some(engine) = self.engine.upgrade() else {
            return false;
        };
        let Ok(session) = engine.store.get_session(&self.session_id) else {
            return false;
        };
        if session.archived_at.is_some() {
            return false;
        }
        engine
            .store
            .get_member(&self.session_id, &self.member_handle)
            .is_ok()
    }

    async fn request_user_permission(
        &self,
        prompt: PendingPermissionView,
    ) -> Result<PermissionResolution, AcpError> {
        let Some(engine) = self.engine.upgrade() else {
            return Ok(PermissionResolution::Cancelled);
        };
        let _pause = self.activity.pause();
        let (tx, rx) = oneshot::channel();
        let req_id = prompt.request_id.clone();
        let rt = engine
            .get_runtime(&self.session_id)
            .await
            .ok_or(AcpError::Cancelled)?;
        let turn_id = prompt.turn_id.clone();
        let chain_id = engine
            .active_chain_for_member(&self.session_id, &self.member_handle)
            .await;

        let epoch = rt.cancel_epoch.read().await;
        if *epoch != self.cancel_epoch {
            return Ok(PermissionResolution::Cancelled);
        }
        let mut pending = rt.pending_permissions.lock().await;
        pending.insert(
            req_id.clone(),
            PendingPermissionEntry {
                view: prompt.clone(),
                tx,
            },
        );

        let card = engine.store.append_message(NewMessageParams {
            id: None,
            session_id: self.session_id.clone(),
            chain_id,
            parent_msg_id: None,
            sender_kind: SenderKind::System,
            sender_id: self.member_handle.clone(),
            recipients: Vec::new(),
            kind: MessageKind::PermissionCard,
            content: prompt.title.clone(),
            turn_id: prompt.turn_id.clone(),
            metadata: serde_json::to_value(&prompt).unwrap_or(Value::Null),
        });

        let _ = engine.events_tx.send(WsEvent::ActivityNotification {
            session_id: self.session_id.clone(),
            id: req_id,
            member_handle: self.member_handle.clone(),
            kind: ActivityNotificationKind::ApprovalRequired,
        });
        let _ = engine
            .events_tx
            .send(WsEvent::PermissionRequested { prompt });
        if let Ok(message) = card {
            let _ = engine
                .events_tx
                .send(WsEvent::ChatMessageCreated { message });
        }
        drop(pending);
        drop(epoch);

        engine
            .set_member_status(
                &self.session_id,
                &self.member_handle,
                MemberStatus::WaitingPermission,
                turn_id.clone(),
            )
            .await;

        let res = rx.await.unwrap_or(PermissionResolution::Cancelled);
        let epoch = rt.cancel_epoch.read().await;
        if matches!(res, PermissionResolution::Cancelled) || *epoch != self.cancel_epoch {
            return Ok(PermissionResolution::Cancelled);
        }

        engine
            .set_member_status(
                &self.session_id,
                &self.member_handle,
                MemberStatus::Thinking,
                turn_id,
            )
            .await;

        Ok(res)
    }

    async fn record_trajectory_event(
        &self,
        turn_id: &str,
        kind: TrajectoryEventKind,
        payload: Value,
    ) {
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        if kind == TrajectoryEventKind::Diff
            && let Some(path) = payload.get("path").and_then(Value::as_str)
        {
            let path = Path::new(path);
            if let Ok(relative) = path.strip_prefix(&self.worktree) {
                self.record_touched_file(turn_id, relative.to_string_lossy().into_owned())
                    .await;
            } else if path.is_relative() {
                self.record_touched_file(turn_id, path.to_string_lossy().into_owned())
                    .await;
            }
        }
        let mut counters = self.counters.lock().await;
        let changed = counters.record(kind, &payload);
        if let Ok(inserted) = engine
            .store
            .append_trajectory_events(turn_id, &[(kind, payload)])
        {
            for ev in inserted {
                let _ = engine.events_tx.send(WsEvent::TrajectoryEvent {
                    session_id: self.session_id.clone(),
                    turn_id: turn_id.to_string(),
                    event: ev.bound_workspace_payload(),
                });
            }
        }

        if changed {
            let _ = engine.events_tx.send(WsEvent::TrajectoryCounters {
                session_id: self.session_id.clone(),
                turn_id: turn_id.to_string(),
                tool_calls: counters.tool_calls,
                file_edits: counters.file_edits,
                thoughts: counters.thoughts,
                latest_activity: counters.activity.latest().cloned(),
            });
        }
    }

    async fn record_touched_file(&self, _turn_id: &str, rel_path: String) {
        self.touched_files.lock().await.insert(rel_path);
    }

    async fn record_skill_read(&self, turn_id: &str, target: &Path) {
        if let Some(engine) = self.engine.upgrade() {
            engine.record_skill_use_for_path(
                &self.session_id,
                &self.member_handle,
                turn_id,
                target,
            );
        }
    }
}

struct SwitchStreamListener {
    engine: std::sync::Weak<SwitchEngine>,
    session_id: String,
    member_handle: String,
    chat: Option<NewMessageParams>,
    segment: Mutex<ChatSegment>,
    closed: AtomicBool,
    callbacks: Arc<SwitchCallbacks>,
}

#[derive(Default)]
struct ChatSegment {
    message_id: Option<String>,
    finalized: bool,
    recovery_anchor: bool,
    resume_anchor_seq: Option<i64>,
}

impl SwitchStreamListener {
    async fn start_recovery_segment(&self) -> Result<(), SwitchError> {
        let (Some(chat), Some(engine)) = (&self.chat, self.engine.upgrade()) else {
            return Ok(());
        };
        let mut segment = self.segment.lock().await;
        let message = engine.store.append_message(chat.clone())?;
        segment.message_id = Some(message.id.clone());
        segment.recovery_anchor = true;
        segment.resume_anchor_seq = Some(message.seq);
        let _ = engine
            .events_tx
            .send(WsEvent::ChatMessageCreated { message });
        Ok(())
    }

    async fn close_updates(&self) {
        self.closed.store(true, Ordering::Release);
        // Drain a callback already committing an update before finishing the turn.
        drop(self.segment.lock().await);
    }

    async fn record_stream_event(&self, turn_id: &str, kind: TrajectoryEventKind, payload: Value) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let _segment = self.segment.lock().await;
        if !self.closed.load(Ordering::Acquire) {
            self.callbacks
                .record_trajectory_event(turn_id, kind, payload)
                .await;
        }
    }

    fn notify(&self, kind: ActivityNotificationKind) {
        if let (Some(chat), Some(engine)) = (&self.chat, self.engine.upgrade())
            && let Some(id) = &chat.turn_id
        {
            let _ = engine.events_tx.send(WsEvent::ActivityNotification {
                session_id: self.session_id.clone(),
                id: id.clone(),
                member_handle: self.member_handle.clone(),
                kind,
            });
        }
    }
    fn complete_segment(
        engine: &SwitchEngine,
        id: &str,
        turn_complete: bool,
    ) -> Result<(), SwitchError> {
        let message = engine.store.get_message(id)?;
        let mut metadata = message.metadata;
        metadata["streaming"] = json!(false);
        metadata["turn_complete"] = json!(turn_complete);
        let message = engine
            .store
            .complete_stream_message(id, &message.content, &metadata)?;
        let _ = engine
            .events_tx
            .send(WsEvent::ChatMessageCompleted { message });
        Ok(())
    }

    async fn finish_failed_turn(
        &self,
        turn_id: &str,
        error: &AcpError,
        stage: &str,
    ) -> Result<(), SwitchError> {
        self.close_updates().await;
        let Some(engine) = self.engine.upgrade() else {
            return Ok(());
        };
        let cancelled = matches!(error, AcpError::Cancelled);
        let (turn_status, member_status) = if cancelled {
            (TurnStatus::Cancelled, MemberStatus::Idle)
        } else {
            (TurnStatus::Failed, MemberStatus::Error)
        };
        if let Err(error) = engine.store.finish_trajectory(
            turn_id,
            turn_status,
            &error.to_string(),
            &[],
            &DiffStat::default(),
            None,
        ) {
            warn!(%error, %turn_id, session_id = %self.session_id, "Could not record failed turn trajectory");
        }
        engine
            .set_member_status(&self.session_id, &self.member_handle, member_status, None)
            .await;
        self.finish_chat(Some((error, stage))).await?;
        if !cancelled {
            self.notify(ActivityNotificationKind::TurnFailed);
        }
        Ok(())
    }

    async fn finish_chat(&self, notice: Option<(&AcpError, &str)>) -> Result<(), SwitchError> {
        self.closed.store(true, Ordering::Release);
        let mut segment = self.segment.lock().await;
        if segment.finalized {
            return Ok(());
        }
        segment.finalized = true;
        let (Some(chat), Some(engine)) = (&self.chat, self.engine.upgrade()) else {
            return Ok(());
        };
        let previous = segment.message_id.take();
        let mut params = chat.clone();
        if let Some(seq) = segment.resume_anchor_seq {
            params.metadata["resume_anchor_seq"] = json!(seq);
        }
        params.metadata["streaming"] = json!(false);
        params.metadata["turn_complete"] = json!(true);
        if let Some((error, stage)) = notice {
            match error {
                AcpError::Cancelled => params.metadata["cancelled"] = json!(true),
                _ => {
                    let (reason, message) = match error {
                        AcpError::UnresolvedMerge(_)
                            if chat.metadata.get("executor_conflict_resolution").is_some() =>
                        {
                            (
                                "merge_unresolved",
                                "The executor finished without merging the integration commit into its worktree.",
                            )
                        }
                        AcpError::UnresolvedMerge(_) => (
                            "merge_unresolved",
                            "The orchestrator finished without merging the executor’s commit. Resume the resolution or finish the merge in the integration worktree.",
                        ),
                        AcpError::ModelUnavailable(_) => (
                            "model_unavailable",
                            "Antigravity could not load the selected model. Check the connection, then retry or choose another available model.",
                        ),
                        AcpError::ModelCatalogUnavailable => (
                            "model_catalog_unavailable",
                            "Antigravity could not load its model list. Check the network or proxy connection, then resume.",
                        ),
                        AcpError::Network(_) => (
                            "network",
                            "The harness lost its connection. Resume the turn when you are back online.",
                        ),
                        AcpError::AuthenticationRequired => (
                            "authentication_required",
                            "The harness could not verify your sign-in. Check the connection or sign in again in Settings.",
                        ),
                        AcpError::RateLimited(_) => (
                            "rate_limited",
                            "The harness reported a usage limit. Wait for it to reset or use another harness.",
                        ),
                        AcpError::Timeout(_) => {
                            ("timeout", "The harness did not respond in time. Try again.")
                        }
                        _ => ("error", "The harness could not complete the turn."),
                    };
                    params.content = message.into();
                    params.metadata["error"] = json!(true);
                    params.metadata["error_reason"] = json!(reason);
                    params.metadata["error_stage"] = json!(stage);
                    params.metadata["error_detail"] =
                        json!(truncate_str(&error.to_string(), 2_000));
                    if matches!(error, AcpError::AuthenticationRequired) {
                        params.metadata["authentication_required"] = json!(true);
                    }
                }
            }
            params.metadata["continuation"] = json!(previous.is_some());
        }
        if let Some(id) = previous.as_deref() {
            if segment.recovery_anchor {
                let message = engine.store.materialize_recovery_anchor(id, params)?;
                let _ = engine
                    .events_tx
                    .send(WsEvent::ChatMessageCompleted { message });
                return Ok(());
            }
            if let Some((AcpError::ModelUnavailable(detail), _)) = notice {
                let existing = engine.store.get_message(id)?;
                if existing.content.trim() == detail.trim() {
                    params.metadata["continuation"] = existing.metadata["continuation"].clone();
                    let message = engine.store.complete_stream_message(
                        id,
                        &params.content,
                        &params.metadata,
                    )?;
                    let _ = engine
                        .events_tx
                        .send(WsEvent::ChatMessageCompleted { message });
                    return Ok(());
                }
            }
            Self::complete_segment(&engine, id, notice.is_none())?;
            if notice.is_none() {
                return Ok(());
            }
        }
        let message = engine.store.append_message(params)?;
        let _ = engine
            .events_tx
            .send(WsEvent::ChatMessageCompleted { message });
        Ok(())
    }
}

#[async_trait]
impl TurnStreamListener for SwitchStreamListener {
    async fn on_text_delta(&self, turn_id: &str, delta: String, new_segment: bool) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let (Some(chat), Some(engine)) = (&self.chat, self.engine.upgrade()) else {
            return;
        };
        let mut segment = self.segment.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        if segment.recovery_anchor
            && let Some(id) = segment.message_id.as_deref()
        {
            if delta.is_empty() {
                return;
            }
            let mut params = chat.clone();
            params.content = delta;
            params.metadata["resume_anchor_seq"] = json!(segment.resume_anchor_seq);
            match engine.store.materialize_recovery_anchor(id, params) {
                Ok(message) => {
                    segment.recovery_anchor = false;
                    let _ = engine
                        .events_tx
                        .send(WsEvent::ChatMessageCreated { message });
                }
                Err(error) => warn!(%error, %turn_id, "could not publish the first chat segment"),
            }
        } else if new_segment || segment.message_id.is_none() {
            let mut params = chat.clone();
            params.content = delta;
            params.metadata["continuation"] = json!(segment.message_id.is_some());
            if let Some(seq) = segment.resume_anchor_seq {
                params.metadata["resume_anchor_seq"] = json!(seq);
            }
            match engine.store.append_message(params) {
                Ok(message) => {
                    if let Some(previous) = segment.message_id.replace(message.id.clone())
                        && let Err(error) = Self::complete_segment(&engine, &previous, false)
                    {
                        warn!(%error, %turn_id, "could not complete chat segment");
                    }
                    let _ = engine
                        .events_tx
                        .send(WsEvent::ChatMessageCreated { message });
                }
                Err(error) => warn!(%error, %turn_id, "could not start chat segment"),
            }
        } else if let Some(msg_id) = segment.message_id.as_ref()
            && let Ok(revision) = engine.store.append_message_delta(msg_id, &delta, false)
        {
            let message_id = msg_id.clone();
            let _ = engine.events_tx.send(WsEvent::ChatMessageDelta {
                session_id: self.session_id.clone(),
                message_id,
                turn_id: turn_id.to_string(),
                member_handle: self.member_handle.clone(),
                delta,
                revision,
                replace: false,
            });
        }
    }

    async fn on_thought_delta(&self, turn_id: &str, delta: String) {
        self.record_stream_event(
            turn_id,
            TrajectoryEventKind::Thought,
            json!({ "text": delta }),
        )
        .await;
    }

    async fn on_trajectory_event(&self, turn_id: &str, kind: TrajectoryEventKind, payload: Value) {
        self.record_stream_event(turn_id, kind, payload).await;
    }

    async fn on_config_options_updated(&self, _options: Vec<DiscoveredConfigOption>) {}
}
