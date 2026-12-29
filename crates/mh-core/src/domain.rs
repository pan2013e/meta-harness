use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum BaseUpdatePhase {
    Integration,
    Agents { total: usize },
    Done,
}

/// A validated local directory or SSH repository.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    #[serde(default = "initially_recent")]
    pub in_recents: bool,
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub is_git_repo: bool,
    pub created_at: i64,
    pub last_opened_at: i64,
    #[serde(default)]
    pub check_command: Option<String>,
    #[serde(default)]
    pub cow_seed_dirs: Vec<String>,
    #[serde(default)]
    pub workspace_backend: WorkspaceBackendKind,
    #[serde(default)]
    pub kind: ProjectKind,
    #[serde(default)]
    pub ssh_target: Option<String>,
    #[serde(default)]
    pub ssh_remote_path: Option<String>,
    #[serde(default)]
    pub keep_idle_sessions_up_to_date: bool,
    #[serde(default)]
    pub cache_settings: ProjectCacheSettings,
    #[serde(default)]
    pub use_user_git_identity: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheScope {
    #[default]
    Project,
    Isolated,
    Global,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectCacheSettings {
    pub scope: CacheScope,
    pub allow_unverified: bool,
    pub compiled_outputs: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    #[default]
    Local,
    Ssh,
}

fn initially_recent() -> bool {
    true
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceBackendKind {
    #[default]
    Native,
    Vfs,
}

impl WorkspaceBackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Vfs => "vfs",
        }
    }

    pub fn parse(value: &str) -> Self {
        if value == "vfs" {
            Self::Vfs
        } else {
            Self::Native
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationMode {
    WorktreePerMember,
    SharedCwd,
}

impl IsolationMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::WorktreePerMember => "worktree_per_member",
            Self::SharedCwd => "shared_cwd",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "shared_cwd" => Self::SharedCwd,
            _ => Self::WorktreePerMember,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionPolicy {
    #[serde(alias = "worktree_smart", alias = "strict")]
    RequireApproval,
    #[serde(alias = "autonomous_sandbox")]
    ApproveForMe,
    FullAccess,
    Unattended,
}

impl PermissionPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::RequireApproval => "require_approval",
            Self::ApproveForMe => "approve_for_me",
            Self::FullAccess => "full_access",
            Self::Unattended => "unattended",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "approve_for_me" | "autonomous_sandbox" => Self::ApproveForMe,
            "full_access" => Self::FullAccess,
            "unattended" => Self::Unattended,
            _ => Self::RequireApproval,
        }
    }
}

/// Session hop limit that never pauses a chain. Counters only advance while
/// `hops_used < max_hops`, so the ordinary limit checks need no special case.
pub const UNLIMITED_HOPS: u32 = u32::MAX;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub base_branch: Option<String>,
    pub base_commit_sha: Option<String>,
    pub integration_branch: Option<String>,
    pub integration_wt_path: Option<String>,
    pub isolation_mode: IsolationMode,
    pub orchestrator_member: Option<String>,
    pub confirm_before_dispatch: bool,
    #[serde(default)]
    pub auto_handoff_on_rate_limit: bool,
    /// Agent hops before the chain pauses for confirmation. [`UNLIMITED_HOPS`] never pauses.
    pub max_hops: u32,
    pub permission_policy: PermissionPolicy,
    pub working_summary: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub guidance_mode: GuidanceMode,
    #[serde(default)]
    pub forked_from: Option<String>,
    #[serde(default)]
    pub archived_at: Option<i64>,
    #[serde(default)]
    pub check_command_override: Option<String>,
    #[serde(default)]
    pub last_check_status: Option<GitCheckStatus>,
    #[serde(default)]
    pub workspace_backend_override: Option<WorkspaceBackendKind>,
    #[serde(default)]
    pub active_whiteboard_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_chat_parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_chat_anchor_seq: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitCheckStatus {
    pub commit_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_sha256: Option<String>,
    pub status: GitCheckOutcome,
    pub summary: String,
    pub output_excerpt: String,
    pub last_member: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitCheckOutcome {
    Running,
    Passed,
    Failed,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuidanceMode {
    #[default]
    Queue,
    Interrupt,
}

impl GuidanceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Interrupt => "interrupt",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "interrupt" => Self::Interrupt,
            _ => Self::Queue,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberRole {
    Orchestrator,
    Executor,
    Both,
}

impl MemberRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::Executor => "executor",
            Self::Both => "both",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "orchestrator" => Self::Orchestrator,
            "both" => Self::Both,
            _ => Self::Executor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberStatus {
    Hibernated,
    Spawning,
    Idle,
    Thinking,
    RunningTool,
    Consulting,
    WaitingPermission,
    WaitingBackground,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMember {
    pub session_id: String,
    pub handle: String,
    pub adapter_id: String,
    pub display_name: String,
    pub role: MemberRole,
    pub persona_prompt: String,
    pub worktree_branch: Option<String>,
    pub worktree_path: Option<String>,
    pub acp_session_id: Option<String>,
    pub active_model: Option<String>,
    pub active_effort: Option<String>,
    pub last_seen_msg_seq: i64,
    #[serde(flatten)]
    pub access: crate::AccessScopeSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalPersona {
    pub handle: String,
    pub adapter_id: String,
    pub display_name: String,
    pub persona_prompt: String,
    pub active_model: Option<String>,
    pub active_effort: Option<String>,
    #[serde(flatten)]
    pub access: crate::AccessScopeSpec,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TurnModelSelection {
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionRule {
    pub id: String,
    pub session_id: String,
    pub tool_kind: String,
    pub pattern: String,
    pub decision: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SenderKind {
    User,
    Member,
    Orchestrator,
    System,
}

impl SenderKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Member => "member",
            Self::Orchestrator => "orchestrator",
            Self::System => "system",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "user" => Self::User,
            "orchestrator" => Self::Orchestrator,
            "system" => Self::System,
            _ => Self::Member,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Text,
    DispatchCard,
    AgentAction,
    ConsultThread,
    ActivityPill,
    PermissionCard,
    UserQuestion,
    MergeNotice,
    SystemNotice,
}

impl MessageKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::DispatchCard => "dispatch_card",
            Self::AgentAction => "agent_action",
            Self::ConsultThread => "consult_thread",
            Self::ActivityPill => "activity_pill",
            Self::PermissionCard => "permission_card",
            Self::UserQuestion => "user_question",
            Self::MergeNotice => "merge_notice",
            Self::SystemNotice => "system_notice",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "dispatch_card" => Self::DispatchCard,
            "agent_action" => Self::AgentAction,
            "consult_thread" => Self::ConsultThread,
            "activity_pill" => Self::ActivityPill,
            "permission_card" => Self::PermissionCard,
            "user_question" => Self::UserQuestion,
            "merge_notice" => Self::MergeNotice,
            "system_notice" => Self::SystemNotice,
            _ => Self::Text,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub seq: i64,
    pub id: String,
    pub session_id: String,
    pub chain_id: String,
    pub parent_msg_id: Option<String>,
    pub sender_kind: SenderKind,
    pub sender_id: String,
    pub recipients: Vec<String>,
    pub kind: MessageKind,
    pub content: String,
    pub turn_id: Option<String>,
    pub metadata: Value,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Running,
    Completed,
    Cancelled,
    Failed,
}

impl TurnStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "completed" => Self::Completed,
            "cancelled" => Self::Cancelled,
            "failed" => Self::Failed,
            _ => Self::Running,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiffStat {
    pub files_changed: u32,
    pub insertions: u32,
    pub deletions: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnTrajectory {
    pub turn_id: String,
    pub session_id: String,
    pub member_handle: String,
    pub adapter_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub worktree_branch: Option<String>,
    pub head_commit_sha: Option<String>,
    pub status: TurnStatus,
    pub summary: String,
    pub touched_files: Vec<String>,
    pub diff_stat: DiffStat,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_activity: Option<TrajectoryActivity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrajectoryActivity {
    pub kind: TrajectoryEventKind,
    pub label: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrajectoryEventKind {
    Thought,
    Plan,
    Skill,
    ToolCall,
    Diff,
    Terminal,
    Error,
}

impl TrajectoryEventKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Thought => "thought",
            Self::Plan => "plan",
            Self::Skill => "skill",
            Self::ToolCall => "tool_call",
            Self::Diff => "diff",
            Self::Terminal => "terminal",
            Self::Error => "error",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "thought" => Self::Thought,
            "plan" => Self::Plan,
            "skill" => Self::Skill,
            "diff" => Self::Diff,
            "terminal" => Self::Terminal,
            "error" => Self::Error,
            _ => Self::ToolCall,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrajectoryEvent {
    pub id: i64,
    pub turn_id: String,
    pub event_kind: TrajectoryEventKind,
    pub payload: Value,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrajectoryDetailLevel {
    Summary,
    ToolCalls,
    Diffs,
    Full,
}

impl TrajectoryDetailLevel {
    pub fn parse(s: &str) -> Self {
        match s {
            "tool_calls" => Self::ToolCalls,
            "diffs" => Self::Diffs,
            "full" => Self::Full,
            _ => Self::Summary,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSource {
    LocalLogEstimate,
    LiveProbe,
    UserCalibrated,
    Cooldown429,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub id: String,
    pub label: String,
    pub remaining_pct: f32,
    pub resets_at: Option<i64>,
    pub window_mins: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaSnapshot {
    pub adapter_id: String,
    pub plan_label: Option<String>,
    pub window_5h_remaining_pct: Option<f32>,
    pub window_5h_resets_at: Option<i64>,
    pub weekly_remaining_pct: Option<f32>,
    pub weekly_resets_at: Option<i64>,
    pub local_5h_tokens_est: u64,
    pub rate_limited_until: Option<i64>,
    pub exact_probe_opt_in: bool,
    pub source: QuotaSource,
    #[serde(default)]
    pub windows: Vec<QuotaWindow>,
    #[serde(default)]
    pub credits_label: Option<String>,
    #[serde(default)]
    pub status_note: Option<String>,
    #[serde(default)]
    pub shared_profile_usage: bool,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpisodicJob {
    pub id: String,
    pub project_id: String,
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    pub member_handle: String,
    pub adapter_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub task_brief: String,
    pub curated_summary: String,
    pub touched_modules: Vec<String>,
    pub outcome: String,
    pub curated_by: String,
    pub pinned: bool,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectFact {
    pub id: String,
    pub project_id: String,
    pub category: String,
    pub summary: String,
    pub author_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationPreferences {
    #[serde(default = "legacy_notifications_enabled")]
    pub enabled: bool,
    pub approval_requests: bool,
    pub turn_completions: bool,
}

fn legacy_notifications_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityNotificationKind {
    ApprovalRequired,
    TurnCompleted,
    TurnFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromoteMode {
    Merge,
    Squash,
    Patch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchTaskSpec {
    pub target: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub task_brief: String,
    #[serde(default = "default_dispatch_mode")]
    pub mode: String,
    #[serde(flatten)]
    pub access: crate::AccessScopeSpec,
}

fn default_dispatch_mode() -> String {
    "parallel".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigOptionChoice {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredConfigOption {
    pub id: String,
    pub category: Option<String>,
    pub label: Option<String>,
    pub current_value: Option<String>,
    pub choices: Vec<ConfigOptionChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelChoiceDetail {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub default_effort: Option<String>,
    #[serde(default)]
    pub supported_efforts: Vec<ConfigOptionChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterModelCatalog {
    pub adapter_id: String,
    #[serde(default)]
    pub live_catalog: bool,
    #[serde(default)]
    pub default_model_label: Option<String>,
    pub models: Vec<ConfigOptionChoice>,
    #[serde(default)]
    pub model_details: Vec<ModelChoiceDetail>,
    pub efforts: Vec<ConfigOptionChoice>,
    pub default_context_window: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StorageSummary {
    pub total_bytes: u64,
    pub database_bytes: u64,
    pub active_worktrees_bytes: u64,
    pub active_worktrees_count: u32,
    pub standalone_workspaces_bytes: u64,
    pub standalone_count: u32,
    pub archived_sessions_count: u32,
    pub archived_bytes: u64,
    pub cache_and_orphans_bytes: u64,
    #[serde(default)]
    pub blob_cache_bytes: u64,
    #[serde(default)]
    pub shared_dependency_cache_bytes: u64,
    #[serde(default)]
    pub shared_dependency_cache_by_tool: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub shared_dependency_cache_max_gib: Option<u32>,
    #[serde(default)]
    pub recovered_workspace_bytes: u64,
    #[serde(default)]
    pub workspace_recovery_bytes: u64,
    #[serde(default)]
    pub workspace_recovery_bundles: Vec<WorkspaceRecoveryBundle>,
    #[serde(default)]
    pub reclaimable_cache_bytes: u64,
    #[serde(default)]
    pub retained_cache_bytes: u64,
    #[serde(default)]
    pub accounting_incomplete: bool,
    pub orphan_dirs_count: u32,
    pub data_dir: String,
    pub workspaces_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceRecoveryBundle {
    pub id: String,
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdapterModelPref {
    pub adapter_id: String,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PromptCacheResume {
    pub last_prompt_at: i64,
    pub ttl_secs: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MemberContextBreakdown {
    pub handle: String,
    pub adapter_id: String,
    pub model: Option<String>,
    pub used_tokens: u64,
    pub context_window: u64,
    pub is_exact: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_resume: Option<PromptCacheResume>,
    pub system_and_persona_tokens: u64,
    #[serde(default)]
    pub meta_harness_tokens: u64,
    pub memory_and_telemetry_tokens: u64,
    pub chat_history_tokens: u64,
    pub agent_and_tool_tokens: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionContextReport {
    pub session_id: String,
    pub members: Vec<MemberContextBreakdown>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionPromptOption {
    pub option_id: String,
    pub label: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPermissionView {
    pub request_id: String,
    pub session_id: String,
    pub member_handle: String,
    pub turn_id: Option<String>,
    pub tool_kind: String,
    pub title: String,
    pub detail: String,
    pub suggested_pattern: Option<String>,
    pub options: Vec<PermissionPromptOption>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionActivity {
    pub session_id: String,
    pub project_id: Option<String>,
    pub active_turn_count: usize,
    pub pending_permission_count: usize,
    pub pending_question_count: usize,
    pub hop_paused: bool,
    pub latest_msg_seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_msg_seq: Option<i64>,
}

/// Multiplexed WebSocket event envelope broadcast from `mh-server` to web clients.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsEvent {
    #[serde(rename = "session.activity_updated")]
    SessionActivityUpdated {
        #[serde(flatten)]
        activity: SessionActivity,
    },
    #[serde(rename = "git.check_updated")]
    GitCheckUpdated {
        session_id: String,
        #[serde(flatten)]
        check: GitCheckStatus,
    },
    #[serde(rename = "chat.request_turns")]
    ChatRequestTurns {
        session_id: String,
        turns: crate::RequestTurns,
    },
    #[serde(rename = "chat.message_created")]
    ChatMessageCreated { message: ChatMessage },
    #[serde(rename = "chat.message_delta")]
    ChatMessageDelta {
        session_id: String,
        message_id: String,
        turn_id: String,
        member_handle: String,
        delta: String,
        #[serde(default)]
        revision: u64,
        #[serde(default)]
        replace: bool,
    },
    #[serde(rename = "chat.message_completed")]
    ChatMessageCompleted { message: ChatMessage },
    #[serde(rename = "switch.dispatch_decided")]
    SwitchDispatchDecided {
        session_id: String,
        dispatch_id: String,
        message_id: String,
        status: String,
        rationale: String,
        dispatches: Vec<DispatchTaskSpec>,
    },
    #[serde(rename = "switch.consult_updated")]
    SwitchConsultUpdated {
        session_id: String,
        message: ChatMessage,
    },
    #[serde(rename = "switch.activity_pill")]
    SwitchActivityPill {
        session_id: String,
        message: ChatMessage,
    },
    #[serde(rename = "switch.hop_limit_paused")]
    SwitchHopLimitPaused {
        session_id: String,
        chain_id: String,
        hops_used: u32,
        max_hops: u32,
        pending_targets: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handoff: Option<(String, i64)>,
    },
    #[serde(rename = "member.status_changed")]
    MemberStatusChanged {
        session_id: String,
        handle: String,
        status: MemberStatus,
        active_model: Option<String>,
        active_effort: Option<String>,
        turn_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chain_id: Option<String>,
    },
    #[serde(rename = "trajectory.event")]
    TrajectoryEvent {
        session_id: String,
        turn_id: String,
        event: TrajectoryEvent,
    },
    #[serde(rename = "trajectory.counters")]
    TrajectoryCounters {
        session_id: String,
        turn_id: String,
        tool_calls: u32,
        file_edits: u32,
        thoughts: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        latest_activity: Option<TrajectoryActivity>,
    },
    #[serde(rename = "git.branch_updated")]
    GitBranchUpdated {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        integration_branch: String,
        ahead_commits: u32,
        diff_stat: DiffStat,
    },
    #[serde(rename = "git.conflict_escalated")]
    GitConflictEscalated {
        session_id: String,
        member_handle: String,
        conflicting_files: Vec<String>,
    },
    #[serde(rename = "permission.requested")]
    PermissionRequested { prompt: PendingPermissionView },
    #[serde(rename = "permission.resolved")]
    PermissionResolved {
        session_id: String,
        request_id: String,
        decision: String,
    },
    #[serde(rename = "quota.updated")]
    QuotaUpdated { snapshot: QuotaSnapshot },
    #[serde(rename = "memory.job_curated")]
    MemoryJobCurated { job: EpisodicJob },
    #[serde(rename = "memory.fact_updated")]
    MemoryFactUpdated { fact: ProjectFact },
    #[serde(rename = "activity.notification")]
    ActivityNotification {
        session_id: String,
        id: String,
        member_handle: String,
        kind: ActivityNotificationKind,
    },
    #[serde(rename = "scheduled_job.notification")]
    ScheduledJobNotification {
        id: String,
        kind: crate::job_schedule::JobEventKind,
        project_id: String,
        job_id: String,
        session_id: Option<String>,
    },
    #[serde(rename = "session.updated")]
    SessionUpdated { session: Session },
    #[serde(rename = "session.base_status")]
    SessionBaseStatus { session_id: String, behind: u32 },
    #[serde(rename = "session.base_update_progress")]
    SessionBaseUpdateProgress {
        session_id: String,
        phase: BaseUpdatePhase,
    },
    #[serde(rename = "sketchboard.plan_updated")]
    SketchboardPlanUpdated {
        session_id: String,
        run: Box<crate::sketchboard_plan::PlanRun>,
    },
    #[serde(rename = "session.deleted")]
    SessionDeleted { session_id: String },
    #[serde(rename = "projects.changed")]
    ProjectsChanged,
    #[serde(rename = "session.roster_changed")]
    SessionRosterChanged { session_id: String },
    #[serde(rename = "context.updated")]
    ContextUpdated {
        session_id: String,
        report: SessionContextReport,
    },
    #[serde(rename = "whiteboard.updated")]
    WhiteboardUpdated {
        project_id: Option<String>,
        session_id: Option<String>,
        board: crate::WhiteboardDetail,
        actor_kind: crate::WhiteboardAuthorKind,
        actor_id: String,
        changed_node_ids: Vec<String>,
        summary: String,
    },
    #[serde(rename = "whiteboard.list_changed")]
    WhiteboardListChanged {
        project_id: Option<String>,
        session_id: Option<String>,
    },
}
