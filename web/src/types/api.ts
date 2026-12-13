export type DarkThemeId = "obsidian" | "tokyo-night" | "catppuccin";
export type ThemeId = "system" | DarkThemeId | "daylight";

export type SkillSource = "builtin" | "local" | "git" | "custom" | "project";

export interface SkillSummary {
  id: string;
  name: string;
  description: string;
  source: SkillSource;
  origin?: string | null;
  enabled: boolean;
  builtin_modified: boolean;
  skill_dir: string;
  skill_md_path: string;
  files: string[];
  updated_at: number;
}

export interface SkillDetail {
  skill: SkillSummary;
  file_path: string;
  content: string;
}

export type IsolationMode = "worktree_per_member" | "shared_cwd";
export type PermissionPolicy = "require_approval" | "approve_for_me" | "full_access" | "unattended";
export type MemberRole = "orchestrator" | "executor" | "both";
export type MemberStatus =
  | "hibernated"
  | "spawning"
  | "idle"
  | "thinking"
  | "running_tool"
  | "consulting"
  | "waiting_permission"
  | "waiting_background"
  | "error";

export type SenderKind = "user" | "member" | "orchestrator" | "system";
export type MessageKind =
  | "text"
  | "dispatch_card"
  | "agent_action"
  | "consult_thread"
  | "activity_pill"
  | "permission_card"
  | "user_question"
  | "merge_notice"
  | "system_notice";

export type TurnStatus = "running" | "completed" | "cancelled" | "failed";
export type TrajectoryEventKind =
  | "thought"
  | "plan"
  | "skill"
  | "tool_call"
  | "diff"
  | "terminal"
  | "error";
export type PromoteMode = "merge" | "squash" | "patch";

export interface ProjectCacheSettings {
  scope: "project" | "isolated" | "global";
  allow_unverified: boolean;
  compiled_outputs: boolean;
}

export interface Project {
  keep_idle_sessions_up_to_date?: boolean;
  use_user_git_identity?: boolean;
  cache_settings?: ProjectCacheSettings;
  in_recents?: boolean;
  id: string;
  name: string;
  root_path: string;
  is_git_repo: boolean;
  created_at: number;
  last_opened_at: number;
  check_command?: string | null;
  cow_seed_dirs?: string[];
  workspace_backend?: WorkspaceBackend;
  kind?: "local" | "ssh";
  ssh_target?: string | null;
  ssh_remote_path?: string | null;
}

export interface SshProjectLocation { ssh_target: string; ssh_remote_path: string }
export interface SshProjectCheck extends SshProjectLocation {
  driver: VfsDriverStatus;
  repository_state?: "missing" | "empty" | "ready";
  repository_message?: string;
}
export interface SshFolderListing {
  current: string;
  parent: string | null;
  entries: { name: string; path: string }[];
  truncated: boolean;
}

export type WorkspaceBackend = "native" | "vfs";
export interface VfsDriverStatus { driver: string; available: boolean; detail: string }

export type GuidanceMode = "queue" | "interrupt";

export interface CreateSessionMember extends AccessScope {
  handle: string;
  adapter_id: string;
  display_name?: string | null;
  role?: MemberRole | null;
  persona_prompt?: string | null;
  active_model?: string | null;
  active_effort?: string | null;
}

export interface CreateSessionRequest {
  title?: string | null;
  orchestrator_member?: string | null;
  confirm_before_dispatch?: boolean | null;
  isolation_mode?: IsolationMode | null;
  permission_policy?: PermissionPolicy | null;
  members?: CreateSessionMember[] | null;
}

export interface PatchSessionRequest {
  auto_handoff_on_rate_limit?: boolean;
  title?: string | null;
  orchestrator_member?: string | null;
  confirm_before_dispatch?: boolean | null;
  max_hops?: number | null;
  permission_policy?: PermissionPolicy | null;
  archived?: boolean | null;
  pinned?: boolean | null;
  guidance_mode?: GuidanceMode | null;
  check_command_override?: string | null;
  workspace_backend_override?: WorkspaceBackend | null;
  active_whiteboard_id?: string | null;
}

export interface Session {
  id: string;
  project_id: string | null;
  title: string;
  base_branch: string | null;
  base_commit_sha: string | null;
  integration_branch: string | null;
  integration_wt_path: string | null;
  isolation_mode: IsolationMode;
  orchestrator_member: string | null;
  confirm_before_dispatch: boolean;
  auto_handoff_on_rate_limit?: boolean;
  max_hops: number;
  permission_policy: PermissionPolicy;
  working_summary: string;
  archived_at?: number | null;
  pinned?: boolean;
  guidance_mode?: GuidanceMode;
  forked_from?: string | null;
  check_command_override?: string | null;
  last_check_status?: GitCheckStatus | null;
  workspace_backend_override?: WorkspaceBackend | null;
  active_whiteboard_id?: string | null;
  side_chat_parent_id?: string | null;
  side_chat_anchor_seq?: number | null;
  created_at: number;
  updated_at: number;
}

export interface GitCheckStatus {
  chain_id?: string;
  commit_sha: string;
  status: "running" | "passed" | "failed";
  summary: string;
  output_excerpt: string;
  last_member: string;
}

export interface AccessScope {
  read_only?: boolean;
  writable_paths?: string[];
  read_only_paths?: string[];
}

export interface SessionMember extends AccessScope {
  session_id: string;
  handle: string;
  adapter_id: string;
  display_name: string;
  role: MemberRole;
  persona_prompt: string;
  worktree_branch: string | null;
  worktree_path: string | null;
  acp_session_id: string | null;
  active_model: string | null;
  active_effort: string | null;
  last_seen_msg_seq: number;
}

export interface PermissionRule {
  id: string;
  session_id: string;
  tool_kind: string;
  pattern: string;
  decision: string;
  created_at: number;
}

export interface ChatMessage {
  seq: number;
  id: string;
  session_id: string;
  chain_id: string;
  parent_msg_id: string | null;
  sender_kind: SenderKind;
  sender_id: string;
  recipients: string[];
  kind: MessageKind;
  content: string;
  turn_id: string | null;
  metadata: Record<string, unknown>;
  created_at: number;
}

export interface QuestionField {
  key: string;
  label: string;
  description?: string | null;
  kind: "text" | "boolean" | "number" | "integer";
  required: boolean;
  choices: { value: string; label: string }[];
  default?: string | number | boolean | null;
  min_length?: number | null;
  max_length?: number | null;
  minimum?: number | null;
  maximum?: number | null;
}

export interface QuestionResponse {
  action: "accept" | "decline" | "cancel";
  content?: Record<string, string | boolean | number>;
}

export interface DiffStat {
  files_changed: number;
  insertions: number;
  deletions: number;
}

export interface TurnTrajectory {
  turn_id: string;
  session_id: string;
  member_handle: string;
  adapter_id: string;
  model: string | null;
  effort: string | null;
  worktree_branch: string | null;
  head_commit_sha: string | null;
  status: TurnStatus;
  summary: string;
  touched_files: string[];
  diff_stat: DiffStat;
  started_at: number;
  finished_at: number | null;
  latest_activity?: TrajectoryActivity | null;
}

export interface TrajectoryActivity {
  kind: TrajectoryEventKind;
  label: string;
  text: string;
}

export interface TrajectoryEvent {
  id: number;
  turn_id: string;
  event_kind: TrajectoryEventKind;
  payload: Record<string, unknown>;
  created_at: number;
}

export interface QuotaWindow {
  id: string;
  label: string;
  remaining_pct: number;
  resets_at: number | null;
  window_mins: number | null;
}

export interface QuotaSnapshot {
  adapter_id: string;
  plan_label: string | null;
  window_5h_remaining_pct: number | null;
  window_5h_resets_at: number | null;
  weekly_remaining_pct: number | null;
  weekly_resets_at: number | null;
  local_5h_tokens_est: number;
  rate_limited_until: number | null;
  exact_probe_opt_in: boolean;
  source:
    | "local_log_estimate"
    | "live_probe"
    | "user_calibrated"
    | "cooldown429"
    | "unavailable";
  windows?: QuotaWindow[];
  credits_label?: string | null;
  shared_profile_usage?: boolean;
  status_note?: string | null;
  updated_at: number;
}

export interface AdapterConfig {
  display_name: string;
  accent_color: string;
  enabled: boolean;
  command: string;
  args: string[];
  quota_provider: string;
  exact_quota_probe_opt_in: boolean;
  profile_dir?: string | null;
  outbound_proxy?: string | null;
  timezone?: string | null;
  locale?: string | null;
  config_file_editable?: boolean;
  characteristics: {
    strengths: string[];
    latency_tier: string;
    context_window_tier: string;
  };
}

export interface HarnessCliVersion {
  wrapper?: { installed: string | null; published: string | null; can_upgrade: boolean; bundled_cli: boolean } | null;
  installed: string | null;
  published: string | null;
  can_upgrade: boolean;
  can_sign_in: boolean;
}

export interface HarnessOperation {
  kind: "sign_in" | "sign_out" | "upgrade" | "upgrade_wrapper";
  status: "running" | "completed" | "failed";
  output: string;
  accepts_input: boolean;
  authorization_url?: string;
}

export interface ConfigOptionChoice {
  value: string;
  label: string;
}

export interface DiscoveredConfigOption {
  id: string;
  category: string | null;
  label: string | null;
  current_value: string | null;
  choices: ConfigOptionChoice[];
}

export interface ModelChoiceDetail {
  value: string;
  label: string;
  description: string;
  is_default: boolean;
  default_effort: string | null;
  supported_efforts: ConfigOptionChoice[];
}

export interface AdapterModelCatalog {
  live_catalog?: boolean;
  default_model_label?: string | null;
  adapter_id: string;
  models: ConfigOptionChoice[];
  model_details?: ModelChoiceDetail[];
  efforts: ConfigOptionChoice[];
  default_context_window: number;
}

export interface StorageSummary {
  total_bytes: number;
  database_bytes: number;
  active_worktrees_bytes: number;
  active_worktrees_count: number;
  standalone_workspaces_bytes: number;
  standalone_count: number;
  archived_sessions_count: number;
  archived_bytes: number;
  cache_and_orphans_bytes: number;
  blob_cache_bytes?: number;
  shared_dependency_cache_bytes?: number;
  shared_dependency_cache_by_tool?: Record<string, number>;
  shared_dependency_cache_max_gib?: number | null;
  recovered_workspace_bytes?: number;
  workspace_recovery_bytes?: number;
  workspace_recovery_bundles?: { id: string; path: string; bytes: number }[];
  reclaimable_cache_bytes?: number;
  retained_cache_bytes?: number;
  accounting_incomplete?: boolean;
  orphan_dirs_count: number;
  data_dir: string;
  workspaces_dir: string;
}

export interface StorageCleanupResult {
  harness_warnings?: string[];
  action: "clear_caches" | "delete_archived";
  removed_sessions: number;
  removed_dirs: number;
  freed_bytes: number;
  cache_freed_bytes?: number;
  remaining_cache_bytes?: number;
  retained_cache_bytes?: number;
}

export interface AdapterModelPref {
  adapter_id: string;
  default_model: string | null;
  default_effort: string | null;
}

export interface GlobalPersona extends AccessScope {
  handle: string;
  adapter_id: string;
  display_name: string;
  persona_prompt: string;
  active_model: string | null;
  active_effort: string | null;
}

export interface ModelSelection {
  model: string | null;
  effort: string | null;
}

export type TaskMode = "build" | "ask" | "review" | "plan";

export interface MessageOptions {
  task_mode?: TaskMode;
  attachments?: Array<ChatImageInput & { filename: string }>;
  client_message_id?: string;
  model?: string | null;
  effort?: string | null;
  recipient_overrides?: Record<string, ModelSelection>;
  images?: ChatImageInput[];
  onUploadProgress?: (percent: number) => void;
}

export interface ChatImageInput {
  mime_type: string;
  data: string;
}

export interface SettingsFile {
  version: number;
  preferences: {
    global_personas: GlobalPersona[];
    adapter_defaults: AdapterModelPref[];
    notifications?: NotificationPreferences;
    background_tasks?: BackgroundTaskSettings;
    quota_preferences: Array<{
      adapter_id: string;
      plan_label: string | null;
      exact_probe_opt_in: boolean;
      manual_5h_pct: number | null;
      manual_weekly_pct: number | null;
    }>;
  };
  theme?: ThemeId;
  harness_configs?: Record<string, { content: string; separate_profile: boolean }>;
}

export interface PreviewPortRange { start: number; end: number }

export interface MemberContextBreakdown {
  handle: string;
  adapter_id: string;
  model: string | null;
  used_tokens: number;
  context_window: number;
  is_exact: boolean;
  prompt_cache_resume?: { last_prompt_at: number; ttl_secs: number };
  system_and_persona_tokens: number;
  meta_harness_tokens?: number;
  memory_and_telemetry_tokens: number;
  chat_history_tokens: number;
  agent_and_tool_tokens: number;
}

export interface SessionContextReport {
  session_id: string;
  members: MemberContextBreakdown[];
}

export interface GitStatus {
  git_available: boolean;
  git_version: string | null;
  git_inconclusive?: boolean;
}

export interface GitHubAgentAccess {
  available: boolean;
  enabled: boolean;
  revocation_pending: boolean;
}

export interface GitHubSettings {
  status: "missing" | "signed_out" | "connected" | "unavailable";
  login: string | null;
  agents: GitHubAgentAccess;
}

export interface GitHubLoginTicket {
  id: string;
  ticket: string;
}

export interface GitHubLoginStatus {
  status: "starting" | "pending" | "connected" | "failed" | "cancelled";
  code: string | null;
}

export interface GitHubRepository {
  full_name: string;
  private: boolean;
}

export interface GitHubRepositoryPage {
  repositories: GitHubRepository[];
  next_page: number | null;
}

export interface AdapterProbeStatus {
  adapter_id: string;
  display_name: string;
  accent_color: string;
  installed: boolean;
  resolved_command: string | null;
  auth_detected: boolean;
  profile_signed_in?: boolean;
  profile_email?: string;
  auth_required?: boolean;
  auth_hint: string;
  strengths: string[];
}

export interface EpisodicJob {
  id: string;
  project_id: string;
  session_id: string | null;
  turn_id: string | null;
  member_handle: string;
  adapter_id: string;
  model: string | null;
  effort: string | null;
  task_brief: string;
  curated_summary: string;
  touched_modules: string[];
  outcome: string;
  curated_by: string;
  pinned: boolean;
  recall_reason?: string;
  created_at: number;
}

export interface ProjectFact {
  id: string;
  project_id: string;
  category: string;
  summary: string;
  author_id: string;
  created_at: number;
  updated_at: number;
}

export interface NotificationPreferences {
  enabled?: boolean;
  approval_requests: boolean;
  turn_completions: boolean;
}

export interface UtilityModelRule { model: string; effort: string; overrides: Record<string, string> }
export interface BackgroundTaskSettings {
  automatic_memory: boolean;
  utility_models: Record<"titles" | "memory_curation" | "routing", UtilityModelRule>;
}

export type ActivityNotificationKind = "approval_required" | "turn_completed" | "turn_failed";

export interface PermissionPromptOption {
  option_id: string;
  label: string;
  kind: string;
}

export interface PendingPermissionView {
  request_id: string;
  session_id: string;
  member_handle: string;
  turn_id: string | null;
  tool_kind: string;
  title: string;
  detail: string;
  suggested_pattern: string | null;
  options: PermissionPromptOption[];
  created_at: number;
}

export interface DispatchTaskSpec extends AccessScope {
  target: string;
  model: string | null;
  effort: string | null;
  task_brief: string;
  mode: string;
}

export interface SessionDiffSummary {
  integration_branch: string;
  ahead_commits: number;
  diff_stat: DiffStat;
}

export interface ChangedFile {
  path: string;
  old_path: string | null;
  status: string;
  additions: number;
  deletions: number;
  binary: boolean;
}

export interface FileDiff {
  path: string;
  old_path: string | null;
  binary: boolean;
  truncated: boolean;
  original_content: string | null;
  modified_content: string | null;
  unified_diff: string;
}

export interface ReviewRevision { base: string; head: string }

export interface SessionReview {
  state: "working" | "checking" | "unverified" | "failed" | "ready" | "reviewed" | "applied";
  revision: ReviewRevision | null;
  check_configured: boolean;
  changed_since_review: boolean;
}

export interface SessionDiffReport extends SessionDiffSummary {
  files?: ChangedFile[];
  base_branch: string;
  base_commit_sha: string;
  project_checkout: { branch: string | null; head_sha: string | null; blocked_reason: string | null } | null;
  unified_diff: string;
  truncated: boolean;
  review?: SessionReview | null;
}

export interface FsEntry {
  name: string;
  path: string;
  is_dir: boolean;
  is_git_repo: boolean;
}

export interface SessionActivity {
  session_id: string;
  project_id: string | null;
  active_turn_count: number;
  pending_permission_count: number;
  pending_question_count: number;
  hop_paused: boolean;
  latest_msg_seq: number;
  seen_msg_seq?: number;
}

export type WsEvent =
  | ({ type: "session.activity_updated" } & SessionActivity)
  | { type: "chat.message_created"; message: ChatMessage }
  | {
      type: "chat.message_delta";
      session_id: string;
      message_id: string;
      turn_id: string;
      member_handle: string;
      delta: string;
      revision?: number;
      replace?: boolean;
    }
  | { type: "chat.message_completed"; message: ChatMessage }
  | {
      type: "switch.dispatch_decided";
      session_id: string;
      dispatch_id: string;
      message_id: string;
      status: string;
      rationale: string;
      dispatches: DispatchTaskSpec[];
    }
  | { type: "switch.consult_updated"; session_id: string; message: ChatMessage }
  | { type: "switch.activity_pill"; session_id: string; message: ChatMessage }
  | {
      type: "switch.hop_limit_paused";
      session_id: string;
      chain_id: string;
      hops_used: number;
      max_hops: number;
      handoff?: [string, number] | null;
      pending_targets: string[];
    }
  | {
      type: "member.status_changed";
      chain_id?: string;
      session_id: string;
      handle: string;
      status: MemberStatus;
      active_model: string | null;
      active_effort: string | null;
      turn_id: string | null;
    }
  | {
      type: "trajectory.event";
      session_id: string;
      turn_id: string;
      event: TrajectoryEvent;
    }
  | {
      type: "trajectory.counters";
      session_id: string;
      turn_id: string;
      tool_calls: number;
      file_edits: number;
      thoughts: number;
      latest_activity?: TrajectoryActivity | null;
    }
  | {
      type: "git.branch_updated";
      session_id: string;
      integration_branch: string;
      ahead_commits: number;
      diff_stat: DiffStat;
    }
  | ({ type: "git.check_updated"; session_id: string } & GitCheckStatus)
  | {
      type: "git.conflict_escalated";
      session_id: string;
      member_handle: string;
      conflicting_files: string[];
    }
  | { type: "permission.requested"; prompt: PendingPermissionView }
  | {
      type: "permission.resolved";
      session_id: string;
      request_id: string;
      decision: string;
    }
  | { type: "quota.updated"; snapshot: QuotaSnapshot }
  | { type: "memory.job_curated"; job: EpisodicJob }
  | { type: "memory.fact_updated"; fact: ProjectFact }
  | { type: "scheduled_job.notification"; id: string; job_id: string; project_id: string; session_id: string | null; kind: JobPushEvent }
  | { type: "activity.notification"; id: string; session_id: string; member_handle: string; kind: ActivityNotificationKind }
  | { type: "session.updated"; session: Session }
  | { type: "session.base_update_progress"; session_id: string; phase: BaseUpdatePhase }
  | { type: "session.base_status"; session_id: string; behind: number }
  | { type: "sketchboard.plan_updated"; session_id: string; run: SketchboardPlanRun }
  | { type: "session.deleted"; session_id: string }
  | { type: "projects.changed" }
  | { type: "session.roster_changed"; session_id: string }
  | { type: "context.updated"; session_id: string; report: SessionContextReport }
  | {
      type: "whiteboard.updated";
      project_id: string | null;
      session_id: string | null;
      board: WhiteboardDetail;
      actor_kind: WhiteboardAuthorKind;
      actor_id: string;
      changed_node_ids: string[];
      summary: string;
    }
  | {
      type: "whiteboard.list_changed";
      project_id: string | null;
      session_id: string | null;
    };

export type WhiteboardNodeKind = "note" | "checklist" | "code_ref" | "mermaid" | "group";
export type WhiteboardCardStatus = "draft" | "agreed" | "blocked" | "done";
export type WhiteboardEdgeDirection = "directed" | "bidirectional" | "undirected";
export type WhiteboardAuthorKind = "user" | "agent";

export interface WhiteboardPlacementHint {
  group_id?: string | null;
  relative_to?: string | null;
  position?: string | null;
}

export interface WhiteboardChecklistItem {
  id: string;
  text: string;
  done: boolean;
  assignee?: string | null;
}

export interface WhiteboardChecklistItemInput {
  id?: string;
  text: string;
  done?: boolean;
  assignee?: string | null;
}

export interface WhiteboardAnnotation {
  id: string;
  author_kind: WhiteboardAuthorKind;
  author_id: string;
  text: string;
  created_at: number;
}

export interface WhiteboardCodeRef {
  path: string;
  start_line?: number | null;
  end_line?: number | null;
  symbol?: string | null;
  turn_id?: string | null;
  session_id?: string | null;
}

export interface WhiteboardNode {
  id: string;
  kind: WhiteboardNodeKind;
  size_locked?: boolean;
  title: string;
  body: string;
  status?: WhiteboardCardStatus | null;
  color?: string | null;
  group_id?: string | null;
  checklist?: WhiteboardChecklistItem[];
  code_ref?: WhiteboardCodeRef | null;
  annotations?: WhiteboardAnnotation[];
  x: number;
  y: number;
  w: number;
  h: number;
  author_kind: WhiteboardAuthorKind;
  author_id: string;
  locked: boolean;
  created_at: number;
  updated_at: number;
}

export interface WhiteboardEdge {
  id: string;
  from_node_id: string;
  to_node_id: string;
  label: string;
  direction: WhiteboardEdgeDirection;
  author_kind: WhiteboardAuthorKind;
  author_id: string;
  created_at: number;
  updated_at: number;
}

export interface WhiteboardDocument {
  nodes: WhiteboardNode[];
  edges: WhiteboardEdge[];
}

export interface WhiteboardSummary {
  id: string;
  project_id?: string | null;
  session_id?: string | null;
  title: string;
  description: string;
  is_default: boolean;
  revision: number;
  node_count: number;
  group_count: number;
  edge_count: number;
  archived_at?: number | null;
  created_by: string;
  updated_by: string;
  created_at: number;
  updated_at: number;
}

export interface WhiteboardDetail extends WhiteboardSummary {
  document: WhiteboardDocument;
}

export interface WhiteboardRevisionEntry {
  id: number;
  board_id: string;
  revision: number;
  actor_kind: WhiteboardAuthorKind;
  actor_id: string;
  summary: string;
  changed_node_ids: string[];
  created_at: number;
}

export type WhiteboardMutationOp =
  | {
      op: "add_node";
      id?: string;
      kind: WhiteboardNodeKind;
      title: string;
      body?: string;
      status?: WhiteboardCardStatus;
      color?: string;
      group_id?: string;
      checklist?: WhiteboardChecklistItemInput[];
      code_ref?: WhiteboardCodeRef;
      x?: number;
      y?: number;
      w?: number;
      h?: number;
      locked?: boolean;
      placement?: WhiteboardPlacementHint;
    }
  | {
      op: "update_node";
      id: string;
      title?: string;
      body?: string;
      status?: WhiteboardCardStatus | null;
      color?: string | null;
      group_id?: string | null;
      checklist?: WhiteboardChecklistItemInput[];
      code_ref?: WhiteboardCodeRef | null;
      x?: number;
      y?: number;
      w?: number;
      h?: number;
      locked?: boolean;
    }
  | { op: "delete_node"; id: string }
  | { op: "fit_node"; id: string }
  | { op: "add_annotation"; node_id: string; text: string }
  | {
      op: "add_edge";
      id?: string;
      from_node_id: string;
      to_node_id: string;
      label?: string;
      direction?: WhiteboardEdgeDirection;
    }
  | { op: "update_edge"; id: string; label?: string; direction?: WhiteboardEdgeDirection }
  | { op: "delete_edge"; id: string }
  | { op: "auto_arrange"; group_id?: string };
export interface AppUpdateCheck {
  status: "unsupported" | "no_release" | "current" | "missing_asset" | "available";
  latest_version: string | null;
  release_url: string;
}
export type NativeProfile = "default" | "separate";

export interface NativeSessionCandidate {
  native_id: string;
  adapter_id: string;
  profile: NativeProfile;
  title: string;
  cwd: string | null;
  updated_at: number;
  message_count: number;
  step_count: number;
  already_managed: boolean;
  matched_project: Project | null;
  new_project_root: string | null;
}

export interface NativeImportPreview {
  native_fork_available: boolean;
  messages: { sender: "user" | "member"; content: string; created_at: number }[];
}

export type NativeImportTarget = { kind: "auto" | "quick" } | { kind: "project"; project_id: string };

export type ScheduledJobTarget = { kind: "orchestrator" }
  | { kind: "memory_tidy" }
  | { kind: "adapter"; adapter_id: string }
  | { kind: "persona"; handle: string }
  | { kind: "follow_up"; session_id: string; handle: string; adapter_id: string; access?: AccessScope[]; remaining_hops?: number };

export type JobFrequency = "once" | "hourly" | "daily" | "weekdays" | "weekly" | "monthly";
export type JobWeekday = "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun";

export interface ScheduleDescriptor {
  frequency: JobFrequency;
  time: string;
  run_at?: string;
  days?: JobWeekday[];
  day_of_month?: number | "last";
  time_zone: string;
}

export interface JobSchedule {
  cron: string;
  time_zone: string;
  catch_up_minutes: number;
  descriptor?: ScheduleDescriptor | null;
}

export interface InterruptedGitStage {
  recovery_branch: string;
  turn_id: string;
  base: string;
  head: string;
  index_changed: boolean;
  can_apply: boolean;
  commits: string;
  changes?: string;
  readable?: boolean;
  error?: string | null;
  member: string | null;
  started_at: number | null;
  message?: { id: string; seq: number } | null;
}

export type BaseUpdatePhase = { step: "integration" } | { step: "agents"; total: number } | { step: "done" };
export interface SessionBaseStatus {
  session_id: string;
  base_branch: string;
  baseline_sha: string;
  base_head_sha: string;
  behind: number;
  ahead: number;
  can_fast_forward: boolean;
  commit_subjects: string[];
  blocked_reason: string | null;
}

export interface HarnessConversation {
  id: string;
  title: string;
  kind: "active" | "archived" | "orphan" | "ephemeral" | "external";
  session_id: string | null;
  chat_title: string | null;
  updated_at: number | null;
  size: number | null;
  error: string | null;
}

export interface HarnessConversationPage {
  conversations: HarnessConversation[];
  counts: Partial<Record<HarnessConversation["kind"], number>>;
  total_size: number;
  next_cursor: string | null;
  can_archive: boolean;
  default_profile: boolean;
  listing_error: string | null;
  retention: { one_off: boolean; orphaned?: boolean };
}

export interface SchedulePreview {
  cron: string;
  description: string;
  next_runs: string[];
  descriptor: ScheduleDescriptor | null;
}

export interface ScheduledJobSettings {
  title: string;
  instruction: string;
  schedule: JobSchedule;
  enabled: boolean;
  target: ScheduledJobTarget;
  approval_timeout_minutes: number;
  max_run_minutes: number;
  quota_reserve_percent?: Record<string, number>;
  fetch_and_fast_forward: boolean;
  draft_pull_request?: boolean;
}

export interface ScheduledJob {
  id: string;
  project_id: string;
  settings: ScheduledJobSettings;
  next_at: string;
  preview?: SchedulePreview | null;
  last_run?: ScheduledJobRun | null;
  updated_at?: number;
  problem?: string;
}

export interface ScheduledJobRun {
  id: string;
  job_id: string;
  session_id: string | null;
  scheduled_at: string;
  started_at: string | null;
  status: "queued" | "waiting_for_quota" | "running" | "needs_review" | "completed" | "failed" | "timed_out" | "cancelled" | "skipped";
  detail: string | null;
  finished_at?: string | null;
}

export type JobPushEvent = "needs_review" | "needs_approval" | "failed" | "skipped";

export interface ChatPushPreferences {
  blockers: boolean;
  failures: boolean;
  reviews: boolean;
  replies: boolean;
  quiet_hours: { start: number; end: number; time_zone: string } | null;
}

export type JobPushNotice = {
  kind: JobPushEvent;
  job_id: string;
  project_id: string;
  session_id: string | null;
  permission_request_id: string | null;
};

export interface PushNoticeTarget {
  kind: "blocker" | "ready" | "reply" | JobPushEvent;
  session_id: string | null;
  project_id: string | null;
  parent_id?: string | null;
  title?: string;
  message: { id: string; seq: number } | null;
  request_id?: string | null;
  diff?: boolean;
  snoozable?: boolean;
}
export interface SketchboardPlanPreview {
  board_id: string;
  revision: number;
  group_id: string | null;
  hop_budget: number;
  tasks: { card_id: string; title: string; dependencies: string[]; estimated_input_tokens: number }[];
}

export type SketchboardPlanSelection =
  | { kind: "group"; group_id: string }
  | { kind: "cards"; card_ids: string[] };

export type SketchboardPlanControl =
  | { action: "cancel" | "resume" | "fix" }
  | { action: "retry"; card_id: string; assignee?: string }
  | { action: "skip"; card_id: string };

export interface SketchboardPlanTask {
  card_id: string;
  title: string;
  dependencies: string[];
  estimated_input_tokens: number;
  status: "pending" | "running" | "done" | "failed" | "interrupted" | "blocked" | "skipped";
  assignee: string | null;
  turn_id: string | null;
  outcome: string | null;
}

export interface SketchboardPlanRun {
  id: string;
  session_id: string;
  board_id: string;
  group_id: string | null;
  status: "running" | "paused" | "cancelled" | "completed";
  budget: number;
  tasks: SketchboardPlanTask[];
  workflow?: WorkflowSnapshot;
}

export type TurnRecoveryState = "paused" | "waiting" | "confirm" | "expired" | "handing_off" | "handed_off" | "resumed" | "stopped";

export interface TurnRecovery {
  state: TurnRecoveryState;
  adapter: string;
  sign_in: boolean;
  reset_at: number | null;
  expires_at: number | null;
  remaining_steps: string[];
  evidence: string[];
  revision: string | null;
  recipient: string | null;
  automatic_transfer?: boolean;
  outcome: string | null;
}

export interface TurnRecoveryCandidate {
  target: string;
  adapter: string;
  quota: number;
  preview: string;
  revision: string;
  read_only: boolean;
  task_scope: AccessScope;
  inherited_scope: AccessScope[];
  member_scope: AccessScope;
  context: string;
}

export type TurnRecoveryAction =
  | { action: "wait"; resume_when_available: boolean; hours?: number }
  | { action: "hand_off"; target: string; preview: string }
  | { action: "resume" | "stop" };


export interface TaskGuidance {
  id: string;
  revision: number;
  scope: "chat" | "project";
  topic: string;
  text: string;
  required: boolean;
}

export type WorkflowTemplate = "implement_review_test" | "investigate_explain";
export type WorkflowRole = "implement" | "review" | "test" | "investigate" | "explain";
export interface WorkflowStep {
  role: WorkflowRole;
  instruction: string;
  assignee: string | null;
  optional: boolean;
}
export interface StartWorkflow {
  template: WorkflowTemplate;
  task: string;
  steps: WorkflowStep[];
  check_command: string | null;
}
export interface WorkflowSnapshot extends StartWorkflow {
  reviewers_shared_quota: boolean;
  reviewed_head: string | null;
  checked_head: string | null;
  requested_fixes: string | null;
}
export interface WorkflowPromotion {
  id: string;
  head: string | null;
  issues: string[];
}

export interface SavedVersion {
  sha: string;
  subject: string;
  committed_at: number;
  name: string | null;
  task: string | null;
  can_undo: boolean;
  current: boolean;
}

export interface UndoVersionPreview {
  expected_head: string;
  unified_diff: string;
}
