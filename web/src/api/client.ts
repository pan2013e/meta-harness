import type {
  NativeImportPreview,
  NativeImportTarget,
  NativeProfile,
  NativeSessionCandidate,
  WorkspaceBackend,
  VfsDriverStatus,
  AccessScope,
  AppUpdateCheck,
  AdapterConfig,
  AdapterModelCatalog,
  BackgroundTaskSettings,
  AdapterModelPref,
  AdapterProbeStatus,
  ChatMessage,
  CreateSessionRequest,
  DiscoveredConfigOption,
  EpisodicJob,
  FsEntry,
  GitHubAgentAccess,
  GitHubLoginStatus,
  GitHubLoginTicket,
  GitHubRepositoryPage,
  GitHubSettings,
  GitStatus,
  GlobalPersona,
  HarnessCliVersion,
  HarnessOperation,
  MemberRole,
  MemberStatus,
  MessageOptions,
  NotificationPreferences,
  PatchSessionRequest,
  PendingPermissionView,
  PermissionRule,
  Project,
  QuestionResponse,
  ProjectFact,
  PromoteMode,
  QuotaSnapshot,
  QuotaWindow,
  Session,
  SessionContextReport,
  FileDiff,
  SessionDiffReport,
  SessionDiffSummary,
  SessionActivity,
  SessionMember,
  SettingsFile,
  SkillDetail,
  SkillSummary,
  PreviewPortRange,
  StorageCleanupResult,
  StorageSummary,
  SshProjectCheck,
  SshProjectLocation,
  SshFolderListing,
  TrajectoryEvent,
  TurnTrajectory,
  WhiteboardDetail,
  WhiteboardMutationOp,
  WhiteboardRevisionEntry,
  WhiteboardSummary,
  WsEvent,
} from "../types/api";

export class ApiError extends Error {
  constructor(message: string, readonly status: number, readonly retryAfter: number = 0,
    readonly currentEtag?: string) { super(message); }
}

export interface AdapterListing {
  adapters: Record<string, AdapterConfig>;
  catalogs?: Record<string, AdapterModelCatalog>;
  probes?: AdapterProbeStatus[] | null;
  defaults?: Record<string, AdapterModelPref>;
  global_personas?: GlobalPersona[];
  saved_profiles?: string[];
}

export interface WorkspaceFileEntry {
  name: string;
  path: string;
  kind: "file" | "dir";
  size: number;
  modified_ms: number | null;
  git_status?: "M" | "A" | "D" | "?";
}

export interface MessageSearchResult {
  session_id: string;
  project_id: string | null;
  session_title: string;
  message_id: string;
  seq: number;
  sender_id: string;
  sender_kind: ChatMessage["sender_kind"];
  snippet: string;
  created_at: number;
  side_chat_parent_id: string | null;
}

export interface ChatSnapshot {
  session: Session;
  members: SessionMember[];
  messages?: ChatMessage[];
  permission_rules: PermissionRule[];
  statuses: Record<string, [MemberStatus, string | null]>;
  live_turn_chains?: Record<string, string>;
  sketchboard_plan?: import("../types/api").SketchboardPlanRun | null;
  pending_permissions: PendingPermissionView[];
  hop_paused?: { chain_id: string; hops_used: number; max_hops: number; handoff?: [string, number] | null; pending_targets: string[] } | null;
  discovered_options?: Record<string, DiscoveredConfigOption[]>;
  context?: SessionContextReport | null;
}

interface InboxMessageTarget { id: string; seq: number }

export interface InboxRequest {
  id: string;
  kind: "question" | "permission" | "dispatch" | "handoff";
  title: string;
  actor: string | null;
  created_at: number;
  message: InboxMessageTarget | null;
  read: boolean;
  snoozed_until: number | null;
}

export interface InboxChat {
  session_id: string;
  title: string;
  project_id: string | null;
  project_name: string;
  parent: [string, string] | null;
  requests: InboxRequest[];
  active: boolean;
  failed_check: boolean;
  recovery: InboxMessageTarget | null;
  turn_recovery?: InboxMessageTarget | null;
  result_at: number | null;
  review?: import("../types/api").SessionReview;
}

export interface InboxSnapshot {
  chats: InboxChat[];
  unavailable_projects: { id: string; name: string }[];
}

export interface InboxRecap {
  since: number;
  through: number;
  before: number | null;
  older_before: number | null;
  requests: InboxRequest[];
  entries: { kind: "failure" | "git" | "result"; actor: string; excerpt: string; message: InboxMessageTarget; files: string[] }[];
  check: Session["last_check_status"];
  review: import("../types/api").SessionReview | null;
  shared_files: boolean;
}

export interface TrajectoryPage {
  trajectory: TurnTrajectory;
  events: TrajectoryEvent[];
  resolved_questions?: ChatMessage[];
  has_more?: boolean;
  oldest_id?: number | null;
  total_events?: number | null;
}

export interface WorkspaceBootstrap extends Partial<GitStatus> {
  activity_summary?: SessionActivity[];
  projects: Project[];
  project_id: string | null;
  sessions: Session[];
  chat: ChatSnapshot | null;
  adapters: AdapterListing;
  probes: AdapterProbeStatus[];
}

export interface GitSkillUpdate {
  available: boolean;
  installed_hash: string;
  upstream_hash: string;
  local_changes: boolean;
}

export interface HarnessConfigDocument { path: string; content: string; revision: string }

async function apiRequest(path: string, init?: RequestInit): Promise<Response> {
  const headers = new Headers(init?.headers);
  if (!headers.has("Content-Type") && init?.body) {
    headers.set("Content-Type", "application/json");
  }
  const resp = await fetch(path, {
    ...init,
    headers,
    credentials: "same-origin",
  });
  if (!resp.ok) {
    let msg = `${resp.status} ${resp.statusText}`;
    let currentEtag: string | undefined;
    try {
      const errBody = (await resp.json()) as { error?: string; current_etag?: string };
      if (errBody.error) msg = errBody.error;
      if (typeof errBody.current_etag === "string") currentEtag = errBody.current_etag;
    } catch {
      // ignore non-json errors
    }
    throw new ApiError(msg, resp.status, Number(resp.headers.get("Retry-After")) || 0, currentEtag);
  }
  return resp;
}

async function apiFetch<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await apiRequest(path, init);
  return (await response.json()) as T;
}

function postWithUploadProgress<T>(
  path: string, body: string | Blob, onProgress: (percent: number) => void, tooLarge: string,
): Promise<T> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("POST", path);
    xhr.responseType = "json";
    xhr.setRequestHeader("Content-Type", typeof body === "string" ? "application/json" : "application/octet-stream");
    xhr.upload.onprogress = (event) => {
      if (event.lengthComputable && event.total) onProgress(Math.floor(event.loaded * 100 / event.total));
    };
    xhr.upload.onload = () => onProgress(100);
    xhr.onerror = () => reject(new ApiError("The upload connection failed.", 0));
    xhr.onload = () => {
      if (xhr.status >= 200 && xhr.status < 300 && xhr.response) {
        resolve(xhr.response as T);
      } else {
        const response = xhr.response as { error?: string } | null;
        reject(new ApiError(response?.error ?? (xhr.status === 413 ? tooLarge : "Could not complete the upload."), xhr.status));
      }
    };
    xhr.send(body);
  });
}

function encodeFilePath(relPath: string): string {
  return relPath
    .replace(/\\/g, "/")
    .replace(/^\/+/, "")
    .split("/")
    .filter(Boolean)
    .map(encodeURIComponent)
    .join("/");
}

export function sessionFileUrl(sessionId: string, relPath: string): string {
  return `/api/sessions/${encodeURIComponent(sessionId)}/files/${encodeFilePath(relPath)}`;
}

export function projectFileUrl(projectId: string, relPath: string): string {
  return `/api/projects/${encodeURIComponent(projectId)}/files/${encodeFilePath(relPath)}`;
}

export function messageAttachmentUrl(sessionId: string, messageId: string, attachmentId: string) {
  return `/api/sessions/${encodeURIComponent(sessionId)}/messages/${encodeURIComponent(messageId)}/attachments/${encodeURIComponent(attachmentId)}`;
}

export function messageImageUrl(sessionId: string, messageId: string, index: number): string {
  return `/api/sessions/${encodeURIComponent(sessionId)}/messages/${encodeURIComponent(messageId)}/images/${index}`;
}

export function sessionPreviewUrl(sessionId: string, grant: string, relPath: string): string {
  return `/preview/${encodeURIComponent(sessionId)}/${encodeURIComponent(grant)}/${encodeFilePath(relPath)}`;
}

export function portPreviewOpenUrl(sessionId: string, port: number, path: string): string {
  return `/api/sessions/${encodeURIComponent(sessionId)}/ports/${port}/open?${new URLSearchParams({ path })}`;
}

export type PortPreviewProvenance =
  | { owner: "managed"; member: string | null; checkout: string; commit: string | null; dirty: boolean | null; differs_from_integration: boolean }
  | { owner: "outside"; member: string | null; checkout: string; commit: string | null }
  | { owner: "unknown" };

export type PortPreviewOpenResult =
  | { status: "ready"; src: string; expires_at: number; provenance?: PortPreviewProvenance }
  | { status: "stopped" | "disabled" | "inactive" | "invalid" };

export function loadPortPreview(sessionId: string, port: number, path: string, signal: AbortSignal) {
  return apiFetch<PortPreviewOpenResult>(`${portPreviewOpenUrl(sessionId, port, path)}&embedded=true`, { signal });
}

export type TerminalTarget = { projectCheckout: true } | { member: string };

export function ptyWsUrl(
  sessionId: string,
  cols: number,
  rows: number,
  target?: TerminalTarget | null,
  resume?: { terminal: string; after: number },
): string {
  const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
  const params = new URLSearchParams({
    cols: String(cols),
    rows: String(rows),
    resumable: "true",
  });
  if (target && "member" in target) {
    params.set("target", target.member);
  } else if (target) {
    params.set("project_checkout", "true");
  }
  if (resume) {
    params.set("terminal", resume.terminal);
    params.set("after", String(resume.after));
  }
  return `${proto}//${window.location.host}/api/sessions/${encodeURIComponent(
    sessionId
  )}/pty?${params.toString()}`;
}

export function closePty(sessionId: string, terminal: string): Promise<Response> {
  const path = `/api/sessions/${encodeURIComponent(sessionId)}/pty?terminal=${encodeURIComponent(terminal)}`;
  return fetch(path, { method: "DELETE", credentials: "same-origin", keepalive: true });
}

export interface OutboundProxyStatus {
  host: string | null;
  checked_at: number | null;
  proxy_not_used: boolean;
  fail_closed?: boolean;
  proxy_unreachable?: boolean;
  detected_time_zone?: string | null;
  desktop_override: boolean;
  generation: number;
}

export interface ServiceLatencyReport {
  measured_at: number;
  generation: number;
  measurements: {
    service: "chatgpt" | "gemini" | "claude";
    ttfb_ms: number | null;
    http_status: number | null;
    timed_out: boolean;
  }[];
}

export function passkeyOrigin() {
  const { protocol, hostname } = window.location;
  return protocol === "https:" && hostname !== "localhost" && !/^[\d.]+$/.test(hostname) && !hostname.includes(":");
}

export function supportsPasskeys() {
  return passkeyOrigin() && window.isSecureContext && typeof PublicKeyCredential !== "undefined" &&
    typeof PublicKeyCredential.parseRequestOptionsFromJSON === "function" &&
    typeof PublicKeyCredential.parseCreationOptionsFromJSON === "function" &&
    typeof PublicKeyCredential.prototype.toJSON === "function";
}

export interface PasskeySummary {
  id: string;
  label: string | null;
  created_at: number | null;
  last_used_at: number | null;
}

export interface DeviceOptions {
  remember: boolean;
  time_zone?: string;
  approximate_location?: [number, number];
  ipad?: boolean;
}

export interface DeviceLogin {
  id: string; current: boolean; remembered: boolean; browser: string; os: string;
  location: string | null; created_at: number; last_seen_at: number; expires_at: number;
}

async function passkeyProof(startPath: string) {
  const { id, options } = await apiFetch<{ id: string; options: { publicKey: PublicKeyCredentialRequestOptionsJSON } }>(
    startPath, { method: "POST" });
  const credential = await navigator.credentials.get({
    publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(options.publicKey),
  });
  if (!(credential instanceof PublicKeyCredential)) throw new Error("Passkey verification was cancelled.");
  return { id, credential: credential.toJSON() };
}

export interface PackageStatus {
  packages: Array<{ name: string; executable: string; installed: boolean }>;
  installing: string | null;
  error: string | null;
}

function versionsPath(sessionId: string, sha?: string) {
  const base = `/api/sessions/${encodeURIComponent(sessionId)}/versions`;
  return sha ? `${base}/${encodeURIComponent(sha)}` : base;
}

export const api = {
  inbox: (signal?: AbortSignal, details = false) => apiFetch<InboxSnapshot>(details ? "/api/inbox?details=true" : "/api/inbox", { signal }),
  inboxRecap: (session: string, query: { since?: number; before?: number }, signal?: AbortSignal) => {
    const params = new URLSearchParams();
    if (query.since != null) params.set("since", String(query.since));
    if (query.before != null) params.set("before", String(query.before));
    return apiFetch<InboxRecap>(`/api/inbox/${encodeURIComponent(session)}/recap?${params}`, { signal });
  },
  markInboxSeen: (session: string, through: number) => apiFetch<{ seen: number }>(
    `/api/inbox/${encodeURIComponent(session)}/seen`, { method: "PUT", body: JSON.stringify({ through }) }),
  markInboxReviewed: (session: string, revision: import("../types/api").ReviewRevision) => apiFetch<import("../types/api").SessionReview>(
    `/api/inbox/${encodeURIComponent(session)}/review`, { method: "PUT", body: JSON.stringify(revision) }),
  dismissInboxFollowUp: (session: string, key: string) => apiFetch<{ dismissed: boolean }>(
    `/api/inbox/${encodeURIComponent(session)}/dismiss`, { method: "POST", body: JSON.stringify({ key }) }),
  summarizeInboxRecap: (session: string, member: string, since: number, through: number, before: number | null) => apiFetch<{ session: Session }>(
    `/api/inbox/${encodeURIComponent(session)}/summarize`, { method: "POST", body: JSON.stringify({ member, since, through, before }) }),
  markInbox: (session: string, request: string, mark: { kind: "read" | "clear_snooze" } | { kind: "snooze"; minutes: number }) =>
    apiFetch<{ updated: boolean; hop: ChatSnapshot["hop_paused"] }>(`/api/inbox/${encodeURIComponent(session)}/${encodeURIComponent(request)}`, {
      method: "PATCH", body: JSON.stringify(mark),
    }),
  sendJobPushTest: () => apiFetch<{ sent: boolean }>("/api/job-push/test", { method: "POST" }),
  jobPushStatus: (signal?: AbortSignal) =>
    apiFetch<{ public_key: string; events: import("../types/api").JobPushEvent[] | null; added_at?: number | null; any_devices?: boolean; chat: import("../types/api").ChatPushPreferences | null }>("/api/job-push", { signal }),
  saveJobPush: (subscription: PushSubscriptionJSON, events: import("../types/api").JobPushEvent[], chat?: import("../types/api").ChatPushPreferences) =>
    apiFetch<{ enabled: boolean; added_at?: number | null }>("/api/job-push", { method: "PUT", body: JSON.stringify({ subscription, events, chat }) }),
  removeJobPush: () => apiRequest("/api/job-push", { method: "DELETE" }),
  saveChatPush: (chat: import("../types/api").ChatPushPreferences | null) =>
    apiFetch<{ chat: import("../types/api").ChatPushPreferences | null }>("/api/chat-push/settings", { method: "PATCH", body: JSON.stringify({ chat }) }),
  openChatPush: (id: string, signal?: AbortSignal) =>
    apiFetch<import("../types/api").PushNoticeTarget>(`/api/chat-push/notices/${encodeURIComponent(id)}`, { signal }),
  snoozeChatPush: (id: string) => apiFetch<{ snoozed: boolean }>(`/api/chat-push/notices/${encodeURIComponent(id)}/snooze`, { method: "POST" }),
  openJobPush: (notice: import("../types/api").JobPushNotice, signal?: AbortSignal) =>
    apiFetch<import("../types/api").PushNoticeTarget>("/api/job-push/open", { method: "POST", body: JSON.stringify(notice), signal }),
  snoozeJobPush: (notice: import("../types/api").JobPushNotice) =>
    apiFetch<{ snoozed: boolean }>("/api/job-push/snooze", { method: "POST", body: JSON.stringify(notice) }),

  suggestedProjectFacts: (project: string, signal?: AbortSignal) =>
    apiFetch<ProjectFact[]>(`/api/projects/${encodeURIComponent(project)}/memory/suggestions`, { signal }),
  decideProjectFact: (project: string, suggestion: string, accept: boolean, summary?: string) =>
    apiRequest(`/api/projects/${encodeURIComponent(project)}/memory/suggestions/${encodeURIComponent(suggestion)}`, {
      method: "POST", body: JSON.stringify({ accept, summary }),
    }),
  harnessConversationSummary: (adapter: string, signal?: AbortSignal) =>
    apiFetch<{ count: number; cleanable: number }>(`/api/adapters/${encodeURIComponent(adapter)}/conversations/summary`, { signal }),
  harnessConversations: (adapter: string, showExternal = false, cursor?: string, signal?: AbortSignal) => {
    const query = new URLSearchParams({ show_external: String(showExternal) });
    if (cursor) query.set("cursor", cursor);
    return apiFetch<import("../types/api").HarnessConversationPage>(`/api/adapters/${encodeURIComponent(adapter)}/conversations?${query}`, { signal });
  },
  manageHarnessConversations: (adapter: string, action: "archive" | "delete", ids: string[]) =>
    apiFetch<{ results: { id: string; status: "done" | "queued" | "busy" | "protected" }[] }>(
      `/api/adapters/${encodeURIComponent(adapter)}/conversations/actions`, { method: "POST", body: JSON.stringify({ action, ids }) },
    ),
  saveHarnessConversationRetention: (adapter: string, retention: import("../types/api").HarnessConversationPage["retention"]) =>
    apiFetch<import("../types/api").HarnessConversationPage["retention"]>(
      `/api/adapters/${encodeURIComponent(adapter)}/conversations/retention`, { method: "PUT", body: JSON.stringify(retention) },
    ),
  checkpointWorkspace: (session: string, notice: string) =>
    apiFetch<ChatMessage>(`/api/sessions/${encodeURIComponent(session)}/checkpoint/${encodeURIComponent(notice)}`, { method: "POST" }),
  interruptedGit: (session: string, signal?: AbortSignal) =>
    apiFetch<import("../types/api").InterruptedGitStage[]>(`/api/sessions/${session}/interrupted-git`, { signal }),
  recoverInterruptedGit: (session: string, turn: string, action: "apply" | "save_branch" | "discard" | "apply_recovered" | "leave_recovered") =>
    apiFetch<{ branch?: string; message?: ChatMessage }>(`/api/sessions/${session}/interrupted-git/${encodeURIComponent(turn)}`,
      { method: "POST", body: JSON.stringify(action) }),
  sessionBaseStatus: (session: string, signal?: AbortSignal) =>
    apiFetch<import("../types/api").SessionBaseStatus>(`/api/sessions/${encodeURIComponent(session)}/base-status`, { signal }),
  updateSessionFromBase: (session: string, expectedBaseHead: string) =>
    apiFetch<import("../types/api").SessionBaseStatus>(`/api/sessions/${encodeURIComponent(session)}/update-from-base`, {
      method: "POST", body: JSON.stringify({ expected_base_head: expectedBaseHead }),
    }),
  decideJobAction: (session: string, action: string, approve: boolean) =>
    apiFetch<ChatMessage>(
      `/api/sessions/${encodeURIComponent(session)}/job-actions/${encodeURIComponent(action)}/decision`, {
        method: "POST", body: JSON.stringify({ approve }),
      },
    ),
  previewJobSchedule: (schedule: import("../types/api").JobSchedule, signal?: AbortSignal) =>
    apiFetch<import("../types/api").SchedulePreview>("/api/jobs/schedule-preview", {
      method: "POST", body: JSON.stringify(schedule), signal,
    }),
  runScheduledJob: (project: string, job: string) =>
    apiFetch<import("../types/api").ScheduledJobRun>(
      `/api/projects/${encodeURIComponent(project)}/jobs/${encodeURIComponent(job)}/run`, { method: "POST" },
    ),
  cancelScheduledRun: (project: string, job: string, run: string) =>
    apiFetch<import("../types/api").ScheduledJobRun>(
      `/api/projects/${encodeURIComponent(project)}/jobs/${encodeURIComponent(job)}/runs/${encodeURIComponent(run)}/cancel`,
      { method: "POST" },
    ),
  scheduledJobs: (project: string, signal?: AbortSignal) =>
    apiFetch<import("../types/api").ScheduledJob[]>(`/api/projects/${encodeURIComponent(project)}/jobs`, { signal }),
  saveScheduledJob: (project: string, settings: import("../types/api").ScheduledJobSettings, job?: string) =>
    apiFetch<import("../types/api").ScheduledJob>(
      `/api/projects/${encodeURIComponent(project)}/jobs${job ? "/" + encodeURIComponent(job) : ""}`,
      { method: job ? "PUT" : "POST", body: JSON.stringify(settings) },
    ),
  scheduledRuns: (project: string, job: string, signal?: AbortSignal) =>
    apiFetch<import("../types/api").ScheduledJobRun[]>(
      `/api/projects/${encodeURIComponent(project)}/jobs/${encodeURIComponent(job)}/runs`, { signal },
    ),
  reviewScheduledRun: (project: string, job: string, run: string) =>
    apiRequest(`/api/projects/${encodeURIComponent(project)}/jobs/${encodeURIComponent(job)}/runs/${encodeURIComponent(run)}/review`,
      { method: "POST" }),
  deleteScheduledJob: (project: string, job: string) =>
    apiRequest(`/api/projects/${encodeURIComponent(project)}/jobs/${encodeURIComponent(job)}`, { method: "DELETE" }),

  previewSketchboardPlan: (sessionId: string, boardId: string, selection: import("../types/api").SketchboardPlanSelection, signal: AbortSignal) =>
    apiFetch<import("../types/api").SketchboardPlanPreview>(
      `/api/sessions/${encodeURIComponent(sessionId)}/sketchboard-plan/preview`, {
        method: "POST", signal, body: JSON.stringify({ board_id: boardId, selection }),
      },
    ),
  sketchboardPlan: (sessionId: string, signal: AbortSignal) =>
    apiFetch<import("../types/api").SketchboardPlanRun | null>(
      `/api/sessions/${encodeURIComponent(sessionId)}/sketchboard-plan`, { signal },
    ),
  startSketchboardPlan: (sessionId: string, boardId: string, selection: import("../types/api").SketchboardPlanSelection,
    revision: number, assignments: Record<string, string>) =>
    apiFetch<import("../types/api").SketchboardPlanRun>(
      `/api/sessions/${encodeURIComponent(sessionId)}/sketchboard-plan`, {
        method: "POST", body: JSON.stringify({ board_id: boardId, selection, expected_revision: revision, assignments }),
      },
    ),
  controlSketchboardPlan: (sessionId: string, runId: string, control: import("../types/api").SketchboardPlanControl) =>
    apiFetch<import("../types/api").SketchboardPlanRun>(
      `/api/sessions/${encodeURIComponent(sessionId)}/sketchboard-plan/${encodeURIComponent(runId)}`, {
        method: "POST", body: JSON.stringify(control),
      },
    ),
  listNativeSessions: (query: URLSearchParams, signal?: AbortSignal) =>
    apiFetch<{ sessions: NativeSessionCandidate[]; profiles: Record<string, NativeProfile[]>; projects: Project[]; errors: string[] }>(
      `/api/import/sessions?${query}`, { signal },
    ),
  previewNativeSession: (session: NativeSessionCandidate, signal?: AbortSignal) =>
    apiFetch<NativeImportPreview>(
      `/api/import/sessions/${encodeURIComponent(session.adapter_id)}/${encodeURIComponent(session.native_id)}/preview?profile=${session.profile}`,
      { signal },
    ),
  importNativeSession: (input: {
    adapter_id: string; native_id: string; profile: NativeProfile; target: NativeImportTarget;
    title: string; members: string[]; orchestrator_member: string;
  }) =>
    apiFetch<{ session: Session; members: SessionMember[] }>("/api/import/sessions", {
      method: "POST", body: JSON.stringify(input),
    }),
  uploadNativeSession: (file: File, projectId: string, onProgress: (percent: number) => void) => {
    const target = projectId ? `?${new URLSearchParams({ project_id: projectId })}` : "";
    return postWithUploadProgress<{ session: Session; members: SessionMember[] }>(
      `/api/import/sessions/upload${target}`, file, onProgress, "The trajectory exceeds the 64 MiB upload limit.",
    );
  },
  exportSession: async (sessionId: string, format: "json" | "markdown") => {
    const response = await apiRequest(`/api/sessions/${encodeURIComponent(sessionId)}/export?format=${format}`);
    if (!response.ok) throw new ApiError(`Export failed (${response.status})`, response.status);
    return response.blob();
  },
  editableFile: (sessionId: string, path: string) =>
    apiFetch<{ content: string; etag: string; writable: boolean }>(`${sessionFileUrl(sessionId, path)}?edit=true`),
  saveWorkspaceFile: (sessionId: string, path: string, content: string, expected_etag: string) =>
    apiFetch<{ etag: string; commit?: string }>(sessionFileUrl(sessionId, path), {
      method: "PUT", body: JSON.stringify({ content, expected_etag }),
    }),
  workspaceDirectory: (sessionId: string, path: string, signal?: AbortSignal) =>
    apiFetch<{ entries: WorkspaceFileEntry[] }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/tree?${new URLSearchParams({ path })}`, { signal }),
  mutateWorkspaceTree: (sessionId: string, data: WorkspaceTreeOperation & { path: string }) =>
    apiFetch<{ renamed_path: string | null }>(`/api/sessions/${encodeURIComponent(sessionId)}/tree`, {
      method: "POST", body: JSON.stringify(data),
    }),
  workspaceFileIndex: (sessionId: string, q: string, signal?: AbortSignal) =>
    apiFetch<{ paths: string[] }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/files-index?${new URLSearchParams({ q })}`, { signal }),
  projectDirectory: (projectId: string, path: string, signal?: AbortSignal) =>
    apiFetch<{ entries: WorkspaceFileEntry[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/tree?${new URLSearchParams({ path })}`, { signal }),
  projectFileIndex: (projectId: string, q: string, signal?: AbortSignal) =>
    apiFetch<{ paths: string[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/files-index?${new URLSearchParams({ q })}`, { signal }),
  searchMessages: (query: string, options: { sessionId?: string; limit?: number; offset?: number; signal?: AbortSignal } = {}) => {
    const params = new URLSearchParams({ q: query });
    if (options.sessionId) params.set("session_id", options.sessionId);
    if (options.limit !== undefined) params.set("limit", String(options.limit));
    if (options.offset !== undefined) params.set("offset", String(options.offset));
    return apiFetch<{ results: MessageSearchResult[] }>(`/api/search?${params}`, { signal: options.signal });
  },
  licensePage: (page: number, signal: AbortSignal) => apiFetch<{ pages: number; text: string }>(`/api/licenses?page=${page}`, { signal }),
  clientLatency: async (signal: AbortSignal) => {
    const samples: number[] = [];
    for (let i = 0; i < 3; i++) {
      const start = performance.now();
      const response = await fetch("/api/ping", { method: "HEAD", cache: "no-store", credentials: "same-origin", signal });
      if (response.status !== 204) throw new Error("Could not reach the server.");
      samples.push(performance.now() - start);
    }
    return Math.round(samples.sort((a, b) => a - b)[1]);
  },
  packageStatus: (signal?: AbortSignal) => apiFetch<PackageStatus>("/api/settings/packages", { signal }),
  installPackage: (name: string) => apiFetch("/api/settings/packages/" + encodeURIComponent(name), { method: "POST" }),
  proxyStatus: (signal?: AbortSignal) =>
    apiFetch<OutboundProxyStatus>("/api/settings/proxy", { signal }),
  serviceLatency: (signal: AbortSignal) =>
    apiFetch<ServiceLatencyReport>("/api/settings/service-latency", { signal }),
  checkProxy: () =>
    apiFetch<OutboundProxyStatus>("/api/settings/proxy", { method: "POST" }),
  buildInfo: (signal?: AbortSignal) =>
    apiFetch<{ version: string; commit: string | null; release_build: boolean; deployment?: "native_cli" | "desktop" | "container"; os?: string; arch?: string }>("/api/health", { signal }),
  refreshGitStatus: () => apiFetch<GitStatus>("/api/health?refresh_git=true", { cache: "no-store" }),
  exportDiagnostics: async () => (await apiRequest("/api/diagnostics", { cache: "no-store" })).blob(),
  checkForUpdate: (kind: "cli" | "desktop" | "container") =>
    apiFetch<AppUpdateCheck>(`/api/update?kind=${kind}`),
  estimateDraftTokens: (text: string, model: string | null, signal: AbortSignal) =>
    apiFetch<{ tokens: number }>("/api/context/estimate", { method: "POST", body: JSON.stringify({ text, model }), signal }),
  authStatus: (workspace = false) =>
    apiFetch<{ required: boolean; authenticated: boolean; remote?: boolean; workspace?: WorkspaceBootstrap; preview_port_ranges?: PreviewPortRange[] }>(
      workspace ? "/api/auth/status?view=workspace" : "/api/auth/status"
    ),
  githubSettings: (signal?: AbortSignal) => apiFetch<GitHubSettings>("/api/settings/github", { cache: "no-store", signal }),
  setGithubAgentAccess: (enabled: boolean) => apiFetch<GitHubAgentAccess>("/api/settings/github/agents", {
    method: "PUT", body: JSON.stringify({ enabled }), cache: "no-store",
  }),
  startGithubLogin: () => apiFetch<GitHubLoginTicket>("/api/settings/github/login", {
    method: "POST", body: "{}", cache: "no-store",
  }),
  githubLogin: ({ id, ticket }: GitHubLoginTicket, signal?: AbortSignal) =>
    apiFetch<GitHubLoginStatus>(`/api/settings/github/login/${encodeURIComponent(id)}`, {
      headers: { "X-MH-GitHub-Ticket": ticket }, cache: "no-store", signal,
    }),
  cancelGithubLogin: async ({ id, ticket }: GitHubLoginTicket) => {
    await apiRequest(`/api/settings/github/login/${encodeURIComponent(id)}`, {
      method: "DELETE", headers: { "X-MH-GitHub-Ticket": ticket }, cache: "no-store",
    });
  },
  setupGithubGit: () => apiFetch<{ ok: true }>("/api/settings/github/setup-git", { method: "POST", body: "{}" }),
  githubRepositories: (page: number, signal?: AbortSignal) =>
    apiFetch<GitHubRepositoryPage>(`/api/github/repositories?page=${page}`, { cache: "no-store", signal }),
  createAuthSession: (token: string, device?: DeviceOptions) =>
    apiFetch<{ authenticated: boolean }>("/api/auth/session", {
      method: "POST",
      body: JSON.stringify({ token, ...device }),
    }),
  logout: () => apiFetch("/api/auth/logout", { method: "POST" }),
  devices: (signal?: AbortSignal) => apiFetch<{ devices: DeviceLogin[] }>("/api/auth/devices", { signal }),
  revokeDevice: (id: string) => apiFetch("/api/auth/devices/" + encodeURIComponent(id), { method: "DELETE" }),
  passkeys: (signal?: AbortSignal) => apiFetch<{ passkeys: PasskeySummary[] }>("/api/auth/passkeys", { signal }),
  verifyLogin: async (token?: string) => {
    const proof = token === undefined ? await passkeyProof("/api/auth/verify/start") : { token };
    await apiFetch("/api/auth/verify", { method: "POST", body: JSON.stringify(proof) });
  },
  removePasskey: async (keyId: string, token?: string) => {
    const path = "/api/auth/passkeys/" + encodeURIComponent(keyId);
    const proof = token === undefined ? await passkeyProof(path + "/remove/start") : { token };
    return apiFetch(path, { method: "DELETE", body: JSON.stringify(proof) });
  },
  registerPasskey: async (label?: string) => {
    const { id, options } = await apiFetch<{ id: string; options: { publicKey: PublicKeyCredentialCreationOptionsJSON } }>(
      "/api/auth/passkey/register/start", { method: "POST" });
    const credential = await navigator.credentials.create({
      publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(options.publicKey),
    });
    if (!(credential instanceof PublicKeyCredential)) throw new Error("Passkey setup was cancelled.");
    await apiFetch("/api/auth/passkey/register/finish", {
      method: "POST", body: JSON.stringify({ id, label, credential: credential.toJSON() }),
    });
  },
  loginWithPasskey: async (device?: DeviceOptions) => {
    const proof = await passkeyProof("/api/auth/passkey/login/start");
    await apiFetch("/api/auth/passkey/login/finish", {
      method: "POST", body: JSON.stringify({ ...proof, ...device }),
    });
  },
  listFs: (path?: string, signal?: AbortSignal) =>
    apiFetch<{ root?: string | null; current: string; parent: string | null; entries: FsEntry[] }>(
      `/api/fs/list${path ? `?path=${encodeURIComponent(path)}` : ""}`,
      { signal },
    ),
  createFolder: (parent: string, name: string, signal: AbortSignal) =>
    apiFetch<{ path: string }>("/api/fs/mkdir", {
      method: "POST", body: JSON.stringify({ parent, name }), signal,
    }),
  projectUpstream: (id: string, signal?: AbortSignal, refresh = false) =>
    apiFetch<{ upstream: { ahead: number; behind: number } | null }>(
      `/api/projects/${encodeURIComponent(id)}/git-upstream`, { signal, method: refresh ? "POST" : "GET" },
    ),
  listAdapters: (refresh = false, summary = false) =>
    apiFetch<AdapterListing>(summary ? "/api/adapters?summary=true" : refresh ? "/api/adapters?refresh=true" : "/api/adapters"),
  updateAdapterDefaults: (
    adapterId: string,
    payload: {
      default_model?: string | null;
      default_effort?: string | null;
    }
  ) =>
    apiFetch<{ pref: AdapterModelPref }>(
      `/api/adapters/${encodeURIComponent(adapterId)}/defaults`,
      { method: "PATCH", body: JSON.stringify(payload) }
    ),
  probeAdapters: () =>
    apiFetch<{ probes: AdapterProbeStatus[] }>("/api/adapters/probe"),
  exportSettings: () => apiFetch<SettingsFile>("/api/settings"),
  notificationPreferences: () => apiFetch<NotificationPreferences>("/api/settings/notifications"),
  backgroundTasks: (signal?: AbortSignal) => apiFetch<BackgroundTaskSettings>("/api/settings/background-tasks", { signal }),
  saveBackgroundTasks: (settings: BackgroundTaskSettings) => apiFetch<BackgroundTaskSettings>("/api/settings/background-tasks", { method: "PUT", body: JSON.stringify(settings) }),
  saveNotificationPreferences: (prefs: NotificationPreferences) =>
    apiFetch<NotificationPreferences>("/api/settings/notifications", { method: "PUT", body: JSON.stringify(prefs) }),
  importSettings: (document: unknown) =>
    apiFetch<SettingsFile>("/api/settings", { method: "POST", body: JSON.stringify(document) }),
  readHarnessConfig: (id: string, signal?: AbortSignal) =>
    apiFetch<HarnessConfigDocument>(`/api/adapters/${encodeURIComponent(id)}/config`, { signal }),
  saveHarnessConfig: (id: string, content: string, revision: string) =>
    apiFetch<HarnessConfigDocument>(`/api/adapters/${encodeURIComponent(id)}/config`, {
      method: "PUT", body: JSON.stringify({ content, revision }),
    }),
  checkGitSkillUpdate: (id: string) =>
    apiFetch<GitSkillUpdate>(`/api/skills/${encodeURIComponent(id)}/git-update`, { method: "POST" }),
  applyGitSkillUpdate: (id: string, { installed_hash, upstream_hash }: GitSkillUpdate) =>
    apiFetch<{ updated: boolean }>(`/api/skills/${encodeURIComponent(id)}/git-update`, {
      method: "PUT", body: JSON.stringify({ installed_hash, upstream_hash }),
    }),
  listSkills: (projectId?: string | null) =>
    apiFetch<{ skills: SkillSummary[]; skills_dir: string }>(
      `/api/skills${projectId ? `?project_id=${encodeURIComponent(projectId)}` : ""}`
    ),
  getSkillDetail: (
    id: string,
    opts?: { projectId?: string | null; file?: string }
  ) => {
    const params = new URLSearchParams();
    if (opts?.projectId) params.set("project_id", opts.projectId);
    if (opts?.file) params.set("file", opts.file);
    const qs = params.toString();
    return apiFetch<{ detail: SkillDetail }>(
      `/api/skills/${encodeURIComponent(id)}${qs ? `?${qs}` : ""}`
    );
  },
  createCustomSkill: (payload: {
    id?: string;
    name: string;
    description: string;
    content: string;
  }) =>
    apiFetch<{ skill: SkillSummary }>("/api/skills", {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  updateSkillContent: (
    id: string,
    payload: { file?: string; content: string }
  ) =>
    apiFetch<{ detail: SkillDetail }>(
      `/api/skills/${encodeURIComponent(id)}/content`,
      { method: "PUT", body: JSON.stringify(payload) }
    ),
  patchSkill: (
    id: string,
    payload: { enabled: boolean; project_id?: string | null }
  ) =>
    apiFetch<{ skill: SkillSummary }>(
      `/api/skills/${encodeURIComponent(id)}`,
      { method: "PATCH", body: JSON.stringify(payload) }
    ),
  deleteSkill: (id: string) =>
    apiFetch<{ deleted: boolean }>(`/api/skills/${encodeURIComponent(id)}`, {
      method: "DELETE",
    }),
  installSkillFromFolder: (path: string) =>
    apiFetch<{ installed: SkillSummary[] }>("/api/skills/install-folder", {
      method: "POST",
      body: JSON.stringify({ path }),
    }),
  installSkillFromGit: (url: string, subpath?: string) =>
    apiFetch<{ installed: SkillSummary[] }>("/api/skills/install-git", {
      method: "POST",
      body: JSON.stringify({ url, ...(subpath ? { subpath } : {}) }),
    }),
  saveGlobalPersona: (persona: GlobalPersona) =>
    apiFetch<{ persona: GlobalPersona }>("/api/personas", { method: "POST", body: JSON.stringify(persona) }),
  deleteGlobalPersona: (handle: string) =>
    apiFetch<{ deleted: boolean }>(`/api/personas/${encodeURIComponent(handle)}`, { method: "DELETE" }),
  addGlobalPersonaToSession: (session: string, handle: string) =>
    apiFetch<{ member: SessionMember }>(
      `/api/sessions/${encodeURIComponent(session)}/personas/${encodeURIComponent(handle)}`, { method: "POST" },
    ),
  selectHarnessProfile: (id: string, profile: "default" | "separate") =>
    apiFetch<{ profile_dir: string | null }>(`/api/adapters/${encodeURIComponent(id)}/profile`, {
      method: "PATCH", body: JSON.stringify({ profile }),
    }),
  installedHarnessVersion: (id: string, signal: AbortSignal) =>
    apiFetch<{ version: Pick<HarnessCliVersion, "installed"> }>(
      `/api/adapters/${encodeURIComponent(id)}/version?installed_only=true`, { signal },
    ),
  checkHarnessVersion: (id: string) =>
    apiFetch<{ version: HarnessCliVersion }>(`/api/adapters/${encodeURIComponent(id)}/version`),
  harnessOperation: (id: string) =>
    apiFetch<{ operation: HarnessOperation | null }>(`/api/adapters/${encodeURIComponent(id)}/operation`),
  startHarnessOperation: (id: string, kind: HarnessOperation["kind"], loginMode?: "device_code") =>
    apiFetch<{ operation: HarnessOperation }>(`/api/adapters/${encodeURIComponent(id)}/operation`, {
      method: "POST", body: JSON.stringify({ kind, ...(loginMode && { login_mode: loginMode }) }),
    }),
  cancelHarnessOperation: (id: string) =>
    apiFetch<{ cancelled: boolean }>(`/api/adapters/${encodeURIComponent(id)}/operation`, { method: "DELETE" }),
  sendHarnessSignInInput: (id: string, value: string) =>
    apiFetch<{ accepted: boolean }>(`/api/adapters/${encodeURIComponent(id)}/operation/input`, {
      method: "POST", body: JSON.stringify({ value }),
    }),
  listQuotas: () => apiFetch<{ quotas: QuotaSnapshot[] }>("/api/quotas"),
  checkSharedUsage: (adapterId: string) =>
    apiFetch<{ windows: QuotaWindow[] }>(`/api/adapters/${encodeURIComponent(adapterId)}/shared-usage`, { method: "POST" }),
  refreshQuotasLive: () =>
    apiFetch<{ quotas: QuotaSnapshot[] }>("/api/quotas/refresh", {
      method: "POST",
    }),
  updateQuota: (
    adapterId: string,
    payload: {
      plan_label?: string | null;
      exact_probe_opt_in?: boolean;
      manual_5h_pct?: number | null;
      manual_weekly_pct?: number | null;
      clear_rate_limit?: boolean;
    }
  ) =>
    apiFetch<{ quota: QuotaSnapshot }>(
      `/api/adapters/${encodeURIComponent(adapterId)}/quota`,
      { method: "PATCH", body: JSON.stringify(payload) }
    ),

  listProjects: () => apiFetch<{ projects: Project[] }>("/api/projects?include_hidden=true"),
  vfsStatus: () => apiFetch<{ status: VfsDriverStatus }>("/api/vfs/status"),
  projectSeedSuggestions: (project: string, signal?: AbortSignal) =>
    apiFetch<string[]>(`/api/projects/${project}/seed-suggestions`, { signal }),
  patchProject: (projectId: string, payload: { check_command?: string | null; cow_seed_dirs?: string[]; workspace_backend?: WorkspaceBackend; keep_idle_sessions_up_to_date?: boolean; use_user_git_identity?: boolean; cache_settings?: import("../types/api").ProjectCacheSettings }) =>
    apiFetch<{ project: Project }>(`/api/projects/${encodeURIComponent(projectId)}`, {
      method: "PATCH", body: JSON.stringify(payload),
    }),
  forgetRecentProject: (id: string) => apiFetch("/api/projects/" + encodeURIComponent(id) + "/recent", { method: "DELETE" }),
  createProject: (root_path: string, name?: string, signal?: AbortSignal) =>
    apiFetch<{ project: Project }>("/api/projects", {
      method: "POST",
      body: JSON.stringify({ root_path, name }),
      signal,
    }),
  cloneProject: (source: string, destination: string, signal?: AbortSignal, github_repository?: string) =>
    apiFetch<{ project: Project }>("/api/projects/clone", {
      method: "POST", body: JSON.stringify({ source, destination, github_repository }), signal,
    }),
  checkSshProject: (location: SshProjectLocation, signal?: AbortSignal) =>
    apiFetch<SshProjectCheck>("/api/projects/ssh-check", {
      method: "POST", body: JSON.stringify(location), signal,
    }),
  browseSshFolders: (target: string, path: string, signal?: AbortSignal) =>
    apiFetch<SshFolderListing>("/api/projects/ssh-folders", {
      method: "POST", body: JSON.stringify({ ssh_target: target, ssh_remote_path: path || null }), signal,
    }),
  initializeSshProject: (location: SshProjectLocation, action: "initialize" | "initial_commit", signal?: AbortSignal) =>
    apiFetch<SshProjectCheck>("/api/projects/ssh-init", {
      method: "POST", body: JSON.stringify({ ...location, action }), signal,
    }),
  createSshProject: (location: SshProjectLocation, signal?: AbortSignal) =>
    apiFetch<{ project: Project }>("/api/projects", {
      method: "POST", body: JSON.stringify({ kind: "ssh", ...location }), signal,
    }),
  gitInitProject: (projectId: string) =>
    apiFetch<{ project: Project }>(
      `/api/projects/${encodeURIComponent(projectId)}/git-init`,
      { method: "POST" }
    ),
  gitPullProject: (projectId: string) =>
    apiFetch<{ message: string; pending_session_updates?: import("../types/api").SessionBaseStatus[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/git-pull`,
      { method: "POST" }
    ),
  gitPushProject: (projectId: string, target: { expected_branch?: string; expected_head_sha?: string } = {}) =>
    apiFetch<{ message: string }>(
      `/api/projects/${encodeURIComponent(projectId)}/git-push`,
      { method: "POST", body: JSON.stringify(target) },
    ),
  deleteProject: (projectId: string) =>
    apiFetch<{ deleted: boolean; harness_warnings?: string[] }>(
      `/api/projects/${encodeURIComponent(projectId)}`,
      { method: "DELETE" }
    ),

  listSessions: (projectId: string, includeArchived = false) =>
    apiFetch<{ sessions: Session[]; activity_summary?: SessionActivity[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/sessions${
        includeArchived ? "?include_archived=true" : ""
      }`
    ),
  listStandaloneSessions: (includeArchived = false) =>
    apiFetch<{ sessions: Session[]; activity_summary?: SessionActivity[] }>(
      `/api/sessions${includeArchived ? "?include_archived=true" : ""}`
    ),
  createSession: (
    projectId: string,
    payload: CreateSessionRequest,
  ) =>
    apiFetch<{ session: Session; members: SessionMember[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/sessions`,
      { method: "POST", body: JSON.stringify(payload) }
    ),
  createStandaloneSession: (payload: CreateSessionRequest) =>
    apiFetch<{ session: Session; members: SessionMember[] }>("/api/sessions", {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  getSession: (sessionId: string, signal?: AbortSignal) =>
    apiFetch<ChatSnapshot>(`/api/sessions/${encodeURIComponent(sessionId)}?view=chat`, { signal }),
  sessionReference: (sessionId: string) =>
    apiFetch<Pick<Session, "id" | "title" | "project_id" | "side_chat_parent_id">>(`/api/sessions/${encodeURIComponent(sessionId)}/reference`),
  patchSession: (
    sessionId: string,
    payload: PatchSessionRequest,
  ) =>
    apiFetch<{ session: Session; harness_warnings?: string[] }>(
      `/api/sessions/${encodeURIComponent(sessionId)}`,
      { method: "PATCH", body: JSON.stringify(payload) }
    ),
  previewTurnRecovery: (sessionId: string, messageId: string) =>
    apiFetch<{ candidates: import("../types/api").TurnRecoveryCandidate[] }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/turn-recovery/${encodeURIComponent(messageId)}`,
    ),
  decideTurnRecovery: (sessionId: string, messageId: string, action: import("../types/api").TurnRecoveryAction) =>
    apiFetch<{ message: ChatMessage }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/turn-recovery/${encodeURIComponent(messageId)}`,
      { method: "POST", body: JSON.stringify(action) },
    ),
  requestCheckFix: (sessionId: string, commitSha: string) =>
    apiFetch<{ message: ChatMessage }>(`/api/sessions/${encodeURIComponent(sessionId)}/check-fix`, {
      method: "POST", body: JSON.stringify({ commit_sha: commitSha }),
    }),
  sessionVersions: (sessionId: string) =>
    apiFetch<{ versions: import("../types/api").SavedVersion[] }>(versionsPath(sessionId)),
  nameSessionVersion: (sessionId: string, sha: string, name: string) =>
    apiFetch<{ name: string | null }>(`${versionsPath(sessionId, sha)}/name`, {
      method: "PUT", body: JSON.stringify({ name }),
    }),
  copySessionVersion: (sessionId: string, sha: string) =>
    apiFetch<{ session: Session }>(`${versionsPath(sessionId, sha)}/copy`, { method: "POST" }),
  previewSessionUndo: (sessionId: string, sha: string) =>
    apiFetch<import("../types/api").UndoVersionPreview>(`${versionsPath(sessionId, sha)}/undo`),
  undoSessionVersion: (sessionId: string, sha: string, expectedHead: string) =>
    apiFetch<{ commit: string }>(`${versionsPath(sessionId, sha)}/undo`, {
      method: "POST", body: JSON.stringify({ expected_head: expectedHead }),
    }),
  forkSession: (sessionId: string, throughSeq?: number) =>
    apiFetch<{ session: Session }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/fork${throughSeq === undefined ? "" : `?through_seq=${throughSeq}`}`,
      { method: "POST" }
    ),
  listSideChats: (sessionId: string) =>
    apiFetch<{ sessions: Session[] }>(`/api/sessions/${encodeURIComponent(sessionId)}/side-chats`),
  createSideChat: (sessionId: string, member?: string, title?: string) =>
    apiFetch<{ session: Session }>(`/api/sessions/${encodeURIComponent(sessionId)}/side-chats`, {
      method: "POST", body: JSON.stringify({ member, title }),
    }),
  switchSideChatMember: (sessionId: string, handle: string) =>
    apiFetch<{ session: Session }>(`/api/sessions/${encodeURIComponent(sessionId)}/member`, {
      method: "PATCH", body: JSON.stringify({ handle }),
    }),
  compactSession: (sessionId: string) =>
    apiFetch<{ message: ChatMessage }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/compact`,
      { method: "POST" }
    ),
  deleteSession: (sessionId: string) =>
    apiFetch<{ deleted: boolean; harness_warnings?: string[] }>(
      `/api/sessions/${encodeURIComponent(sessionId)}`,
      { method: "DELETE" }
    ),
  cleanDependencyCaches: () => apiFetch<{ cleaned: boolean }>("/api/storage/dependency-caches", { method: "DELETE" }),
  getStorage: () => apiFetch<{ storage: StorageSummary }>("/api/storage"),
  buildOutputs: (signal?: AbortSignal) => apiFetch<{ incomplete: boolean; worktrees: Array<{
    session_id: string; session_title: string; member: string | null; bytes: number;
    outputs: Array<{ directory: string; bytes: number }>;
  }> }>("/api/storage/build-outputs", { signal }),
  cleanBuildOutputs: (session: string, member: string | null) =>
    apiFetch<{ cleaned: boolean }>("/api/storage/build-outputs", {
      method: "POST", body: JSON.stringify({ session_id: session, member }),
    }),
  discardWorkspaceRecovery: (id: string) =>
    apiFetch<{ discarded: boolean }>(`/api/storage/recovery/${encodeURIComponent(id)}`, {
      method: "DELETE",
    }),
  cleanupStorage: (action: "clear_caches" | "delete_archived") =>
    apiFetch<{ result: StorageCleanupResult; storage: StorageSummary }>(
      "/api/storage/cleanup",
      { method: "POST", body: JSON.stringify({ action }) }
    ),

  upsertMember: (
    sessionId: string,
    payload: {
      handle: string;
      adapter_id: string;
      display_name?: string;
      role?: MemberRole;
      persona_prompt?: string;
      active_model?: string | null;
      active_effort?: string | null;
    }
  ) =>
    apiFetch<{ member: SessionMember }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/members`,
      { method: "POST", body: JSON.stringify(payload) }
    ),
  deleteMember: (sessionId: string, handle: string) =>
    apiFetch<{ deleted: boolean; harness_warnings?: string[] }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/members/${encodeURIComponent(handle)}`,
      { method: "DELETE" }
    ),
  patchMemberConfig: (
    sessionId: string,
    handle: string,
    payload: AccessScope & { active_model?: string | null; active_effort?: string | null;
      display_name?: string; persona_prompt?: string }
  ) =>
    apiFetch<{ member: SessionMember }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/members/${encodeURIComponent(handle)}/config`,
      { method: "PATCH", body: JSON.stringify(payload) }
    ),
  getSessionContext: (sessionId: string, signal?: AbortSignal) =>
    apiFetch<{ context: SessionContextReport }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/context`, { signal }
    ),

  listMessages: (sessionId: string, beforeSeq?: number) =>
    apiFetch<{ messages: ChatMessage[] }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/messages${
        beforeSeq ? `?before_seq=${beforeSeq}` : ""
      }`
    ),
  workflowOptions: (session: string, signal?: AbortSignal) =>
    apiFetch<{ check_command: string | null }>(`/api/sessions/${encodeURIComponent(session)}/workflow`, { signal }),
  startWorkflow: (session: string, input: import("../types/api").StartWorkflow) =>
    apiFetch<import("../types/api").SketchboardPlanRun>(`/api/sessions/${encodeURIComponent(session)}/workflow`,
      { method: "POST", body: JSON.stringify(input) }),
  workflowPromotion: (session: string, signal?: AbortSignal) =>
    apiFetch<import("../types/api").WorkflowPromotion | null>(`/api/sessions/${encodeURIComponent(session)}/workflow-promotion`, { signal }),
  taskGuidance: (session: string, signal?: AbortSignal) =>
    apiFetch<{ guidance: import("../types/api").TaskGuidance[]; effective: string[] }>(
      `/api/sessions/${encodeURIComponent(session)}/task-guidance`, { signal }),
  saveTaskGuidance: (session: string, { id, revision, ...input }: Omit<import("../types/api").TaskGuidance, "id" | "revision"> & { id?: string; revision?: number }) =>
    apiFetch<{ guidance: import("../types/api").TaskGuidance }>(
      `/api/sessions/${encodeURIComponent(session)}/task-guidance`, { method: "POST", body: JSON.stringify({ id, revision, input }) }),
  deleteTaskGuidance: (session: string, id: string, revision: number) =>
    apiFetch<{ removed: boolean }>(`/api/sessions/${encodeURIComponent(session)}/task-guidance/${encodeURIComponent(id)}/${revision}`, { method: "DELETE" }),
  postMessage: (
    sessionId: string,
    content: string,
    opts?: MessageOptions
  ) => {
    const path = `/api/sessions/${encodeURIComponent(sessionId)}/messages`;
    const body = JSON.stringify({
          content,
          ...(opts?.task_mode ? { task_mode: opts.task_mode } : {}),
          client_time_zone: Intl.DateTimeFormat().resolvedOptions().timeZone,
          ...(opts?.model ? { model: opts.model } : {}),
          ...(opts?.effort ? { effort: opts.effort } : {}),
          ...(opts?.recipient_overrides ? { recipient_overrides: opts.recipient_overrides } : {}),
          ...(opts?.attachments?.length ? { attachments: opts.attachments } : {}),
          ...(opts?.images?.length ? { images: opts.images } : {}),
          ...(opts?.client_message_id ? { client_message_id: opts.client_message_id } : {}),
    });
    return opts?.onUploadProgress
      ? postWithUploadProgress<{ message: ChatMessage }>(path, body, opts.onUploadProgress, "The message exceeds the upload limit.")
      : apiFetch<{ message: ChatMessage }>(path, { method: "POST", body });
  },
  cancelSession: (sessionId: string, handle?: string) =>
    apiFetch<{ cancelled: boolean }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/cancel`,
      { method: "POST", body: handle ? JSON.stringify({ handle }) : undefined }
    ),
  answerQuestion: (sessionId: string, questionId: string, answer: QuestionResponse) =>
    apiFetch<{ message: ChatMessage }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/questions/${encodeURIComponent(questionId)}`,
      { method: "POST", body: JSON.stringify(answer) }
    ),
  resumeTurn: (sessionId: string, messageId: string) =>
    apiFetch<{ message: ChatMessage }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/messages/${encodeURIComponent(messageId)}/resume`,
      { method: "POST" }
    ),
  continueChain: (sessionId: string, chainId: string, extraHops = 6) =>
    apiFetch<{ continued: boolean }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/chains/${encodeURIComponent(chainId)}/continue`,
      { method: "POST", body: JSON.stringify({ extra_hops: extraHops }) }
    ),
  confirmDispatch: (sessionId: string, dispatchId: string) =>
    apiFetch<{ dispatched: boolean }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/dispatches/${encodeURIComponent(dispatchId)}/confirm`,
      { method: "POST" }
    ),
  cancelDispatch: (sessionId: string, dispatchId: string) =>
    apiFetch<{ cancelled: boolean }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/dispatches/${encodeURIComponent(dispatchId)}/cancel`,
      { method: "POST" }
    ),
  resolvePermission: (
    sessionId: string,
    reqId: string,
    option_id: string,
    allow_pattern?: string
  ) =>
    apiFetch<{ resolved: boolean }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/permissions/${encodeURIComponent(reqId)}`,
      {
        method: "POST",
        body: JSON.stringify({ option_id, allow_pattern: allow_pattern ?? null }),
      }
    ),
  deletePermissionRule: (sessionId: string, ruleId: string) =>
    apiFetch<{ deleted: boolean }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/permission-rules/${encodeURIComponent(ruleId)}`,
      { method: "DELETE" }
    ),

  getFileDiff: (sessionId: string, path: string, signal?: AbortSignal, revision?: import("../types/api").ReviewRevision | null) =>
    apiFetch<{ diff: FileDiff }>(`/api/sessions/${encodeURIComponent(sessionId)}/diff/file?${new URLSearchParams({ path,
      ...(revision && { review_base: revision.base, review_head: revision.head }),
    })}`, { signal }),
  getSessionDiff: (sessionId: string) =>
    apiFetch<{ diff: SessionDiffReport | null }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/diff`
    ),
  getSessionDiffSummary: (sessionId: string) =>
    apiFetch<{ diff: SessionDiffSummary | null }>(`/api/sessions/${encodeURIComponent(sessionId)}/diff?summary=true`),
  promoteSession: (sessionId: string, mode: PromoteMode, expectedTargetSha: string, workflow?: Pick<import("../types/api").WorkflowPromotion, "id" | "head">) =>
    apiFetch<{
      result: { mode: PromoteMode; target_branch: string; summary: string; new_head_sha?: string | null };
      /** Set when the target branch moved but the session could not be updated. */
      warning?: string;
    }>(`/api/sessions/${encodeURIComponent(sessionId)}/promote`, {
      method: "POST",
      body: JSON.stringify({ mode, expected_target_sha: expectedTargetSha, acknowledge_workflow: workflow }),
    }),

  listTrajectories: (sessionId: string, signal?: AbortSignal) =>
    apiFetch<{ trajectories: TurnTrajectory[] }>(
      `/api/trajectories?session_id=${encodeURIComponent(sessionId)}`, { signal }
    ),
  getTrajectory: (turnId: string, cursor?: { before_id?: number; after_id?: number; limit?: number; omit_total?: boolean }, signal?: AbortSignal) => {
    const params = new URLSearchParams();
    if (cursor) for (const [key, value] of Object.entries(cursor)) {
      if (value !== undefined) params.set(key, String(value));
    }
    return apiFetch<TrajectoryPage>(`/api/trajectories/${encodeURIComponent(turnId)}${params.size ? `?${params}` : ""}`, { signal });
  },

  getMemory: (projectId: string, q?: string) =>
    apiFetch<{ jobs: EpisodicJob[]; facts: ProjectFact[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/memory${
        q ? `?q=${encodeURIComponent(q)}` : ""
      }`
    ),
  createFact: (projectId: string, category: string, summary: string) =>
    apiFetch<{ fact: ProjectFact }>(
      `/api/projects/${encodeURIComponent(projectId)}/memory/facts`,
      { method: "POST", body: JSON.stringify({ category, summary }) }
    ),
  reviseFact: (fact: ProjectFact, category: string, summary: string) =>
    apiFetch<{ fact: ProjectFact }>(
      `/api/projects/${encodeURIComponent(fact.project_id)}/memory/facts/${encodeURIComponent(fact.id)}`,
      { method: "PATCH", body: JSON.stringify({ category, summary, expected_updated_at: fact.updated_at }) },
    ),
  deleteFact: (projectId: string, factId: string) =>
    apiFetch<{ deleted: boolean }>(
      `/api/projects/${encodeURIComponent(projectId)}/memory/facts/${encodeURIComponent(factId)}`,
      { method: "DELETE" }
    ),
  pinJob: (jobId: string, pinned: boolean) =>
    apiFetch<{ updated: boolean }>(
      `/api/memory/jobs/${encodeURIComponent(jobId)}`,
      { method: "PATCH", body: JSON.stringify({ pinned }) }
    ),
  deleteJob: (jobId: string) =>
    apiFetch<{ deleted: boolean }>(
      `/api/memory/jobs/${encodeURIComponent(jobId)}`,
      { method: "DELETE" }
    ),
  editMemorySummary: (job: EpisodicJob, summary: string) =>
    apiFetch<{ updated: boolean }>(
      "/api/memory/jobs/" + encodeURIComponent(job.id),
      { method: "PATCH", body: JSON.stringify({ previous_summary: job.curated_summary, summary }) },
    ),

  listProjectWhiteboards: (projectId: string, includeArchived = false) =>
    apiFetch<{ whiteboards: WhiteboardSummary[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/whiteboards${includeArchived ? "?include_archived=true" : ""}`
    ),
  createProjectWhiteboard: (projectId: string, title: string, description = "") =>
    apiFetch<{ whiteboard: WhiteboardDetail }>(
      `/api/projects/${encodeURIComponent(projectId)}/whiteboards`,
      { method: "POST", body: JSON.stringify({ title, description }) }
    ),
  listSessionWhiteboards: (sessionId: string, includeArchived = false) =>
    apiFetch<{ whiteboards: WhiteboardSummary[]; active_whiteboard_id?: string | null }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/whiteboards${includeArchived ? "?include_archived=true" : ""}`
    ),
  createSessionWhiteboard: (sessionId: string, title: string, description = "", setActive = true) =>
    apiFetch<{ whiteboard: WhiteboardDetail }>(
      `/api/sessions/${encodeURIComponent(sessionId)}/whiteboards`,
      { method: "POST", body: JSON.stringify({ title, description, set_active: setActive }) }
    ),
  getWhiteboard: (boardId: string, signal?: AbortSignal) =>
    apiFetch<{ whiteboard: WhiteboardDetail }>(`/api/whiteboards/${encodeURIComponent(boardId)}`, { signal }),
  patchWhiteboard: (
    boardId: string,
    payload: { title?: string; description?: string; archived?: boolean }
  ) =>
    apiFetch<{ whiteboard: WhiteboardDetail }>(
      `/api/whiteboards/${encodeURIComponent(boardId)}`,
      { method: "PATCH", body: JSON.stringify(payload) }
    ),
  deleteWhiteboard: (boardId: string) =>
    apiFetch<{ deleted: boolean; board: WhiteboardSummary }>(
      `/api/whiteboards/${encodeURIComponent(boardId)}`,
      { method: "DELETE" }
    ),
  mutateWhiteboard: (
    boardId: string,
    ops: WhiteboardMutationOp[],
    expectedRevision?: number
  ) =>
    apiFetch<{
      whiteboard: WhiteboardDetail;
      revision_entry: WhiteboardRevisionEntry;
      added_node_ids: string[];
      added_edge_ids: string[];
    }>(
      `/api/whiteboards/${encodeURIComponent(boardId)}/mutate`,
      {
        method: "POST",
        body: JSON.stringify({
          ...(expectedRevision !== undefined ? { expected_revision: expectedRevision } : {}),
          ops,
        }),
      }
    ),
  listWhiteboardRevisions: (boardId: string, limit = 50) =>
    apiFetch<{ revisions: WhiteboardRevisionEntry[] }>(
      `/api/whiteboards/${encodeURIComponent(boardId)}/revisions?limit=${limit}`
    ),
  restoreWhiteboardRevision: (boardId: string, revision: number) =>
    apiFetch<{ whiteboard: WhiteboardDetail; revision_entry: WhiteboardRevisionEntry }>(
      `/api/whiteboards/${encodeURIComponent(boardId)}/restore`,
      { method: "POST", body: JSON.stringify({ revision }) }
    ),
  exportWhiteboardUrl: (boardId: string, format: "markdown" | "json") =>
    `/api/whiteboards/${encodeURIComponent(boardId)}/export?format=${format}`,
  exportWhiteboardText: async (boardId: string, format: "markdown" | "json"): Promise<string> => {
    const res = await fetch(
      `/api/whiteboards/${encodeURIComponent(boardId)}/export?format=${format}`,
      { credentials: "same-origin" }
    );
    if (!res.ok) throw new ApiError(`Export failed (${res.status})`, res.status);
    return res.text();
  },
  promoteWhiteboardNodeToFact: (
    boardId: string,
    nodeId: string,
    payload: { category?: string; summary?: string } = {}
  ) =>
    apiFetch<{ fact: ProjectFact }>(
      `/api/whiteboards/${encodeURIComponent(boardId)}/nodes/${encodeURIComponent(nodeId)}/promote-fact`,
      { method: "POST", body: JSON.stringify(payload) }
    ),
};

export class WsHubClient {
  private ws: WebSocket | null = null;
  private reconnectTimer: number | null = null;
  private heartbeatTimer: number | null = null;
  private reconnectAttempts = 0;
  private lastResponse = 0;
  private sessionId: string | null = null;
  private subscribedTurn: string | null = null;
  private subscribedTurns: readonly string[] | null = null;
  private subscriptionRequest = 0;
  private closed = false;

  constructor(
    private readonly onEvent: (ev: WsEvent) => void,
    private readonly onConnected?: () => void,
    private readonly onSessionExpired?: () => void,
    private readonly onTrajectorySubscribed?: (turnIds: readonly string[]) => void,
    private readonly onStatus?: (status: "connecting" | "connected" | "disconnected") => void,
  ) {}

  connect(sessionId: string | null) {
    this.sessionId = sessionId;
    this.closed = false;
    window.addEventListener("online", this.wake);
    document.addEventListener("visibilitychange", this.wake);
    this.heartbeatTimer ??= window.setInterval(this.checkConnection, 15_000);
    this.openSocket();
  }

  setSession(sessionId: string | null) {
    this.sessionId = sessionId;
    if (this.ws?.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ type: "set_session", session_id: sessionId }));
    }
  }

  subscribeTrajectory(turnId: string | null) {
    this.subscribedTurn = turnId;
    this.subscribedTurns = null;
    this.sendTrajectorySubscription();
  }

  subscribeTrajectories(turnIds: readonly string[]) {
    this.subscribedTurns = [...turnIds];
    this.sendTrajectorySubscription();
  }

  private sendTrajectorySubscription() {
    if (this.ws?.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(this.subscribedTurns === null
        ? { type: "subscribe_trajectory", turn_id: this.subscribedTurn }
        : { type: "subscribe_trajectory", turn_ids: this.subscribedTurns, request_id: ++this.subscriptionRequest }));
    }
  }

  disconnect() {
    this.closed = true;
    window.removeEventListener("online", this.wake);
    document.removeEventListener("visibilitychange", this.wake);
    if (this.heartbeatTimer !== null) {
      window.clearInterval(this.heartbeatTimer);
      this.heartbeatTimer = null;
    }
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.ws?.close();
    this.ws = null;
  }

  private wake = () => {
    if (this.closed || document.visibilityState === "hidden") return;
    this.checkConnection();
  };

  private checkConnection = () => {
    if (this.closed || !navigator.onLine) return;
    if (!this.ws) {
      if (this.reconnectTimer === null) this.openSocket();
      return;
    }
    if (Date.now() - this.lastResponse >= 35_000) {
      this.openSocket();
    } else if (this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ type: "ping" }));
    }
  };

  reconnectNow() {
    this.openSocket();
  }

  private retryConnection() {
    this.onStatus?.("disconnected");
    const delay = 1500 * 2 ** Math.min(this.reconnectAttempts++, 3);
    this.reconnectTimer = window.setTimeout(() => this.openSocket(), delay);
  }

  private openSocket() {
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.closed) return;
    if (!navigator.onLine) { this.onStatus?.("disconnected"); return; }
    this.onStatus?.("connecting");
    const previous = this.ws;
    this.ws = null;
    if (previous && previous.readyState <= WebSocket.OPEN) previous.close();
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const params = new URLSearchParams();
    if (this.sessionId) params.set("session_id", this.sessionId);
    const url = `${proto}//${window.location.host}/api/ws?${params.toString()}`;
    let socket: WebSocket;
    try {
      socket = new WebSocket(url);
    } catch {
      this.retryConnection();
      return;
    }
    this.ws = socket;
    this.lastResponse = Date.now();

    socket.onopen = () => {
      if (this.ws !== socket) return;
      this.reconnectAttempts = 0;
      this.onStatus?.("connected");
      this.lastResponse = Date.now();
      this.setSession(this.sessionId);
      this.sendTrajectorySubscription();
      this.onConnected?.();
    };

    socket.onmessage = (msg) => {
      if (this.ws !== socket) return;
      this.lastResponse = Date.now();
      try {
        const ev = JSON.parse(String(msg.data)) as WsEvent | { type: "pong" }
          | { type: "trajectory.subscription"; request_id: number };
        if (ev.type === "trajectory.subscription") {
          if (ev.request_id === this.subscriptionRequest && this.subscribedTurns !== null) {
            this.onTrajectorySubscribed?.(this.subscribedTurns);
          }
        } else if (ev.type !== "pong") this.onEvent(ev);
      } catch {
        // ignore malformed frames
      }
    };

    socket.onclose = (event) => {
      if (this.ws === socket && !this.closed) {
        this.ws = null;
        if (event.code === 1008 && event.reason === "Authentication expired") {
          this.disconnect();
          this.onSessionExpired?.();
          return;
        }
        // Browsers expose a rejected upgrade as a network error, for example after
        // a device was revoked while asleep. Consult the ordinary same-origin endpoint.
        if (this.onSessionExpired && navigator.onLine) void api.authStatus().then(status => {
          if (!this.closed && !this.ws && status.required && !status.authenticated) {
            this.disconnect(); this.onSessionExpired?.();
          }
        }).catch(() => undefined);
        this.retryConnection();
      }
    };
  }
}

export type WorkspaceTreeOperation =
  | { operation: "new_file" | "new_folder" }
  | { operation: "rename"; name: string }
  | { operation: "delete"; directory: boolean };
