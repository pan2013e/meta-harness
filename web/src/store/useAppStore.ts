import { confirm } from "../components/common/confirm";
import type { SessionActivity } from "../types/api";
import { create } from "zustand";
import { api, WsHubClient, type ChatSnapshot, type WorkspaceBootstrap } from "../api/client";
import { showNotification } from "../notifications";
import { notifyInApp, reportInAppError } from "../inAppNotifications";
import type {
  AccessScope,
  AdapterConfig,
  AdapterModelCatalog,
  AdapterModelPref,
  AdapterProbeStatus,
  ChatMessage,
  DarkThemeId,
  DiscoveredConfigOption,
  EpisodicJob,
  GitStatus,
  GlobalPersona,
  MemberStatus,
  MessageOptions,
  ModelSelection,
  NotificationPreferences,
  PendingPermissionView,
  PreviewPortRange,
  PermissionRule,
  Project,
  ProjectFact,
  QuotaSnapshot,
  Session,
  SessionContextReport,
  SessionDiffReport,
  SessionDiffSummary,
  SessionMember,
  SkillSummary,
  StorageCleanupResult,
  StorageSummary,
  ThemeId,
  TrajectoryEvent,
  TurnTrajectory,
  WhiteboardDetail,
  WhiteboardMutationOp,
  WhiteboardRevisionEntry,
  WhiteboardSummary,
  WsEvent,
} from "../types/api";

const MAX_TURN_EVENTS = 300;
const MAX_TRAJECTORY_SUBSCRIPTIONS = 128;

// Only an ordered REST page confirms a contiguous cursor. Live appenders can
// deliver rows in a different order from their SQLite ids.
type TurnEventWindow = { cursor: number; hasOlder: boolean; historical: boolean };

function expandedTurns(steps: Record<string, boolean>): string[] {
  return [...new Set(Object.entries(steps)
    .filter(([key, open]) => open && !key.startsWith("consult:"))
    .map(([key]) => key.replace(/^compact:/, "")))];
}

function mergeTurnEvents(first: readonly TrajectoryEvent[], second: readonly TrajectoryEvent[]): TrajectoryEvent[] {
  const events = new Map(first.map((event) => [event.id, event]));
  for (const event of second) events.set(event.id, event);
  return [...events.values()].sort((a, b) => a.id - b.id);
}
export type StartupTask = "workspace" | "models" | "quota";
export type SettingsSection = "experimental" | "jobs" | "appearance" | "notifications" | "harnesses" | "skills" | "personas" | "session" | "github" | "authentication" | "packages" | "network" | "storage" | "about";

export type DraftSettings = Partial<Pick<Session,
  "permission_policy" | "confirm_before_dispatch" | "guidance_mode" | "max_hops"
>> & { orchestrator_member?: string };

export interface ComposerDraft {
  settings?: DraftSettings;
  text: string;
  quotes: Array<{ id: string; author: string; text: string; href?: string }>;
  images: Array<{ file: File; url: string }>;
  modelOverrides: Record<string, ModelSelection>;
  sending: boolean;
  pending?: { id: string; content: string; imageCount: number; preparing: boolean };
  retry?: { id: string; content: string; overrides: string; imageUrls: string[] };
}

function mergeQuestions(previous: Record<string, ChatMessage[]>, turnId: string, incoming?: ChatMessage[]) {
  if (!incoming?.length) return previous;
  const merged = new Map(incoming.map((message) => [message.id, message]));
  for (const message of previous[turnId] ?? []) merged.set(message.id, message);
  return { ...previous, [turnId]: [...merged.values()] };
}

interface QuestionDraft {
  sessionId: string;
  values: Record<string, string>;
}

function discardResolvedQuestionDrafts(drafts: Record<string, QuestionDraft>, messages: ChatMessage[]) {
  const resolved = messages.filter((message) =>
    message.kind === "user_question" && message.metadata.question_state !== "pending" && drafts[message.id]
  );
  if (!resolved.length) return drafts;
  const updated = { ...drafts };
  for (const message of resolved) delete updated[message.id];
  return updated;
}

export const EMPTY_COMPOSER_DRAFT: ComposerDraft = {
  text: "", quotes: [], images: [], modelOverrides: {}, sending: false,
};

export function composerDraftKey(sessionId: string | undefined, projectId: string | null): string {
  return sessionId ?? "welcome:" + (projectId ?? "");
}

export function readComposerModelOverrides(key: string): Record<string, ModelSelection> {
  if (key.startsWith("welcome:")) return {};
  try {
    const values: unknown = JSON.parse(localStorage.getItem("mh_composer_models:" + key) ?? "{}");
    if (!values || typeof values !== "object") return {};
    return Object.fromEntries(Object.entries(values).flatMap(([member, selection]) => {
      if (!selection || typeof selection !== "object") return [];
      const { model, effort } = selection as Partial<ModelSelection>;
      if (typeof model !== "string" && typeof effort !== "string") return [];
      return [[member, {
        model: typeof model === "string" ? model : null,
        effort: typeof effort === "string" ? effort : null,
      }]];
    }));
  } catch { return {}; }
}

function saveComposerModelOverrides(key: string, selections: Record<string, ModelSelection>) {
  if (key.startsWith("welcome:")) return;
  try {
    const storageKey = "mh_composer_models:" + key;
    const entries = Object.entries(selections).filter(([, choice]) => choice.model || choice.effort);
    if (entries.length) localStorage.setItem(storageKey, JSON.stringify(Object.fromEntries(entries)));
    else localStorage.removeItem(storageKey);
  } catch { /* Keep choices for the open workspace if browser storage is unavailable. */ }
}

export function chatAdapterAvailable(probe: AdapterProbeStatus, remote: boolean): boolean {
  return probe.installed && (!remote || probe.auth_detected);
}

const VALID_DARK_THEMES: DarkThemeId[] = ["obsidian", "tokyo-night", "catppuccin"];
const VALID_THEMES: ThemeId[] = ["system", "obsidian", "tokyo-night", "catppuccin", "daylight"];
export const DEFAULT_EDITOR_FONT_SIZE = 13;
const MIN_EDITOR_FONT_SIZE = 10;
const MAX_EDITOR_FONT_SIZE = 24;

function clampEditorFontSize(size: number): number {
  if (!Number.isFinite(size)) return DEFAULT_EDITOR_FONT_SIZE;
  return Math.min(MAX_EDITOR_FONT_SIZE, Math.max(MIN_EDITOR_FONT_SIZE, Math.round(size)));
}

function getInitialMessageSpelling(): boolean {
  try {
    return window.localStorage.getItem("mh_check_message_spelling") === "true";
  } catch {
    return false;
  }
}

function getInitialEditorFontSize(): number {
  try {
    const raw = window.localStorage.getItem("mh_editor_font_size");
    if (raw !== null) return clampEditorFontSize(Number(raw));
  } catch {
    // ignore storage access issues
  }
  return DEFAULT_EDITOR_FONT_SIZE;
}

function getInitialEditorAutoSave(): boolean {
  try {
    return window.localStorage.getItem("mh_editor_auto_save") === "true";
  } catch {
    return false;
  }
}

function getInitialTheme(): ThemeId {
  try {
    const saved = window.localStorage.getItem("mh_theme") as ThemeId | null;
    if (saved && VALID_THEMES.includes(saved)) return saved;
  } catch {
    // ignore storage access issues
  }
  return "obsidian";
}

function getInitialSystemDarkTheme(): DarkThemeId {
  try {
    const saved = window.localStorage.getItem("mh_system_dark_theme") as DarkThemeId | null;
    if (saved && VALID_DARK_THEMES.includes(saved)) return saved;
  } catch {
    // ignore storage access issues
  }
  return "obsidian";
}

export function effectiveTheme(theme: ThemeId, darkTheme: DarkThemeId = "obsidian"): Exclude<ThemeId, "system"> {
  return theme === "system" ? (window.matchMedia?.("(prefers-color-scheme: dark)").matches ? darkTheme : "daylight") : theme;
}

export function applyThemeToDom(theme: ThemeId, darkTheme: DarkThemeId = "obsidian") {
  if (typeof document === "undefined") return;
  const resolved = effectiveTheme(theme, darkTheme);
  document.documentElement.setAttribute("data-theme", resolved);
  document.documentElement.className = resolved === "daylight" ? "light" : "dark";
  const panel = getComputedStyle(document.documentElement).getPropertyValue("--mh-panel").trim();
  if (panel) document.querySelector('meta[name="theme-color"]')?.setAttribute("content", panel);
  try {
    window.localStorage.setItem("mh_theme", theme);
  } catch {
    // ignore
  }
}

function cleanUserPath(raw: string): string {
  const trimmed = raw.trim();
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith('"') && trimmed.endsWith('"')) ||
      (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    return trimmed.slice(1, -1).trim();
  }
  return trimmed;
}

interface HopPausedBanner {
  chain_id: string;
  hops_used: number;
  max_hops: number;
  handoff?: [string, number] | null;
  pending_targets: string[];
}

interface AppState {
  sketchboardPlanRuns: Record<string, import("../types/api").SketchboardPlanRun>;
  sessionBaseBehind: Record<string, number>;
  sessionBaseProgress: Record<string, import("../types/api").BaseUpdatePhase>;
  remoteAccess: boolean;
  previewPortRanges: PreviewPortRange[];
  authRequired: boolean;
  authenticated: boolean;
  bootstrapping: boolean;
  startupFailed: boolean;
  startupPhase: "connecting" | "detecting";
  startupTasks: StartupTask[];
  gitStatus: GitStatus | null;

  theme: ThemeId;
  systemDarkTheme: DarkThemeId;
  checkMessageSpelling: boolean;
  editorFontSize: number;
  editorAutoSave: boolean;
  sidebarCollapsed: boolean;
  folderModalOpen: boolean;
  projectPickerMode: "open" | "clone" | "ssh";
  settingsOpen: boolean;
  settingsSection: SettingsSection;
  memoryModalOpen: boolean;
  importModalOpen: boolean;
  diffModalOpen: boolean;
  workspaceTabs: WorkspaceTab[];
  activeTabId: string | null;
  pickingFolder: boolean;
  quotasRefreshing: boolean;
  notificationPreferences: NotificationPreferences;

  adapters: Record<string, AdapterConfig>;
  adapterCatalogs: Record<string, AdapterModelCatalog>;
  adapterDefaults: Record<string, AdapterModelPref>;
  globalPersonas: GlobalPersona[];
  savedProfiles: string[];
  probes: AdapterProbeStatus[];
  quotas: Record<string, QuotaSnapshot>;

  projects: Project[];
  activeProjectId: string | null;
  sessions: Session[];
  deletingSessionIds: string[];
  activeSession: Session | null;
  composerDrafts: Record<string, ComposerDraft>;
  questionDrafts: Record<string, QuestionDraft>;
  setQuestionDraftValue: (sessionId: string, questionId: string, field: string, value: string) => void;
  updateComposerDraft: (key: string, update: (draft: ComposerDraft) => Partial<ComposerDraft>) => void;
  sessionLoading: { sessionId: string | null } | null;
  workspaceLoadError: { message: string; retry: () => Promise<void> } | null;
  members: SessionMember[];
  memberOptions: Record<string, DiscoveredConfigOption[]>;
  memberStatuses: Record<string, { status: MemberStatus; turnId: string | null }>;
  permissionRules: PermissionRule[];
  pendingPermissions: PendingPermissionView[];
  sessionDiff: SessionDiffReport | null;
  sessionDiffSummary: SessionDiffSummary | null;
  sessionDiffStatus: "ready" | "loading" | "error";
  sessionContext: SessionContextReport | null;
  hopPaused: HopPausedBanner | null;

  messages: ChatMessage[];
  hasOlderMessages: boolean;
  loadingOlderMessages: boolean;
  loadOlderMessages: () => Promise<void>;
  trajectories: TurnTrajectory[];
  turnEvents: Record<string, TrajectoryEvent[]>;
  turnQuestions: Record<string, ChatMessage[]>;
  turnEventSnapshots: Record<string, true>;
  turnEventErrors: Record<string, boolean>;
  turnEventWindows: Record<string, TurnEventWindow>;
  turnEventLoading: Record<string, boolean>;
  expandedTurnSteps: Record<string, boolean>;
  turnCounters: Record<
    string,
    { tool_calls: number; file_edits: number; thoughts: number; latest_activity?: TurnTrajectory["latest_activity"] }
  >;

  memoryJobs: EpisodicJob[];
  memoryFacts: ProjectFact[];

  whiteboards: WhiteboardSummary[];
  activeWhiteboard: WhiteboardDetail | null;
  whiteboardRevisions: WhiteboardRevisionEntry[];
  whiteboardLoading: boolean;
  whiteboardIncludeArchived: boolean;
  whiteboardSplitOpen: boolean;
  splitWorkspaceTabId: string | null;
  whiteboardSplitWidthPct: number;
  whiteboardHighlightedNodeIds: string[];
  whiteboardFocusRequest: { boardId: string; nodeIds: string[]; seq: number } | null;
  composerFocusKey: string | null;

  storageSummary: StorageSummary | null;
  storageLoading: boolean;
  skills: SkillSummary[];
  skillsDir: string;
  skillsLoading: boolean;

  wsClient: WsHubClient | null;
  wsStatus: "connecting" | "connected" | "disconnected";
  availableUpdate: string | null;

  setTheme: (theme: ThemeId) => void;
  setSystemDarkTheme: (darkTheme: DarkThemeId) => void;
  setCheckMessageSpelling: (enabled: boolean) => void;
  setEditorFontSize: (size: number) => void;
  setEditorAutoSave: (enabled: boolean) => void;
  toggleSidebar: () => void;
  setFolderModalOpen: (open: boolean, mode?: "open" | "clone" | "ssh") => void;
  setSettingsOpen: (open: boolean) => void;
  setImportModalOpen: (open: boolean) => void;
  setSettingsSection: (section: SettingsSection) => void;
  setMemoryModalOpen: (open: boolean) => void;
  setDiffModalOpen: (open: boolean) => void;
  openFileTab: (sessionId: string, path: string, location?: FileLocation) => void;
  openProjectFileTab: (projectId: string, path: string, location?: FileLocation) => void;
  setFileDirty: (sessionId: string, path: string, dirty: boolean) => void;
  openPortPreviewTab: (sessionId: string, port: number, path: string) => void;
  openShellTab: () => void;
  openWhiteboardTab: (boardId?: string) => Promise<void>;
  openWhiteboard: (opts?: { boardId?: string; focusNodeIds?: string[]; preferSplit?: boolean }) => Promise<void>;
  toggleWhiteboardWorkspace: () => Promise<void>;
  setWhiteboardSplitOpen: (open: boolean) => void;
  setWhiteboardSplitWidthPct: (pct: number) => void;
  loadWhiteboards: (opts?: { includeArchived?: boolean; selectBoardId?: string }) => Promise<void>;
  selectWhiteboard: (boardId: string) => Promise<void>;
  createWhiteboard: (title: string, description?: string, setActiveForSession?: boolean) => Promise<WhiteboardDetail | null>;
  mutateWhiteboard: (boardId: string, ops: WhiteboardMutationOp[], expectedRevision?: number) => Promise<WhiteboardDetail | null>;
  updateWhiteboardMeta: (boardId: string, patch: { title?: string; description?: string; archived?: boolean }) => Promise<void>;
  deleteWhiteboard: (boardId: string) => Promise<void>;
  loadWhiteboardRevisions: (boardId: string) => Promise<void>;
  restoreWhiteboardRevision: (boardId: string, revision: number) => Promise<void>;
  promoteWhiteboardCardToFact: (boardId: string, nodeId: string, category?: string, summary?: string) => Promise<ProjectFact | null>;
  setSessionActiveWhiteboard: (boardId: string | null) => Promise<void>;
  insertComposerText: (text: string, prepend?: boolean, sessionId?: string) => void;
  clearWhiteboardHighlight: () => void;
  openSessionTab: (sessionId: string) => Promise<void>;
  sessionActivity: Record<string, SessionActivity>;
  seenMessageSeq: Record<string, number>;
  openNotificationSession: (id: string) => Promise<void>;
  openReferencedChat: (projectId: string | null, chat: string, side?: { id: string; title: string },
    jump?: { sessionId: string; messageId: string; seq: number }) => Promise<void>;
  messageJump: { sessionId: string; messageId: string; seq: number } | null;
  activateTab: (tabId: string) => Promise<void>;
  closeTab: (tabId: string) => void;
  openSideChatTab: (parentId: string, sideId: string, title: string) => void;
  setWorkspaceSplit: (tabId: string | null) => void;
  saveNotificationPreferences: (prefs: NotificationPreferences) => Promise<void>;
  resolvePermission: (sessionId: string, requestId: string, optionId: string, pattern?: string) => Promise<void>;
  openProjectWithNativeOrModal: () => Promise<void>;

  init: () => Promise<void>;
  setError: (msg: string) => void;

  forgetRecentProject: (id: string) => Promise<void>;
  selectProject: (projectId: string | null, sessionId?: string | null, preload?: Pick<WorkspaceBootstrap, "sessions" | "chat">) => Promise<void>;
  createAndSelectProject: (rootPath: string, name?: string, signal?: AbortSignal) => Promise<void>;
  cloneAndSelectProject: (source: string, destination: string, signal?: AbortSignal, githubRepository?: string) => Promise<void>;
  openSshProject: (location: import("../types/api").SshProjectLocation, signal?: AbortSignal) => Promise<void>;
  gitInitActiveProject: () => Promise<void>;

  connectSideChat: (sessionId: string) => () => void;
  selectSession: (sessionId: string, preload?: ChatSnapshot) => Promise<void>;
  startSessionDraft: () => void;
  renameSession: (sessionId: string, title: string) => Promise<void>;
  setSessionPinned: (sessionId: string, pinned: boolean) => Promise<void>;
  forkSession: (sessionId: string, throughSeq?: number) => Promise<void>;
  archiveSession: (sessionId: string, archived: boolean) => Promise<void>;
  deleteSessionById: (sessionId: string) => Promise<void>;
  refreshSessionDiff: (summaryOnly?: boolean) => Promise<void>;
  refreshSessionContext: () => Promise<void>;

  loadStorage: () => Promise<void>;
  cleanupStorage: (
    action: "clear_caches" | "delete_archived"
  ) => Promise<StorageCleanupResult>;

  updateAdapterDefaults: (
    adapterId: string,
    payload: { default_model?: string | null; default_effort?: string | null }
  ) => Promise<void>;
  updateMemberConfig: (
    handle: string,
    payload: AccessScope & { active_model?: string | null; active_effort?: string | null }
  ) => Promise<void>;

  sendMessage: (
    content: string,
    opts?: MessageOptions
  ) => Promise<void>;

  saveGlobalPersona: (persona: GlobalPersona) => Promise<void>;
  deleteGlobalPersona: (handle: string) => Promise<void>;
  importSettings: (file: unknown) => Promise<void>;
  selectHarnessProfile: (id: string, profile: "default" | "separate") => Promise<void>;
  stopAll: () => Promise<void>;
  continueHopChain: (chainId: string) => Promise<void>;
  loadTurnEvents: (turnId: string) => Promise<void>;
  loadEarlierTurnEvents: (turnId: string) => Promise<void>;
  setTurnStepsExpanded: (turnId: string, expanded: boolean) => void;

  refreshMemory: () => Promise<void>;
  refreshSkills: () => Promise<void>;
  toggleSkill: (id: string, enabled: boolean) => Promise<void>;
  refreshQuotas: () => Promise<void>;
  refreshHarnessProbes: () => Promise<void>;
  refreshGitStatus: () => Promise<void>;
  refreshQuotasLive: () => Promise<void>;
  retryAdapterCatalogs: () => Promise<void>;
  handleWsEvent: (ev: WsEvent) => void;
}

function streamRevision(message: ChatMessage): number {
  const revision = message.metadata.stream_revision;
  return typeof revision === "number" ? revision : 0;
}

const emptySessionState = {
  activeSession: null,
  workspaceLoadError: null,
  members: [],
  memberOptions: {},
  memberStatuses: {},
  permissionRules: [],
  pendingPermissions: [],
  sessionDiff: null,
  sessionDiffSummary: null,
  sessionDiffStatus: "ready" as const,
  sessionContext: null,
  hopPaused: null,
  messages: [],
  hasOlderMessages: false,
  loadingOlderMessages: false,
  trajectories: [],
  turnEvents: {},
  turnQuestions: {},
  turnEventSnapshots: {},
  turnEventErrors: {},
  turnEventWindows: {},
  turnEventLoading: {},
  expandedTurnSteps: {},
  turnCounters: {},
};

function appendInOrder<T>(items: readonly T[], incoming: T, order: (item: T) => number): T[] {
  const next = [...items, incoming];
  const last = items.at(-1);
  if (last !== undefined && order(last) > order(incoming)) {
    next.sort((left, right) => order(left) - order(right));
  }
  return next;
}

export interface FileLocation { startLine: number; endLine?: number; column?: number }

export type WorkspaceTab =
  | { kind: "session"; id: string; sessionId: string; projectId: string | null; title: string }
  | { kind: "diff"; id: string; sessionId: string; projectId: string | null; title: string }
  | { kind: "file"; id: string; sessionId: string | null; projectId: string | null; path: string; title: string; location?: FileLocation; dirty?: boolean }
  | { kind: "port"; id: string; sessionId: string; port: number; path: string; title: string }
  | { kind: "whiteboard"; id: string; boardId: string; projectId: string | null; sessionId: string | null; title: string }
  | { kind: "side"; id: string; sessionId: string; sideId: string; projectId: string | null; title: string }
  | { kind: "draft"; id: string; projectId: string | null; title: string }
  | {
      kind: "shell";
      id: string;
      sessionId: string;
      projectId: string | null;
      title: string;
      defaultCwd: string;
      shared: boolean;
      members: SessionMember[];
    };

const messageSequence = (message: ChatMessage) => message.seq;
const compareSessions = (a: Session, b: Session) =>
  Number(Boolean(b.pinned)) - Number(Boolean(a.pinned)) || b.updated_at - a.updated_at;

type CachedChat = Pick<AppState, "messages" | "members" | "memberOptions" | "hasOlderMessages" |
  "sessionContext" | "sessionDiffSummary" | "trajectories"> & { activeSession: Session; detailsAt: number };

export const createAppStore = () => create<AppState>((set, get) => {
  let initializing = false;
  let projectRequest = 0;
  let tabActivation = 0;
  let referenceRequest = 0;
  let projectsRequest = 0;
  let sessionsRevision = 0;
  const pendingDraftSessions = new Map<string | null, { session: Session; defaultMaxHops: number }>();
  let sessionRequest = 0;
  let sessionFetch: AbortController | undefined;
  let contextRequest = 0;
  let diffRequest = 0;
  let diffSummaryRequest = 0;
  let memoryRequest = 0;
  let skillsRequest = 0;
  let whiteboardListRequest = 0;
  let whiteboardSelectionRequest = 0;
  let trajectoryRequest = 0;
  let catalogRequest = 0;
  let probeRefresh: Promise<void> | undefined;
  let startupRequest = 0;
  let sessionLoad: { id: string; events: WsEvent[] } | null = null;
  const turnRequests = new Map<string, { promise: Promise<void>; controller: AbortController }>();
  const turnCatchups = new Map<string, { repeat: boolean; controller: AbortController }>();
  const turnWindowVersions = new Map<string, number>();
  let turnGeneration = 0;
  const pendingForks = new Set<string>();
  const recentChats = new Map<string, CachedChat>();
  let detailsAt = 0;

  const rememberChat = (chat: CachedChat) => {
    recentChats.delete(chat.activeSession.id);
    recentChats.set(chat.activeSession.id, chat);
    if (recentChats.size > 6) {
      const oldest = recentChats.keys().next().value;
      if (oldest !== undefined) recentChats.delete(oldest);
    }
  };

  const cacheActiveChat = () => {
    const state = get();
    if (!state.activeSession || state.sessionLoading || state.workspaceLoadError) return;
    const messages: ChatMessage[] = [];
    let remaining = 512 * 1024;
    for (const message of state.messages.slice(-150).reverse()) {
      remaining -= message.content.length * 2 + 1024;
      if (remaining < 0) break;
      messages.push(message);
    }
    if (state.messages.length && !messages.length) return;
    const { activeSession, members, memberOptions, sessionContext, sessionDiffSummary, trajectories } = state;
    rememberChat({
      activeSession, messages: messages.reverse(), members, memberOptions, sessionContext, sessionDiffSummary,
      trajectories, detailsAt, hasOlderMessages: state.hasOlderMessages || messages.length < state.messages.length,
    });
  };

  const clearSession = (sessionLoading: AppState["sessionLoading"] = null, cached?: CachedChat) => {
    cacheActiveChat();
    if (!get().activeProjectId) {
      whiteboardListRequest++;
      whiteboardSelectionRequest++;
      set({ whiteboards: [], activeWhiteboard: null, whiteboardRevisions: [], whiteboardLoading: false,
        whiteboardHighlightedNodeIds: [], whiteboardFocusRequest: null });
    }
    sessionRequest++;
    turnGeneration++;
    for (const { controller } of [...turnRequests.values(), ...turnCatchups.values()]) controller.abort();
    turnWindowVersions.clear();
    sessionFetch?.abort();
    sessionLoad = null;
    get().wsClient?.subscribeTrajectories([]);
    get().wsClient?.setSession(null);
    if (cached) {
      const { detailsAt: cachedDetailsAt, ...preview } = cached;
      detailsAt = cachedDetailsAt;
      set({ ...emptySessionState, ...preview, sessionLoading });
    } else {
      detailsAt = 0;
      set({ ...emptySessionState, sessionLoading });
    }
  };

  const reportError = (error: unknown) =>
    reportInAppError(error);

  const whiteboardInScope = (board: WhiteboardSummary, state = get()) =>
    board.project_id != null
      ? board.project_id === state.activeProjectId
      : state.activeProjectId == null && board.session_id != null && board.session_id === state.activeSession?.id;

  const newerWhiteboard = (candidate: WhiteboardSummary, current: WhiteboardSummary) =>
    candidate.revision > current.revision ||
    (candidate.revision === current.revision && candidate.updated_at >= current.updated_at);

  const turnRequestKey = (turnId: string) =>
    `${turnGeneration}:${turnWindowVersions.get(turnId) ?? 0}:${turnId}`;

  const turnStillExpanded = (turnId: string, key: string, sessionId: string) =>
    key === turnRequestKey(turnId) && get().activeSession?.id === sessionId &&
    expandedTurns(get().expandedTurnSteps).includes(turnId);

  const loadTurnWindow = async (turnId: string, earlier: boolean) => {
    const sessionId = get().activeSession?.id;
    const key = turnRequestKey(turnId);
    if (!sessionId || !turnStillExpanded(turnId, key, sessionId)) return;
    const pending = turnRequests.get(key);
    if (pending) return pending.promise;
    const before = get().turnEvents[turnId]?.[0]?.id;
    if (earlier && before === undefined) return;
    set((state) => ({ turnEventLoading: { ...state.turnEventLoading, [turnId]: true } }));
    const controller = new AbortController();
    const response = api.getTrajectory(turnId, earlier ? { before_id: before } : undefined, controller.signal);
    const request = response.then((page) => {
      if (page.trajectory.session_id !== sessionId || !turnStillExpanded(turnId, key, sessionId)) return;
      set((state) => {
        const old = state.turnEventWindows[turnId];
        const latest = page.events.at(-1)?.id ?? 0;
        const streamed = state.turnEvents[turnId] ?? [];
        const combined = mergeTurnEvents(page.events, earlier ? streamed : streamed.filter((event) => event.id > latest));
        const trimmed = combined.length > MAX_TURN_EVENTS;
        const events = earlier ? combined.slice(0, MAX_TURN_EVENTS) : combined.slice(-MAX_TURN_EVENTS);
        return {
          turnEvents: { ...state.turnEvents, [turnId]: events },
          turnQuestions: mergeQuestions(state.turnQuestions, turnId, page.resolved_questions),
          turnEventErrors: { ...state.turnEventErrors, [turnId]: false },
          turnEventSnapshots: { ...state.turnEventSnapshots, [turnId]: true },
          turnEventWindows: { ...state.turnEventWindows, [turnId]: {
            cursor: Math.max(old?.cursor ?? 0, latest),
            hasOlder: Boolean(page.has_more || (!earlier && trimmed)),
            historical: earlier && Boolean(old?.historical || trimmed),
          }},
        };
      });
    }).catch((error: unknown) => {
      if (turnStillExpanded(turnId, key, sessionId)) {
        set((state) => ({ turnEventErrors: { ...state.turnEventErrors, [turnId]: true } }));
        reportError(error);
      }
    }).finally(() => {
      turnRequests.delete(key);
      if (turnStillExpanded(turnId, key, sessionId)) {
        set((state) => ({ turnEventLoading: { ...state.turnEventLoading, [turnId]: false } }));
      }
    });
    turnRequests.set(key, { promise: request, controller });
    return request;
  };

  const catchUpTurn = async (turnId: string) => {
    const sessionId = get().activeSession?.id;
    const key = turnRequestKey(turnId);
    if (!sessionId || !turnStillExpanded(turnId, key, sessionId)) return;
    const prior = turnCatchups.get(key);
    if (prior) {
      prior.repeat = true;
      return;
    }
    const catchup = { repeat: false, controller: new AbortController() };
    turnCatchups.set(key, catchup);
    try {
      do {
        catchup.repeat = false;
        await turnRequests.get(key)?.promise;
        if (!turnStillExpanded(turnId, key, sessionId)) return;
        if (!get().turnEventSnapshots[turnId]) await loadTurnWindow(turnId, false);
        let cursor = get().turnEventWindows[turnId]?.cursor;
        while (cursor !== undefined && turnStillExpanded(turnId, key, sessionId)) {
          const page = await api.getTrajectory(turnId, { after_id: cursor, omit_total: true }, catchup.controller.signal);
          if (page.trajectory.session_id !== sessionId || !turnStillExpanded(turnId, key, sessionId)) break;
          const next = page.events.at(-1)?.id;
          set((state) => {
            const window = state.turnEventWindows[turnId];
            if (!window) return state;
            const combined = mergeTurnEvents(state.turnEvents[turnId] ?? [], page.events);
            return {
              ...(window.historical ? {} : {
                turnEvents: { ...state.turnEvents, [turnId]: combined.slice(-MAX_TURN_EVENTS) },
              }),
              turnEventWindows: { ...state.turnEventWindows, [turnId]: {
                ...window,
                cursor: Math.max(window.cursor, next ?? 0),
                hasOlder: window.hasOlder || (!window.historical && combined.length > MAX_TURN_EVENTS),
              }},
              turnQuestions: mergeQuestions(state.turnQuestions, turnId, page.resolved_questions),
            };
          });
          if (!page.has_more || next === undefined || next <= cursor) break;
          cursor = next;
        }
      } while (catchup.repeat && turnStillExpanded(turnId, key, sessionId));
    } catch (error) {
      if (turnStillExpanded(turnId, key, sessionId)) reportError(error);
    } finally {
      turnCatchups.delete(key);
    }
  };

  const openAddedProject = async (project: Project, signal?: AbortSignal) => {
    signal?.throwIfAborted();
    set((state) => ({
      projects: [project, ...state.projects.filter((existing) => existing.id !== project.id)],
      folderModalOpen: false,
    }));
    await get().selectProject(project.id);
  };

  const visibleSessions = (projectId: string | null, sessions: Session[]) => {
    const pending = pendingDraftSessions.get(projectId)?.session;
    return pending ? sessions.filter(({ id }) => id !== pending.id) : sessions;
  };

  const markChatSeen = (tab: WorkspaceTab | undefined) => {
    const id = tab?.kind === "side" ? tab.sideId : tab?.kind === "session" ? tab.sessionId : null;
    if (!id) return;
    const state = get();
    const loaded = state.activeSession?.id === id ? state.messages.at(-1)?.seq : undefined;
    const seq = Math.max(state.sessionActivity[id]?.latest_msg_seq ?? 0, loaded ?? 0);
    if (seq > (state.seenMessageSeq[id] ?? 0)) {
      set({ seenMessageSeq: { ...state.seenMessageSeq, [id]: seq } });
    }
  };

  const showTab = (tab: WorkspaceTab, activate = true) => {
    if (activate && get().activeTabId !== tab.id) tabActivation++;
    set((state) => ({
      workspaceTabs: state.workspaceTabs.some(({ id }) => id === tab.id)
        ? state.workspaceTabs.map((item) => item.id === tab.id ? tab : item)
        : [...state.workspaceTabs, tab],
      ...(activate && { activeTabId: tab.id }),
    }));
    if (activate) markChatSeen(tab);
  };

  const showSessionTab = (session: Session, activate = true) => showTab({
    id: `session:${session.id}`, kind: "session", sessionId: session.id,
    projectId: session.project_id, title: session.title,
  }, activate);

  const closeSessionTabs = (sessionId: string) => {
    const tabs = get().workspaceTabs.filter((tab) => "sessionId" in tab && tab.sessionId === sessionId);
    for (const tab of tabs) get().closeTab(tab.id);
  };

  const syncSessionTabs = (session: Session) => {
    const shellId = `shell:${session.id}`;
    const shellActive = get().activeTabId === shellId;
    if (session.archived_at != null && get().workspaceTabs.some(t => t.id === shellId)) {
      set(s => ({ workspaceTabs: s.workspaceTabs.filter(t => t.id !== shellId) }));
      if (shellActive) { showSessionTab(session); void get().activateTab(`session:${session.id}`); }
    }
    if (get().workspaceTabs.some(t => t.id === `session:${session.id}` || t.id === shellId)) {
      set(s => ({ workspaceTabs: s.workspaceTabs.map(t => t.id === shellId ? { ...t, title: `Shell · ${session.title}` }
        : t.id === `session:${session.id}` ? { ...t, title: session.title } : t) }));
    }
  };

  const dropSession = (id: string) => {
    const state = get();
    const lostSession = state.activeSession?.id === id || sessionLoad?.id === id;
    const belongsToSession = (tab: WorkspaceTab) => "sessionId" in tab && tab.sessionId === id
      || tab.kind === "side" && tab.sideId === id;
    const tabs = state.workspaceTabs.filter((tab) => !belongsToSession(tab));
    const lostTab = state.activeTabId === `session:${id}` || state.workspaceTabs.some(t =>
      t.id === state.activeTabId && belongsToSession(t));
    if (lostSession) clearSession();
    recentChats.delete(id);
    for (const image of state.composerDrafts[id]?.images ?? []) URL.revokeObjectURL(image.url);
    const composerDrafts = { ...state.composerDrafts }; delete composerDrafts[id];
    saveComposerModelOverrides(id, {});
    const questionDrafts = Object.fromEntries(Object.entries(state.questionDrafts).filter(([, d]) => d.sessionId !== id));
    for (const [project, pending] of pendingDraftSessions) if (pending.session.id === id) pendingDraftSessions.delete(project);
    const removed = new Set([id, ...state.workspaceTabs.flatMap((tab) =>
      tab.kind === "side" && tab.sessionId === id ? [tab.sideId] : [])]);
    set({ sessions: state.sessions.filter(s => s.id !== id), workspaceTabs: tabs, composerDrafts, questionDrafts,
      sessionActivity: Object.fromEntries(Object.entries(state.sessionActivity).filter(([id]) => !removed.has(id))),
      seenMessageSeq: Object.fromEntries(Object.entries(state.seenMessageSeq).filter(([id]) => !removed.has(id))),
      ...(state.splitWorkspaceTabId && !tabs.some((tab) => tab.id === state.splitWorkspaceTabId) ? { splitWorkspaceTabId: null } : {}),
      ...(lostTab && { activeTabId: null }) });
    if (lostTab) {
      const next = tabs.at(-1);
      if (next) void get().activateTab(next.id);
      else get().startSessionDraft();
    }
  };
  const refreshProjects = async () => {
    const version = ++projectsRequest;
    const { projects } = await api.listProjects();
    if (version !== projectsRequest) return;
    set({ projects });
    const current = get().activeProjectId;
    if (current && !projects.some(p => p.id === current)) await get().selectProject(null);
  };
  // An event received while an HTTP snapshot is in flight takes precedence.
  const latestList = async (project: string | null) => {
    let version;
    let list;
    do {
      version = sessionsRevision;
      list = project ? await api.listSessions(project, true) : await api.listStandaloneSessions(true);
    } while (version !== sessionsRevision);
    if (list.activity_summary?.length) set((state) => ({
      sessionActivity: { ...state.sessionActivity, ...Object.fromEntries(list.activity_summary!.map((activity) =>
        [activity.session_id, activity])) },
    }));
    return visibleSessions(project, list.sessions);
  };
  const reconcile = async () => {
    const request = projectRequest;
    const selected = sessionRequest;
    const activeProject = get().activeProjectId;
    const visibleTabs = get().workspaceTabs;
    const projects = new Set([activeProject, ...visibleTabs.flatMap(t => "projectId" in t ? [t.projectId] : [])]);
    await Promise.all([refreshProjects(), ...Array.from(projects, async project => {
      const previous = project === activeProject ? get().sessions.map(s => s.id) : [];
      const current = get().activeSession;
      if (project === activeProject && current) previous.push(current.id);
      const rows = await latestList(project);
      if (request !== projectRequest) return;
      const ids = new Set(rows.map(s => s.id));
      for (const tab of visibleTabs) if ("sessionId" in tab && tab.sessionId && "projectId" in tab && tab.projectId === project) previous.push(tab.sessionId);
      for (const id of new Set(previous)) if (!ids.has(id)) dropSession(id);
      if (project === get().activeProjectId) set({ sessions: rows });
      for (const session of rows) {
        if (visibleTabs.some(t => "sessionId" in t && t.sessionId === session.id)) {
          syncSessionTabs(session);
        }
      }
    })]);
    const id = sessionLoad?.id ?? get().activeSession?.id;
    if (request === projectRequest && selected === sessionRequest && id) await get().selectSession(id);
    if (request === projectRequest && get().activeWhiteboard) await get().loadWhiteboards();
  };

  return {
    remoteAccess: false,
    previewPortRanges: [],
    authRequired: false,
    authenticated: true,
    bootstrapping: true,
    startupFailed: false,
    startupPhase: "connecting",
    startupTasks: [],
    gitStatus: null,

    theme: getInitialTheme(),
    systemDarkTheme: getInitialSystemDarkTheme(),
    checkMessageSpelling: getInitialMessageSpelling(),
    editorFontSize: getInitialEditorFontSize(),
    editorAutoSave: getInitialEditorAutoSave(),
    sidebarCollapsed: false,
    folderModalOpen: false,
    projectPickerMode: "open",
    settingsOpen: false,
    settingsSection: "harnesses",
    memoryModalOpen: false,
    importModalOpen: false,
    diffModalOpen: false,
    workspaceTabs: [],
    activeTabId: null,
    messageJump: null,
    sessionActivity: {},
    seenMessageSeq: {},
    pickingFolder: false,
    quotasRefreshing: false,
    notificationPreferences: { enabled: false, approval_requests: false, turn_completions: false },

    adapters: {},
    adapterCatalogs: {},
    adapterDefaults: {},
    globalPersonas: [],
    savedProfiles: [],
    probes: [],
    quotas: {},

    projects: [],
    activeProjectId: null,
    sessions: [],
    deletingSessionIds: [],
    activeSession: null,
    composerDrafts: {},
    questionDrafts: {},
    setQuestionDraftValue: (sessionId, questionId, field, value) => set((state) => ({
      questionDrafts: {
        ...state.questionDrafts,
        [questionId]: { sessionId, values: { ...state.questionDrafts[questionId]?.values, [field]: value } },
      },
    })),
    updateComposerDraft: (key, update) => set((state) => {
      const draft = state.composerDrafts[key] ?? { ...EMPTY_COMPOSER_DRAFT, modelOverrides: readComposerModelOverrides(key) };
      const patch = update(draft);
      if (patch.modelOverrides) saveComposerModelOverrides(key, patch.modelOverrides);
      return { composerDrafts: { ...state.composerDrafts, [key]: { ...draft, ...patch } } };
    }),
    sessionLoading: null,
    workspaceLoadError: null,
    members: [],
    memberOptions: {},
    memberStatuses: {},
    sessionBaseBehind: {},
    sessionBaseProgress: {},
    sketchboardPlanRuns: {},
    permissionRules: [],
    pendingPermissions: [],
    sessionDiff: null,
    sessionDiffSummary: null,
    sessionDiffStatus: "ready",
    sessionContext: null,
    hopPaused: null,

    messages: [],
    hasOlderMessages: false,
    loadingOlderMessages: false,
    trajectories: [],
    turnEvents: {},
    turnQuestions: {},
    turnEventSnapshots: {},
    turnEventErrors: {},
    turnEventWindows: {},
    turnEventLoading: {},
    expandedTurnSteps: {},
    turnCounters: {},


    memoryJobs: [],
    memoryFacts: [],
    whiteboards: [],
    activeWhiteboard: null,
    whiteboardRevisions: [],
    whiteboardLoading: false,
    whiteboardIncludeArchived: false,
    whiteboardSplitOpen: false,
    splitWorkspaceTabId: null,
    whiteboardSplitWidthPct: 46,
    whiteboardHighlightedNodeIds: [],
    whiteboardFocusRequest: null,
    composerFocusKey: null,
    storageSummary: null,
    storageLoading: false,
    skills: [],
    skillsDir: "",
    skillsLoading: false,
    wsClient: null,
    wsStatus: "connecting",
    availableUpdate: null,

    setTheme: (theme) => {
      applyThemeToDom(theme, get().systemDarkTheme);
      set({ theme });
    },
    setSystemDarkTheme: (darkTheme) => {
      if (!VALID_DARK_THEMES.includes(darkTheme)) return;
      try {
        window.localStorage.setItem("mh_system_dark_theme", darkTheme);
      } catch {
        // ignore storage access issues
      }
      set({ systemDarkTheme: darkTheme });
      if (get().theme === "system") applyThemeToDom("system", darkTheme);
    },
    setCheckMessageSpelling: (enabled) => {
      try {
        window.localStorage.setItem("mh_check_message_spelling", String(enabled));
      } catch {
        // The preference still applies for this app session.
      }
      set({ checkMessageSpelling: enabled });
    },
    setEditorFontSize: (size) => {
      const clamped = clampEditorFontSize(size);
      try {
        window.localStorage.setItem("mh_editor_font_size", String(clamped));
      } catch {
        // ignore storage access issues
      }
      set({ editorFontSize: clamped });
    },
    setEditorAutoSave: (enabled) => {
      try {
        window.localStorage.setItem("mh_editor_auto_save", enabled ? "true" : "false");
      } catch {
        // ignore storage access issues
      }
      set({ editorAutoSave: enabled });
    },
    toggleSidebar: () => set((s) => ({ sidebarCollapsed: !s.sidebarCollapsed })),
    setFolderModalOpen: (open, mode = "open") => set({ folderModalOpen: open, projectPickerMode: mode }),
    setSettingsOpen: (open) => set({ settingsOpen: open }),
    setImportModalOpen: (open) => set({ importModalOpen: open }),
    setSettingsSection: (section) => set({ settingsSection: section }),
    setMemoryModalOpen: (open) => set({ memoryModalOpen: open }),
    setDiffModalOpen: (open) => {
      const session = get().activeSession;
      if (!open) {
        set({ diffModalOpen: false });
        if (session) get().closeTab(`diff:${session.id}`);
        return;
      }
      if (!session) return;
      showTab({ kind: "diff", id: `diff:${session.id}`, title: "Review changes", projectId: session.project_id, sessionId: session.id });
      void get().refreshSessionDiff();
    },
    openFileTab: (sessionId, path, location) => {
      set({ diffModalOpen: false });
      const { activeSession, activeProjectId } = get();
      const projectId = activeSession?.id === sessionId ? activeSession.project_id : activeProjectId;
      const id = `file:${sessionId}:${path}`;
      const existing = get().workspaceTabs.find((tab) => tab.kind === "file" && tab.id === id);
      const dirty = existing?.kind === "file" && existing.dirty;
      showTab({ id, kind: "file", sessionId, projectId, path, location, dirty,
        title: path.split(/[\\/]/).pop() || path });
    },
    openProjectFileTab: (projectId, path, location) => {
      set({ diffModalOpen: false });
      const id = `file:project:${projectId}:${path}`;
      showTab({ id, kind: "file", sessionId: null, projectId, path, location,
        title: path.split(/[\\/]/).pop() || path });
    },
    setFileDirty: (sessionId, path, dirty) => {
      set((state) => ({ workspaceTabs: state.workspaceTabs.map((tab) => tab.kind === "file" &&
        tab.sessionId === sessionId && tab.path === path && tab.dirty !== dirty ? { ...tab, dirty } : tab) }));
    },
    openPortPreviewTab: (sessionId, port, path) => {
      showTab({ id: `port:${sessionId}:${port}:${path}`, kind: "port", sessionId, port, path, title: `Port ${port} preview` });
    },
    openShellTab: () => {
      const { activeSession, members, projects, sessionLoading, workspaceLoadError, workspaceTabs } = get();
      if (!activeSession || sessionLoading || workspaceLoadError || activeSession.archived_at != null) return;
      const id = `shell:${activeSession.id}`;
      if (workspaceTabs.some((tab) => tab.id === id)) {
        set({ activeTabId: id });
        return;
      }
      const project = projects.find((item) => item.id === activeSession.project_id);
      showTab({
        kind: "shell", id, sessionId: activeSession.id, projectId: activeSession.project_id,
        title: `Shell · ${activeSession.title}`,
        defaultCwd: activeSession.integration_wt_path ?? project?.root_path ?? ".",
        shared: activeSession.isolation_mode === "shared_cwd",
        members,
      });
    },
    openWhiteboardTab: async (boardId) => {
      await get().openWhiteboard({ boardId, preferSplit: false });
    },
    openWhiteboard: async (opts) => {
      const state = get();
      const targetId = opts?.boardId ?? state.activeWhiteboard?.id ?? state.activeSession?.active_whiteboard_id ?? state.whiteboards[0]?.id;
      if (!targetId) {
        await get().loadWhiteboards();
      }
      const nextId = opts?.boardId ?? get().activeWhiteboard?.id ?? get().activeSession?.active_whiteboard_id ?? get().whiteboards[0]?.id;
      if (nextId && get().activeWhiteboard?.id !== nextId) {
        await get().selectWhiteboard(nextId);
      }
      const board = get().activeWhiteboard;
      if (!board || !whiteboardInScope(board) || (opts?.boardId && board.id !== opts.boardId)) return;
      const wide = typeof window !== "undefined" && window.innerWidth >= 1024;
      const canSplit = wide && (get().activeSession !== null || get().activeProjectId !== null);
      const useSplit = opts?.preferSplit === true && canSplit;
      if (useSplit) {
        const active = get().workspaceTabs.find((t) => t.id === get().activeTabId);
        if (active && active.kind !== "session" && active.kind !== "draft" && get().activeSession) {
          showSessionTab(get().activeSession!);
        }
        set({ whiteboardSplitOpen: true, splitWorkspaceTabId: null });
      } else {
        set({ whiteboardSplitOpen: false });
        showTab({
          id: `whiteboard:${board.id}`,
          kind: "whiteboard",
          boardId: board.id,
          projectId: board.project_id ?? null,
          sessionId: board.session_id ?? null,
          title: board.title,
        });
      }
      if (opts?.focusNodeIds?.length) {
        const seq = (get().whiteboardFocusRequest?.seq ?? 0) + 1;
        set({
          whiteboardFocusRequest: { boardId: board.id, nodeIds: opts.focusNodeIds, seq },
          whiteboardHighlightedNodeIds: opts.focusNodeIds,
        });
        window.setTimeout(() => {
          if (get().whiteboardFocusRequest?.seq === seq) {
            set({ whiteboardHighlightedNodeIds: [] });
          }
        }, 4200);
      }
    },
    toggleWhiteboardWorkspace: () => get().openWhiteboard(),
    setWhiteboardSplitOpen: (open) => set({ whiteboardSplitOpen: open }),
    setWhiteboardSplitWidthPct: (pct) => set({ whiteboardSplitWidthPct: Math.min(68, Math.max(28, Math.round(pct))) }),
    loadWhiteboards: async (opts) => {
      const request = ++whiteboardListRequest;
      const selection = whiteboardSelectionRequest;
      const state = get();
      const includeArchived = opts?.includeArchived ?? state.whiteboardIncludeArchived;
      const pid = state.activeProjectId;
      const sid = state.activeSession?.id ?? null;
      if (!pid && !sid) {
        set({ whiteboards: [], activeWhiteboard: null, whiteboardRevisions: [], whiteboardLoading: false });
        return;
      }
      set({ whiteboardLoading: true, whiteboardIncludeArchived: includeArchived });
      try {
        const res = pid
          ? await api.listProjectWhiteboards(pid, includeArchived)
          : await api.listSessionWhiteboards(sid!, includeArchived);
        if (request !== whiteboardListRequest || get().activeProjectId !== pid || (!pid && get().activeSession?.id !== sid)) return;
        const currentBoards = new Map(get().whiteboards.map((board) => [board.id, board]));
        const list = res.whiteboards.map((board) => {
          const current = currentBoards.get(board.id);
          return current && !newerWhiteboard(board, current) ? current : board;
        });
        set({ whiteboards: list });
        if (selection !== whiteboardSelectionRequest) return;
        const currentId = get().activeWhiteboard?.id;
        const tab = get().workspaceTabs.find((tab) => tab.id === get().activeTabId);
        if (tab?.kind === "whiteboard" && currentId === tab.boardId && !list.some((board) => board.id === currentId)) {
          get().closeTab(tab.id);
          return;
        }
        const targetId = opts?.selectBoardId && list.some((b) => b.id === opts.selectBoardId)
          ? opts.selectBoardId
          : currentId && list.some((b) => b.id === currentId)
            ? currentId
            : state.activeSession?.active_whiteboard_id && list.some((b) => b.id === state.activeSession?.active_whiteboard_id)
              ? state.activeSession.active_whiteboard_id
              : list[0]?.id ?? null;
        if (targetId) {
          await get().selectWhiteboard(targetId);
        } else {
          set({ activeWhiteboard: null, whiteboardRevisions: [] });
        }
      } catch (error) {
        if (request === whiteboardListRequest) reportError(error);
      } finally {
        if (request === whiteboardListRequest && selection === whiteboardSelectionRequest) {
          set({ whiteboardLoading: false });
        }
      }
    },
    selectWhiteboard: async (boardId) => {
      const request = ++whiteboardSelectionRequest;
      set({ whiteboardLoading: true });
      try {
        const { whiteboard } = await api.getWhiteboard(boardId);
        if (request !== whiteboardSelectionRequest || !whiteboardInScope(whiteboard)) return;
        const current = get().activeWhiteboard;
        if (current?.id === boardId && !newerWhiteboard(whiteboard, current)) return;
        set((s) => ({
          activeWhiteboard: whiteboard,
          ...(s.activeWhiteboard?.id !== boardId ? { whiteboardRevisions: [], whiteboardHighlightedNodeIds: [] } : {}),
          whiteboards: s.whiteboards.some((b) => b.id === whiteboard.id)
            ? s.whiteboards.map((b) => (b.id === whiteboard.id ? whiteboard : b))
            : [whiteboard, ...s.whiteboards],
          workspaceTabs: s.workspaceTabs.map((t) =>
            t.kind === "whiteboard" && t.boardId === whiteboard.id ? { ...t, title: whiteboard.title } : t
          ),
        }));
      } catch (error) {
        if (request === whiteboardSelectionRequest) reportError(error);
      } finally {
        if (request === whiteboardSelectionRequest) set({ whiteboardLoading: false });
      }
    },
    createWhiteboard: async (title, description = "", setActiveForSession = true) => {
      const { activeProjectId, activeSession } = get();
      if (!activeProjectId && !activeSession) return null;
      const res = activeSession
        ? await api.createSessionWhiteboard(activeSession.id, title, description, setActiveForSession)
        : await api.createProjectWhiteboard(activeProjectId!, title, description);
      const created = res.whiteboard;
      if (!whiteboardInScope(created)) return null;
      whiteboardSelectionRequest++;
      set((s) => ({
        whiteboards: [created, ...s.whiteboards.filter((b) => b.id !== created.id)],
        activeWhiteboard: created,
        whiteboardLoading: false,
        whiteboardRevisions: [],
        whiteboardHighlightedNodeIds: [],
        ...(activeSession && setActiveForSession && s.activeSession?.id === activeSession.id
          ? { activeSession: { ...s.activeSession, active_whiteboard_id: created.id } }
          : {}),
      }));
      return created;
    },
    mutateWhiteboard: async (boardId, ops, expectedRevision) => {
      const currentRev = expectedRevision ?? (get().activeWhiteboard?.id === boardId ? get().activeWhiteboard?.revision : undefined);
      try {
        const res = await api.mutateWhiteboard(boardId, ops, currentRev);
        set((s) => ({
          activeWhiteboard: s.activeWhiteboard?.id === boardId && newerWhiteboard(res.whiteboard, s.activeWhiteboard)
            ? res.whiteboard : s.activeWhiteboard,
          whiteboards: s.whiteboards.map((b) => (b.id === boardId && newerWhiteboard(res.whiteboard, b) ? res.whiteboard : b)),
          whiteboardRevisions: res.revision_entry.id > 0 && s.whiteboardRevisions[0]?.board_id === boardId
            ? [res.revision_entry, ...s.whiteboardRevisions.filter((entry) => entry.revision !== res.revision_entry.revision)].slice(0, 50)
            : s.whiteboardRevisions,
        }));
        return res.whiteboard;
      } catch (error) {
        if (error instanceof Error && "status" in error && (error as { status?: number }).status === 409) {
          notifyInApp("Whiteboard updated concurrently — refreshed latest version.", "warning");
          if (get().activeWhiteboard?.id === boardId) await get().selectWhiteboard(boardId);
          return null;
        }
        throw error;
      }
    },
    updateWhiteboardMeta: async (boardId, patch) => {
      const { whiteboard } = await api.patchWhiteboard(boardId, patch);
      set((s) => ({
        whiteboards: s.whiteboardIncludeArchived || whiteboard.archived_at == null
          ? s.whiteboards.map((b) => (b.id === boardId ? whiteboard : b))
          : s.whiteboards.filter((b) => b.id !== boardId),
        activeWhiteboard: s.activeWhiteboard?.id === boardId ? whiteboard : s.activeWhiteboard,
        workspaceTabs: s.workspaceTabs.map((t) =>
          t.kind === "whiteboard" && t.boardId === boardId ? { ...t, title: whiteboard.title } : t
        ),
      }));
      if (patch.archived && get().activeWhiteboard?.id === boardId && !get().whiteboardIncludeArchived) {
        await get().loadWhiteboards();
      }
    },
    deleteWhiteboard: async (boardId) => {
      await api.deleteWhiteboard(boardId);
      get().closeTab(`whiteboard:${boardId}`);
      set((s) => ({
        whiteboards: s.whiteboards.filter((b) => b.id !== boardId),
        activeWhiteboard: s.activeWhiteboard?.id === boardId ? null : s.activeWhiteboard,
        ...(s.activeSession?.active_whiteboard_id === boardId
          ? { activeSession: { ...s.activeSession, active_whiteboard_id: null } }
          : {}),
      }));
      await get().loadWhiteboards();
    },
    loadWhiteboardRevisions: async (boardId) => {
      const { revisions } = await api.listWhiteboardRevisions(boardId);
      if (get().activeWhiteboard?.id === boardId) set({ whiteboardRevisions: revisions });
    },
    restoreWhiteboardRevision: async (boardId, revision) => {
      const { whiteboard, revision_entry } = await api.restoreWhiteboardRevision(boardId, revision);
      set((s) => ({
        activeWhiteboard: s.activeWhiteboard?.id === boardId && newerWhiteboard(whiteboard, s.activeWhiteboard)
          ? whiteboard : s.activeWhiteboard,
        whiteboards: s.whiteboards.map((b) => (b.id === boardId && newerWhiteboard(whiteboard, b) ? whiteboard : b)),
        whiteboardRevisions: s.activeWhiteboard?.id === boardId
          ? [revision_entry, ...s.whiteboardRevisions].slice(0, 50)
          : s.whiteboardRevisions,
      }));
      notifyInApp(`Restored whiteboard to revision ${revision}.`, "success");
    },
    promoteWhiteboardCardToFact: async (boardId, nodeId, category, summary) => {
      const { fact } = await api.promoteWhiteboardNodeToFact(boardId, nodeId, { category, summary });
      get().handleWsEvent({ type: "memory.fact_updated", fact });
      notifyInApp("Saved to Project Memory facts.", "success");
      return fact;
    },
    setSessionActiveWhiteboard: async (boardId) => {
      const sid = get().activeSession?.id;
      if (!sid) return;
      const { session } = await api.patchSession(sid, { active_whiteboard_id: boardId });
      set((s) => ({
        sessions: s.sessions.map((item) => (item.id === session.id ? session : item)),
        activeSession: s.activeSession?.id === session.id ? session : s.activeSession,
      }));
      notifyInApp(boardId ? "Focused board for this session." : "Cleared session board focus.", "success");
    },
    insertComposerText: (text, prepend, sessionId) => {
      const state = get();
      const activeKey = composerDraftKey(state.activeSession?.id, state.activeProjectId);
      const key = sessionId ?? activeKey;
      state.updateComposerDraft(key, ({ text: draft }) => {
        if (prepend) {
          const prefix = text.trim();
          return draft.trim().split(/\s+/, 1)[0] === prefix ? {} : { text: `${prefix} ${draft.trimStart()}` };
        }
        const existing = draft.trimEnd();
        return { text: existing ? `${existing}\n${text}` : text };
      });
      if (key === activeKey) set({ composerFocusKey: key });
    },
    clearWhiteboardHighlight: () => set({ whiteboardHighlightedNodeIds: [] }),
    openSessionTab: async (sessionId) => {
      const active = get().activeSession;
      if (active?.id === sessionId) {
        showSessionTab(active);
      } else {
        await get().selectSession(sessionId);
      }
    },
    openNotificationSession: async (id) => {
      const request = ++referenceRequest;
      const [tab, project, chat] = [tabActivation, projectRequest, sessionRequest];
      const session = await api.sessionReference(id);
      if (request !== referenceRequest || tab !== tabActivation || project !== projectRequest || chat !== sessionRequest) return;
      await get().openReferencedChat(session.project_id, session.side_chat_parent_id ?? id,
        session.side_chat_parent_id ? { id, title: session.title } : undefined);
    },
    openReferencedChat: async (projectId, chat, side, jump) => {
      const request = ++referenceRequest;
      const opened = get().activeProjectId !== projectId ? get().selectProject(projectId, chat) : get().openSessionTab(chat);
      const [tab, project] = [tabActivation, projectRequest];
      await opened;
      const state = get();
      if (request !== referenceRequest || tab !== tabActivation || project !== projectRequest ||
          state.activeProjectId !== projectId || state.activeSession?.id !== chat ||
          state.activeTabId !== `session:${chat}` || state.workspaceLoadError) return;
      if (side) state.openSideChatTab(chat, side.id, side.title);
      if (jump) set({ messageJump: jump });
    },
    activateTab: async (tabId) => {
      const tab = get().workspaceTabs.find(({ id }) => id === tabId);
      if (!tab) return;
      const activation = ++tabActivation;
      set({ activeTabId: tabId });
      markChatSeen(tab);
      if (tab.kind === "session") {
        if (get().activeProjectId !== tab.projectId) await get().selectProject(tab.projectId, tab.sessionId);
        else if (get().activeSession?.id !== tab.sessionId) await get().selectSession(tab.sessionId);
      } else if (tab.kind === "diff") {
        if (get().activeProjectId !== tab.projectId) await get().selectProject(tab.projectId, tab.sessionId);
        else if (get().activeSession?.id !== tab.sessionId) await get().selectSession(tab.sessionId);
        if (activation === tabActivation && get().activeSession?.id === tab.sessionId &&
            get().workspaceTabs.some(({ id }) => id === tabId)) {
          set({ activeTabId: tab.id });
          if (tab.kind === "diff") void get().refreshSessionDiff();
        }
      } else if (tab.kind === "draft") {
        if (get().activeProjectId !== tab.projectId) await get().selectProject(tab.projectId, null);
        else get().startSessionDraft();
      } else if (tab.kind === "whiteboard") {
        set({ whiteboardSplitOpen: false });
        if (get().activeProjectId !== tab.projectId) {
          await get().selectProject(tab.projectId, tab.sessionId ?? undefined);
        } else if (!tab.projectId && tab.sessionId && get().activeSession?.id !== tab.sessionId) {
          await get().selectSession(tab.sessionId);
        }
        if (activation !== tabActivation || !get().workspaceTabs.some(({ id }) => id === tabId)) return;
        await get().selectWhiteboard(tab.boardId);
        if (activation === tabActivation && get().activeWhiteboard?.id === tab.boardId &&
            get().workspaceTabs.some(({ id }) => id === tabId)) {
          set({ activeTabId: tabId });
        }
      }
    },
    openSideChatTab: (parentId, sideId, title) => {
      if (get().splitWorkspaceTabId === `side:${sideId}`) set({ splitWorkspaceTabId: null });
      showTab({ kind: "side", id: `side:${sideId}`, sideId, sessionId: parentId,
        projectId: get().activeProjectId, title });
    },
    setWorkspaceSplit: (tabId) => {
      if (!tabId) { set({ splitWorkspaceTabId: null }); return; }
      const tab = get().workspaceTabs.find((candidate) => candidate.id === tabId);
      if (!tab || (tab.kind !== "shell" && tab.kind !== "side" && tab.kind !== "diff") || window.innerWidth < 1024) return;
      set({ splitWorkspaceTabId: tabId, whiteboardSplitOpen: false });
      void get().openSessionTab(tab.sessionId);
    },
    closeTab: async (tabId) => {
      const candidate = get().workspaceTabs.find(({ id }) => id === tabId);
      if (candidate?.kind === "file" && candidate.dirty && !await confirm({
        title: `Discard unsaved changes to ${candidate.title}?`,
        body: "Closing this tab clears the unsaved draft.",
        confirmLabel: "Discard changes",
        tone: "danger",
      })) return;
      const { workspaceTabs, activeTabId } = get();
      const index = workspaceTabs.findIndex(({ id }) => id === tabId);
      if (index < 0) return;
      const tab = workspaceTabs[index];
      if (tab.kind === "draft") {
        const key = composerDraftKey(undefined, tab.projectId);
        const draft = get().composerDrafts[key];
        if (draft?.sending) {
          notifyInApp("Wait for the message to finish sending before closing this draft.", "info");
          return;
        }
        for (const image of draft?.images ?? []) URL.revokeObjectURL(image.url);
        const pending = pendingDraftSessions.get(tab.projectId)?.session;
        pendingDraftSessions.delete(tab.projectId);
        set((state) => {
          const composerDrafts = { ...state.composerDrafts };
          delete composerDrafts[key];
          const sessions = pending && tab.projectId === state.activeProjectId
            ? [pending, ...state.sessions.filter((session) => session.id !== pending.id)].sort(compareSessions)
            : state.sessions;
          return { composerDrafts, sessions };
        });
      }
      const remaining = workspaceTabs.filter(({ id }) => id !== tabId);
      set({ workspaceTabs: remaining, ...(get().splitWorkspaceTabId === tabId ? { splitWorkspaceTabId: null } : {}) });
      if (activeTabId !== tabId) return;
      const next = remaining[Math.min(index, remaining.length - 1)];
      if (next) void get().activateTab(next.id);
      else {
        clearSession();
        set({ activeTabId: null });
      }
    },
    saveNotificationPreferences: async (prefs) => {
      set({ notificationPreferences: await api.saveNotificationPreferences(prefs) });
    },
    resolvePermission: async (sessionId, requestId, optionId, pattern) => {
      await api.resolvePermission(sessionId, requestId, optionId, pattern);
      get().handleWsEvent({ type: "permission.resolved", session_id: sessionId, request_id: requestId, decision: "resolved" });
    },

    openProjectWithNativeOrModal: async () => {
      const desktop = window.metaHarnessDesktop;
      if (!desktop?.selectProjectFolder) {
        get().setFolderModalOpen(true);
        return;
      }
      if (get().pickingFolder) return;
      set({ pickingFolder: true });
      try {
        const path = await desktop.selectProjectFolder();
        if (path) await get().createAndSelectProject(path);
      } catch (error) {
        reportError(error);
      } finally {
        set({ pickingFolder: false });
      }
    },

    setError: (message) => notifyInApp(message, "error"),

    init: async () => {
      if (initializing) return;
      initializing = true;
      const startup = ++startupRequest;
      recentChats.clear();
      set({ bootstrapping: true, startupFailed: false, startupPhase: "connecting", startupTasks: [] });
      const finish = (task: StartupTask) => {
        if (startup === startupRequest) {
          set((state) => ({ startupTasks: state.startupTasks.filter((pending) => pending !== task) }));
        }
      };
      applyThemeToDom(get().theme, get().systemDarkTheme);
      try {
        const urlParams = new URLSearchParams(window.location.search);
        const fragment = new URLSearchParams(window.location.hash.slice(1));
        const tokenParam = fragment.get("token") ?? urlParams.get("token");
        if (tokenParam !== null) {
          urlParams.delete("token");
          const hasPairingFragment = fragment.has("token");
          fragment.delete("token");
          const hash = hasPairingFragment ? (fragment.size ? `#${fragment}` : "") : window.location.hash;
          const cleanUrl =
            window.location.pathname +
            (urlParams.toString() ? `?${urlParams.toString()}` : "");
          window.history.replaceState({}, "", cleanUrl + hash);
          if (tokenParam) await api.createAuthSession(tokenParam);
        }

        const auth = await api.authStatus(true);
        set({ remoteAccess: auth.remote === true, previewPortRanges: auth.preview_port_ranges ?? [] });
        if (auth.required && !auth.authenticated) {
          set({
            authRequired: true,
            authenticated: false,
            bootstrapping: false,
          });
          return;
        }

        set({ startupPhase: "detecting" });
        void api.notificationPreferences().then((prefs) => {
          if (startup === startupRequest) set({ notificationPreferences: prefs });
        }).catch(() => undefined);
        const workspace = auth.workspace;
        const [adaptersRes, probeRes, projRes] = workspace ? [workspace.adapters, { probes: workspace.probes }, { projects: workspace.projects }] : await Promise.all([
          api.listAdapters(false, true),
          api.probeAdapters(),
          api.listProjects(),
        ]);

        get().wsClient?.disconnect();
        const ws = new WsHubClient(
          (ev) => get().handleWsEvent(ev),
          () => { void reconcile().catch(reportError); },
          () => {
            clearSession();
            recentChats.clear();
            pendingDraftSessions.clear();
            pendingForks.clear();
            tabActivation++;
            projectRequest++;
            projectsRequest++;
            sessionsRevision++;
            catalogRequest++;
            contextRequest++;
            diffRequest++;
            memoryRequest++;
            whiteboardListRequest++;
            whiteboardSelectionRequest++;
            skillsRequest++;
            for (const draft of Object.values(get().composerDrafts)) {
              for (const image of draft.images) URL.revokeObjectURL(image.url);
            }
            set({
              authenticated: false, authRequired: true, previewPortRanges: [], wsClient: null,
              projects: [], activeProjectId: null, sessions: [], deletingSessionIds: [],
              workspaceTabs: [], activeTabId: null, splitWorkspaceTabId: null, messageJump: null, sessionActivity: {}, seenMessageSeq: {},
              whiteboards: [], activeWhiteboard: null, whiteboardRevisions: [],
              whiteboardLoading: false, whiteboardSplitOpen: false,
              whiteboardHighlightedNodeIds: [], whiteboardFocusRequest: null,
              memoryJobs: [], memoryFacts: [], skills: [], skillsDir: "", skillsLoading: false,
              composerDrafts: {}, questionDrafts: {}, composerFocusKey: null,
              folderModalOpen: false, pickingFolder: false, settingsOpen: false,
              memoryModalOpen: false, diffModalOpen: false, storageSummary: null,
              adapterCatalogs: {}, adapterDefaults: {}, globalPersonas: [], savedProfiles: [],
            });
            notifyInApp("Session ended. Sign in again.", "warning");
          },
          (turnIds) => { for (const id of turnIds) void catchUpTurn(id); },
          (wsStatus) => set({ wsStatus }),
        );
        ws.connect(null);

        set({
          authRequired: auth.required,
          authenticated: true,
          sessionActivity: Object.fromEntries((workspace?.activity_summary ?? []).map((entry) => [entry.session_id, entry])) ,
          bootstrapping: false,
          gitStatus: typeof workspace?.git_available === "boolean"
            ? { git_available: workspace.git_available, git_version: workspace.git_version ?? null, ...(workspace.git_inconclusive && { git_inconclusive: true }) }
            : null,
          startupTasks: probeRes.probes.some((probe) => probe.installed)
            ? ["workspace", "models", "quota"]
            : ["workspace"],
          adapters: adaptersRes.adapters,
          adapterCatalogs: adaptersRes.catalogs ?? {},
          adapterDefaults: adaptersRes.defaults ?? {},
          globalPersonas: adaptersRes.global_personas ?? [],
          savedProfiles: adaptersRes.saved_profiles ?? [],
          probes: probeRes.probes,
          projects: projRes.projects,
          wsClient: ws,
        });

        void get().refreshQuotas()
          .catch((error: unknown) => { if (startup === startupRequest) reportError(error); })
          .finally(() => finish("quota"));
        const request = ++catalogRequest;
        void api.listAdapters().then(({ catalogs, probes }) => {
          if (request !== catalogRequest) return;
          set({
            adapterCatalogs: catalogs ?? get().adapterCatalogs,
            probes: probes ?? get().probes,
          });
        }).catch(() => undefined).finally(() => finish("models"));

        const jobProject = urlParams.get("job_project");
        const jobSession = urlParams.get("job_session");
        if (jobProject && projRes.projects.some(project => project.id === jobProject)) {
          await get().selectProject(jobProject, jobSession || undefined);
          if (!jobSession) set({ settingsOpen: true, settingsSection: "jobs" });
        } else if (workspace) {
          await get().selectProject(workspace.project_id, workspace.chat?.session.id, workspace);
        } else {
          await get().selectProject(projRes.projects.find(p => p.in_recents !== false)?.id ?? null);
        }
        finish("workspace");
      } catch (e) {
        const auth = await api.authStatus().catch(() => null);
        set({
          bootstrapping: false,
          startupFailed: !(auth?.required && !auth.authenticated),
          startupTasks: [],
          ...(auth && { authRequired: auth.required, authenticated: auth.authenticated, remoteAccess: auth.remote === true }),
        });
        reportInAppError(e);
      } finally {
        initializing = false;
      }
    },

    forgetRecentProject: async (id) => {
      await api.forgetRecentProject(id);
      set(s => ({ projects: s.projects.map(p => p.id === id ? { ...p, in_recents: false } : p) }));
    },
    selectProject: async (projectId, sessionId, preload) => {
      const request = ++projectRequest;
      clearSession({ sessionId: null });
      const selection = sessionRequest;
      const tabId = sessionId ? `session:${sessionId}` : null;
      set({ activeProjectId: projectId, activeTabId: tabId,
        sessions: [], memoryJobs: [], memoryFacts: [], whiteboards: [], activeWhiteboard: null, whiteboardRevisions: [], skills: [], skillsLoading: true });
      void get().refreshSkills().catch(() => undefined);
      if (projectId) {
        void get().refreshMemory().catch((error: unknown) => {
          if (request === projectRequest) reportError(error);
        });
        void get().loadWhiteboards().catch(() => undefined);
      }
      try {
        const visible = preload ? visibleSessions(projectId, preload.sessions) : await latestList(projectId);
        if (request !== projectRequest) return;
        set({ sessions: visible });
        if (selection !== sessionRequest || get().activeTabId !== tabId) return;
        if (sessionId === null) {
          get().startSessionDraft();
        } else {
          const firstActive = visible.find((s) => s.archived_at == null && !get().deletingSessionIds.includes(s.id));
          const target = sessionId ?? firstActive?.id;
          if (target) await get().selectSession(target, preload?.chat?.session.id === target ? preload.chat : undefined);
        }
      } catch (error) {
        if (request === projectRequest) {
          if (selection === sessionRequest && get().activeTabId === tabId) {
            set({ workspaceLoadError: { message: "Could not load the session list.", retry: () => get().selectProject(projectId, sessionId) } });
          }
          reportError(error);
        }
      } finally {
        if (request === projectRequest && !sessionLoad && get().sessionLoading) set({ sessionLoading: null });
      }
    },

    createAndSelectProject: async (rootPath, name, signal) => {
      const cleaned = cleanUserPath(rootPath);
      if (!cleaned) {
        throw new Error("Please select or enter a valid folder path.");
      }
      const timeout = AbortSignal.timeout(15_000);
      const request = signal ? AbortSignal.any([signal, timeout]) : timeout;
      const { project } = await api.createProject(cleaned, name, request).catch((error: unknown) => {
        if (timeout.aborted && !signal?.aborted) throw new Error("Opening this folder timed out. Try again.");
        throw error;
      });
      await openAddedProject(project, request);
    },

    cloneAndSelectProject: async (source, destination, signal, githubRepository) => {
      const { project } = githubRepository
        ? await api.cloneProject(source, destination, signal, githubRepository)
        : await api.cloneProject(source, destination, signal);
      await openAddedProject(project, signal);
    },

    openSshProject: async (location, signal) => {
      const { project } = await api.createSshProject(location, signal);
      await openAddedProject(project, signal);
    },

    gitInitActiveProject: async () => {
      const pid = get().activeProjectId;
      if (!pid) return;
      const { project } = await api.gitInitProject(pid);
      set((s) => ({
        projects: s.projects.map((p) => (p.id === project.id ? project : p)),
      }));
    },

    connectSideChat: (sessionId) => {
      const ws = new WsHubClient(
        (event) => get().handleWsEvent(event),
        () => { void get().selectSession(sessionId); },
        undefined,
        (turnIds) => { for (const id of turnIds) void catchUpTurn(id); },
      );
      set({ wsClient: ws });
      ws.connect(sessionId);
      void get().selectSession(sessionId);
      return () => {
        ws.disconnect();
        set({ wsClient: null });
        clearSession();
      };
    },

    selectSession: async (sessionId: string, preload?: ChatSnapshot) => {
      if (get().deletingSessionIds.includes(sessionId)) return;
      const state = get();
      const current = state.activeSession?.id === sessionId;
      const unverified = current && Boolean(state.sessionLoading || state.workspaceLoadError);
      if (!current) set({ activeTabId: `session:${sessionId}` });
      const cached = !current ? recentChats.get(sessionId) : undefined;
      if (!current && sessionLoad?.id !== sessionId) clearSession({ sessionId }, cached);
      if (unverified && state.workspaceLoadError) set({ sessionLoading: { sessionId }, workspaceLoadError: null });
      const request = ++sessionRequest;
      sessionFetch?.abort();
      sessionFetch = new AbortController();
      const { signal } = sessionFetch;
      if (get().loadingOlderMessages) set({ loadingOlderMessages: false });
      const load =
        sessionLoad?.id === sessionId
          ? sessionLoad
          : { id: sessionId, events: [] as WsEvent[] };
      sessionLoad = load;
      get().wsClient?.setSession(sessionId);
      try {
        const detail = preload ?? await api.getSession(sessionId, signal);
        if (request !== sessionRequest) return;
        const messages = detail.messages ?? (await api.listMessages(sessionId)).messages;
        if (request !== sessionRequest) return;
        const existing = new Map(get().messages.map((message) => [message.id, message]));
        const firstSeq = messages[0]?.seq;
        const latest = messages.at(-1);
        const previewLatest = cached?.messages.at(-1);
        const reuseDetails = cached !== undefined && Date.now() - cached.detailsAt < 15_000 &&
          cached.activeSession.updated_at === detail.session.updated_at && latest?.id === previewLatest?.id &&
          (latest ? streamRevision(latest) : 0) === (previewLatest ? streamRevision(previewLatest) : 0) &&
          Object.values(detail.statuses).every(([status]) => status === "idle" || status === "hibernated");
        const earlier = current && !unverified && firstSeq !== undefined
          ? get().messages.filter((message) => message.seq < firstSeq)
          : [];
        const statusMap = Object.fromEntries(
          Object.entries(detail.statuses).map(([handle, [status, turnId]]) => [
            handle,
            { status, turnId },
          ])
        );
        set({
          activeSession: detail.session,
          seenMessageSeq: { ...get().seenMessageSeq, [sessionId]: Math.max(get().seenMessageSeq[sessionId] ?? 0, latest?.seq ?? 0) },
          sessionLoading: null,
          workspaceLoadError: null,
          questionDrafts: discardResolvedQuestionDrafts(get().questionDrafts, messages),
          members: detail.members,
          memberOptions: detail.discovered_options ?? {},
          permissionRules: detail.permission_rules,
          pendingPermissions: detail.pending_permissions,
          hopPaused: detail.hop_paused ?? null,
          memberStatuses: statusMap,
          sessionContext: detail.context ?? (current || reuseDetails ? get().sessionContext : null),
          ...(!reuseDetails && (cached || unverified) ? { trajectories: [], sessionDiffSummary: null } : {}),
          hasOlderMessages: earlier.length ? get().hasOlderMessages : messages.length >= 150,
          messages: [...earlier, ...messages.map((message) => {
            const local = existing.get(message.id);
            return local && message.metadata.streaming === true &&
              (streamRevision(local) > streamRevision(message) ||
                (streamRevision(message) === 0 && !message.content)) ? local : message;
          })],
        });
        if (!reuseDetails) detailsAt = 0;
        if (!current || get().workspaceTabs.some(({ id }) => id === `session:${sessionId}`)) {
          showSessionTab(detail.session, get().activeTabId === `session:${sessionId}`);
        }
        sessionLoad = null;
        const trajectory = ++trajectoryRequest;
        if (!reuseDetails) void api.listTrajectories(sessionId, signal).then(({ trajectories }) => {
          if (request !== sessionRequest || trajectory !== trajectoryRequest) return;
          detailsAt = Date.now();
          set({ trajectories });
        }).catch(() => undefined);
        if (!detail.context && (!reuseDetails || !cached.sessionContext)) void get().refreshSessionContext();
        if (!detail.session.side_chat_parent_id && (!reuseDetails || !cached.sessionDiffSummary || get().diffModalOpen)) {
          void get().refreshSessionDiff(!get().diffModalOpen);
        }
        if (!detail.session.side_chat_parent_id && (!detail.session.project_id || detail.session.active_whiteboard_id)) {
          void get().loadWhiteboards({ selectBoardId: detail.session.active_whiteboard_id ?? undefined });
        }
        for (const event of load.events) get().handleWsEvent(event);
      } catch (error) {
        if (request === sessionRequest) {
          sessionLoad = null;
          set({
            sessionLoading: null,
            workspaceLoadError: current && !unverified ? null : { message: "Could not open this session.", retry: () => get().selectSession(sessionId) },
          });
          for (const event of load.events) get().handleWsEvent(event);
          reportError(error);
        }
      }
    },

    startSessionDraft: () => {
      const projectId = get().activeProjectId;
      const id = projectId ? `draft:${projectId}` : "draft:quick";
      clearSession();
      if (!projectId) {
        set({ whiteboards: [], activeWhiteboard: null, whiteboardRevisions: [] });
      }
      showTab({ kind: "draft", id, projectId, title: "New session" });
    },

    renameSession: async (sessionId: string, title: string) => {
      const cleaned = title.trim();
      if (!cleaned) return;
      const { session } = await api.patchSession(sessionId, { title: cleaned });
      if (get().workspaceTabs.some(({ id }) => id === `session:${sessionId}`)) showSessionTab(session, false);
      set((s) => ({
        sessions: s.sessions.map((item) => (item.id === session.id ? session : item)),
        activeSession: s.activeSession?.id === session.id ? session : s.activeSession,
      }));
    },

    setSessionPinned: async (sessionId, pinned) => {
      const { session } = await api.patchSession(sessionId, { pinned });
      set((state) => ({
        sessions: state.sessions.map((item) => item.id === sessionId ? session : item)
          .sort(compareSessions),
        activeSession: state.activeSession?.id === sessionId ? session : state.activeSession,
      }));
    },

    forkSession: async (sessionId, throughSeq) => {
      if (pendingForks.has(sessionId)) return;
      const request = projectRequest;
      pendingForks.add(sessionId);
      notifyInApp("Forking chat…");
      try {
        const { session } = await (throughSeq === undefined ? api.forkSession(sessionId) : api.forkSession(sessionId, throughSeq));
        if (request === projectRequest) {
          set((state) => ({
            sessions: [
              ...state.sessions.filter((item) => item.pinned),
              session,
              ...state.sessions.filter((item) => !item.pinned && item.id !== session.id),
            ],
          }));
          await get().selectSession(session.id);
        }
        notifyInApp("Chat forked.", "success");
      } finally {
        pendingForks.delete(sessionId);
      }
    },

    archiveSession: async (sessionId: string, archived: boolean) => {
      const request = projectRequest;
      const selection = sessionRequest;
      const activeTabId = get().activeTabId;
      const { session, harness_warnings } = await api.patchSession(sessionId, { archived });
      if (harness_warnings?.length) notifyInApp(harness_warnings.join(" "), "info");
      set((state) => ({
        sessions: state.sessions.map((item) => item.id === sessionId ? session : item).sort(compareSessions),
        activeSession: state.activeSession?.id === sessionId ? session : state.activeSession,
      }));
      if (
        archived &&
        (get().activeSession?.id === sessionId || sessionLoad?.id === sessionId)
      ) {
        const nextActive = get().sessions.find((s) => s.id !== sessionId && s.archived_at == null);
        if (nextActive) {
          await get().selectSession(nextActive.id);
        } else {
          clearSession();
        }
      } else if (!archived && request === projectRequest && selection === sessionRequest && get().activeTabId === activeTabId) {
        await get().selectSession(session.id);
      }
      if (archived) closeSessionTabs(sessionId);
    },

    deleteSessionById: async (sessionId: string) => {
      if (get().deletingSessionIds.includes(sessionId)) return;
      set((state) => ({ deletingSessionIds: [...state.deletingSessionIds, sessionId] }));
      if (get().activeSession?.id === sessionId || sessionLoad?.id === sessionId) {
        const { sessions, deletingSessionIds } = get();
        const next = sessions.find((session) => session.archived_at == null && !deletingSessionIds.includes(session.id));
        if (next) void get().selectSession(next.id);
        else clearSession();
      }
      try {
        const { harness_warnings } = await api.deleteSession(sessionId);
        dropSession(sessionId);
        if (harness_warnings?.length) notifyInApp(harness_warnings.join(" "), "info");
      } finally {
        set((state) => ({ deletingSessionIds: state.deletingSessionIds.filter((id) => id !== sessionId) }));
      }
    },

    refreshSessionDiff: async (summaryOnly = false) => {
      const sid = get().activeSession?.id;
      if (!sid) return;
      const selected = sessionRequest;
      const summaryRequest = ++diffSummaryRequest;
      if (summaryOnly) {
        try {
          const { diff } = await api.getSessionDiffSummary(sid);
          if (summaryRequest === diffSummaryRequest && selected === sessionRequest) set({ sessionDiffSummary: diff });
        } catch {
          // A later branch update or a manual review can refresh the header.
        }
        return;
      }
      const request = ++diffRequest;
      set({ sessionDiffStatus: "loading" });
      try {
        const { diff } = await api.getSessionDiff(sid);
        if (request === diffRequest && selected === sessionRequest) {
          const summary = diff && { integration_branch: diff.integration_branch, ahead_commits: diff.ahead_commits, diff_stat: diff.diff_stat };
          set({ sessionDiff: diff, sessionDiffStatus: "ready",
            ...(summaryRequest === diffSummaryRequest ? { sessionDiffSummary: summary } : {}) });
        }
      } catch {
        if (request === diffRequest && selected === sessionRequest) {
          set({ sessionDiffStatus: "error" });
        }
      }
    },

    refreshSessionContext: async () => {
      const sid = get().activeSession?.id;
      if (!sid) return;
      try {
        const request = ++contextRequest;
        const selected = sessionRequest;
        const { context } = await api.getSessionContext(sid, sessionFetch?.signal);
        if (selected === sessionRequest && request === contextRequest && get().activeSession?.id === sid) {
          set({ sessionContext: context });
        }
      } catch {
        // ignore transient errors
      }
    },

    loadStorage: async () => {
      set({ storageLoading: true });
      try {
        const { storage } = await api.getStorage();
        set({ storageSummary: storage });
      } catch (error) {
        reportError(error);
      } finally {
        set({ storageLoading: false });
      }
    },

    cleanupStorage: async (action) => {
      set({ storageLoading: true });
      try {
        const { result, storage } = await api.cleanupStorage(action);
        const pid = get().activeProjectId;
        const { sessions } = pid
          ? await api.listSessions(pid, true)
          : await api.listStandaloneSessions(true);
        set({
          storageSummary: storage,
          ...(get().activeProjectId === pid && { sessions: visibleSessions(pid, sessions) }),
        });
        return result;
      } finally {
        set({ storageLoading: false });
      }
    },

    updateAdapterDefaults: async (adapterId, payload) => {
      const { pref } = await api.updateAdapterDefaults(adapterId, payload);
      set((s) => ({
        adapterDefaults: { ...s.adapterDefaults, [adapterId]: pref },
      }));
    },

    saveGlobalPersona: async (input) => {
      const { persona } = await api.saveGlobalPersona(input);
      set((state) => ({
        globalPersonas: [
          ...state.globalPersonas.filter((item) => item.handle !== persona.handle),
          persona,
        ].sort((a, b) => a.handle.localeCompare(b.handle)),
      }));
    },

    deleteGlobalPersona: async (handle) => {
      await api.deleteGlobalPersona(handle);
      set((state) => ({ globalPersonas: state.globalPersonas.filter((persona) => persona.handle !== handle) }));
    },

    importSettings: async (file) => {
      const { preferences, theme } = await api.importSettings(file);
      set({
        globalPersonas: preferences.global_personas,
        adapterDefaults: Object.fromEntries(preferences.adapter_defaults.map((pref) => [pref.adapter_id, pref])),
        ...(preferences.notifications && { notificationPreferences: preferences.notifications }),
      });
      if (theme) get().setTheme(theme);
      void get().refreshQuotas();
    },

    selectHarnessProfile: async (id, profile) => {
      const { profile_dir } = await api.selectHarnessProfile(id, profile);
      set((state) => ({
        adapters: { ...state.adapters, [id]: { ...state.adapters[id], profile_dir } },
      }));
      void get().refreshQuotasLive();
    },

    updateMemberConfig: async (handle, payload) => {
      const sid = get().activeSession?.id;
      if (!sid) return;
      const { member } = await api.patchMemberConfig(sid, handle, payload);
      set((s) => s.activeSession?.id === sid
        ? { members: s.members.map((m) => (m.handle === member.handle ? member : m)) }
        : s
      );
    },

    sendMessage: async (content, opts) => {
      if (!content.trim() && !opts?.images?.length && !opts?.attachments?.length) return;
      const current = get();
      if (current.sessionLoading || current.workspaceLoadError) throw new Error("Open the session before sending a message.");
      const project = current.activeProjectId;
      const request = projectRequest;
      const selection = sessionRequest;
      const draftTab = current.workspaceTabs.find((tab) => tab.id === current.activeTabId && tab.kind === "draft");
      const draftKey = composerDraftKey(current.activeSession?.id, project);
      const optimistic = current.composerDrafts[draftKey]?.pending;
      let sid = current.activeSession?.id;
      let draftSession: Session | undefined;
      let draftMembers: SessionMember[] = [];
      if (!sid) {
        const settings = current.composerDrafts[draftKey]?.settings ?? {};
        const { max_hops, guidance_mode, ...initial } = settings;
        let pending = pendingDraftSessions.get(project);
        const retrying = !!pending;
        if (!pending) {
          const payload = { title: "New session", permission_policy: initial.permission_policy ?? "approve_for_me" as const, ...initial };
          const { session, members } = project ? await api.createSession(project, payload) : await api.createStandaloneSession(payload);
          draftMembers = members;
          pending = { session, defaultMaxHops: session.max_hops };
          pendingDraftSessions.set(project, pending);
          if (get().activeProjectId === project) set(s => ({ sessions: s.sessions.filter(item => item.id !== session.id) }));
        }
        const restoreDefaultHops = retrying && max_hops === undefined &&
          ("max_hops" in settings || pending.session.max_hops !== pending.defaultMaxHops);
        if (restoreDefaultHops || (retrying && Object.keys(settings).length > 0) || max_hops !== undefined || guidance_mode !== undefined) {
          const { session } = await api.patchSession(pending.session.id,
            restoreDefaultHops ? { ...settings, max_hops: pending.defaultMaxHops } : settings);
          pending = { ...pending, session };
          pendingDraftSessions.set(project, pending);
        }
        draftSession = pending.session;
        if (request !== projectRequest || selection !== sessionRequest || get().activeTabId !== current.activeTabId) {
          throw new Error("The selected workspace changed before the message could be sent.");
        }
        sid = draftSession.id;
        if (optimistic) get().updateComposerDraft(draftKey, ({ pending }) =>
          pending?.id === optimistic.id ? { pending: { ...pending, preparing: false } } : {});
      }
      set({ hopPaused: null });
      const { message } = await api.postMessage(sid, content, optimistic ? { ...opts, client_message_id: optimistic.id } : opts);
      if (draftSession) {
        pendingDraftSessions.delete(project);
        const created = draftSession;
        const canSelect = request === projectRequest && selection === sessionRequest && get().activeTabId === current.activeTabId;
        const welcomeKey = composerDraftKey(undefined, project);
        const followUp = get().composerDrafts[welcomeKey];
        if (followUp) {
          const transferText = followUp.sending && (canSelect || get().activeTabId !== current.activeTabId);
          set(({ composerDrafts }) => {
            const destination = composerDrafts[created.id] ?? EMPTY_COMPOSER_DRAFT;
            const modelOverrides = { ...followUp.modelOverrides, ...destination.modelOverrides };
            saveComposerModelOverrides(created.id, modelOverrides);
            return { composerDrafts: {
              ...composerDrafts,
              [welcomeKey]: { ...followUp, settings: undefined, text: transferText ? "" : followUp.text, modelOverrides: {} },
              [created.id]: {
                ...destination,
                text: transferText ? [destination.text, followUp.text].filter(Boolean).join("\n") : destination.text,
                modelOverrides,
              },
            } };
          });
        }
        if (get().activeProjectId === project) {
          set((state) => ({
            sessions: [created, ...state.sessions.filter((item) => item.id !== created.id)].sort(compareSessions),
          }));
        }
        if (draftTab && (canSelect || get().activeTabId !== draftTab.id)) {
          set((state) => ({
            workspaceTabs: state.workspaceTabs.map((tab) => tab.id === draftTab.id
              ? { kind: "session", id: `session:${created.id}`, projectId: project, sessionId: created.id, title: created.title }
              : tab),
          }));
        }
        if (canSelect) {
          rememberChat({ activeSession: created, messages: [message], members: draftMembers, memberOptions: {},
            hasOlderMessages: false, sessionContext: null, sessionDiffSummary: null, trajectories: [], detailsAt: 0 });
          await get().selectSession(sid);
          return;
        }
      }
      get().handleWsEvent({ type: "chat.message_created", message });
    },

    loadOlderMessages: async () => {
      const { activeSession, sessionLoading, workspaceLoadError, messages, hasOlderMessages, loadingOlderMessages } = get();
      const before = messages[0]?.seq;
      if (!activeSession || sessionLoading || workspaceLoadError || before === undefined || !hasOlderMessages || loadingOlderMessages) return;
      const selection = sessionRequest;
      set({ loadingOlderMessages: true });
      try {
        const page = await api.listMessages(activeSession.id, before);
        if (selection !== sessionRequest) return;
        set((state) => {
          const ids = new Set(state.messages.map((message) => message.id));
          return {
            messages: [...page.messages.filter((message) => !ids.has(message.id)), ...state.messages],
            hasOlderMessages: page.messages.length >= 150,
          };
        });
      } catch (error) {
        if (selection === sessionRequest) reportInAppError(error);
      } finally {
        if (selection === sessionRequest) set({ loadingOlderMessages: false });
      }
    },

    stopAll: async () => {
      const sid = get().activeSession?.id;
      if (!sid) return;
      try {
        await api.cancelSession(sid);
        if (get().activeSession?.id === sid) set({ hopPaused: null });
      } catch (error) {
        reportInAppError(error);
      }
    },

    continueHopChain: async (chainId: string) => {
      const session = get().activeSession;
      if (!session) return;
      const sid = session.id;
      try {
        await api.continueChain(sid, chainId, session.max_hops);
        if (get().activeSession?.id === sid && get().hopPaused?.chain_id === chainId) set({ hopPaused: null });
      } catch (error) {
        reportInAppError(error);
      }
    },

    setTurnStepsExpanded: (key, expanded) => {
      const state = get();
      const steps = { ...state.expandedTurnSteps };
      if (expanded) steps[key] = true;
      else delete steps[key];
      if (key.startsWith("consult:")) {
        set({ expandedTurnSteps: steps });
        return;
      }
      const turnId = key.replace(/^compact:/, "");
      const before = expandedTurns(state.expandedTurnSteps);
      const after = expandedTurns(steps);
      if (after.length > MAX_TRAJECTORY_SUBSCRIPTIONS) {
        notifyInApp("Close another turn's steps before opening more.", "warning");
        return;
      }
      if (!after.includes(turnId) && before.includes(turnId)) {
        const request = turnRequestKey(turnId);
        turnRequests.get(request)?.controller.abort();
        turnCatchups.get(request)?.controller.abort();
        turnWindowVersions.set(turnId, (turnWindowVersions.get(turnId) ?? 0) + 1);
        const withoutTurn = <T>(map: Record<string, T>) => {
          const copy = { ...map };
          delete copy[turnId];
          return copy;
        };
        set({
          expandedTurnSteps: steps,
          turnEvents: withoutTurn(state.turnEvents),
          turnQuestions: withoutTurn(state.turnQuestions),
          turnEventSnapshots: withoutTurn(state.turnEventSnapshots),
          turnEventErrors: withoutTurn(state.turnEventErrors),
          turnEventWindows: withoutTurn(state.turnEventWindows),
          turnEventLoading: withoutTurn(state.turnEventLoading),
        });
      } else {
        set({ expandedTurnSteps: steps });
      }
      if (before.length !== after.length) state.wsClient?.subscribeTrajectories(after);
      if (expanded && !state.turnEventSnapshots[turnId]) void loadTurnWindow(turnId, false);
    },

    loadTurnEvents: (turnId) => loadTurnWindow(turnId, false),
    loadEarlierTurnEvents: (turnId) => loadTurnWindow(turnId, true),

    refreshMemory: async () => {
      const pid = get().activeProjectId;
      if (!pid) return;
      const request = ++memoryRequest;
      const mem = await api.getMemory(pid);
      if (request === memoryRequest && pid === get().activeProjectId) {
        set({ memoryJobs: mem.jobs, memoryFacts: mem.facts });
      }
    },

    refreshSkills: async () => {
      const request = ++skillsRequest;
      const pid = get().activeProjectId;
      set({ skillsLoading: true });
      try {
        const res = await api.listSkills(pid);
        if (request === skillsRequest && pid === get().activeProjectId) {
          set({ skills: res.skills, skillsDir: res.skills_dir });
        }
      } finally {
        if (request === skillsRequest && pid === get().activeProjectId) set({ skillsLoading: false });
      }
    },

    toggleSkill: async (id: string, enabled: boolean) => {
      const pid = get().activeProjectId;
      await api.patchSkill(id, { enabled, project_id: pid });
      await get().refreshSkills();
    },

    refreshQuotas: async () => {
      const { quotas } = await api.listQuotas();
      for (const snapshot of quotas) {
        get().handleWsEvent({ type: "quota.updated", snapshot });
      }
    },

    refreshHarnessProbes: () => {
      if (probeRefresh) return probeRefresh;
      const catalog = catalogRequest;
      probeRefresh = api.probeAdapters().then(({ probes }) => {
        if (catalog === catalogRequest) set({ probes });
      }).finally(() => { probeRefresh = undefined; });
      return probeRefresh;
    },

    refreshGitStatus: async () => {
      const { git_available, git_version, git_inconclusive } = await api.refreshGitStatus();
      if (typeof git_available !== "boolean") throw new Error("Git status is unavailable.");
      set({ gitStatus: { git_available, git_version: git_version ?? null, ...(git_inconclusive && { git_inconclusive: true }) } });
    },

    retryAdapterCatalogs: async () => {
      if (get().quotasRefreshing) return;
      const request = ++catalogRequest;
      set({ quotasRefreshing: true });
      try {
        const { adapters, catalogs, probes, saved_profiles } = await api.listAdapters(true);
        if (request !== catalogRequest) return;
        set({
          adapters,
          adapterCatalogs: catalogs ?? get().adapterCatalogs,
          probes: probes ?? get().probes,
          savedProfiles: saved_profiles ?? get().savedProfiles,
        });
      } catch (error) {
        reportInAppError(error);
      } finally {
        if (request === catalogRequest) set({ quotasRefreshing: false });
      }
    },

    refreshQuotasLive: async () => {
      if (get().quotasRefreshing) return;
      const request = ++catalogRequest;
      set({ quotasRefreshing: true });
      try {
        await Promise.all([
          api.refreshQuotasLive().then(({ quotas }) => {
            if (request !== catalogRequest) return;
            set({ quotas: Object.fromEntries(quotas.map((quota) => [quota.adapter_id, quota])) });
          }),
          api.listAdapters(true).then(async (catalog) => {
            const probes = catalog.probes ?? (await api.probeAdapters()).probes;
            if (request !== catalogRequest) return;
            const previous = get();
            const readyIds = (items: typeof probes) => items
              .filter((probe) => chatAdapterAvailable(probe, previous.remoteAccess))
              .map((probe) => probe.adapter_id).sort().join("\n");
            set({
              probes,
              adapters: catalog.adapters,
              adapterCatalogs: catalog.catalogs ?? get().adapterCatalogs,
              savedProfiles: catalog.saved_profiles ?? get().savedProfiles,
            });
            if (previous.activeSession && !previous.sessionLoading && readyIds(previous.probes) !== readyIds(probes)) {
              void get().selectSession(previous.activeSession.id);
            }
          }),
        ]);
      } catch (e) {
        reportInAppError(e);
      } finally {
        if (request === catalogRequest) set({ quotasRefreshing: false });
      }
    },

    handleWsEvent: (ev: WsEvent) => {
      if (ev.type === "session.activity_updated") {
        set((state) => ({
          sessionActivity: { ...state.sessionActivity, [ev.session_id]: ev },
          ...(state.activeTabId === `session:${ev.session_id}` || state.activeTabId === `side:${ev.session_id}`
            ? { seenMessageSeq: { ...state.seenMessageSeq,
              [ev.session_id]: Math.max(state.seenMessageSeq[ev.session_id] ?? 0, ev.latest_msg_seq) } } : {}),
        }));
        return;
      }
      if (ev.type === "projects.changed") { void refreshProjects().catch(reportError); return; }
      if (ev.type === "session.deleted") { ++sessionsRevision; dropSession(ev.session_id); return; }
      if (ev.type === "session.updated") ++sessionsRevision;
      if (ev.type === "scheduled_job.notification") {
        const state = get();
        if (state.remoteAccess) return;
        const prefs = state.notificationPreferences;
        const enabled = prefs.enabled !== false && (ev.kind === "needs_approval" ? prefs.approval_requests : prefs.turn_completions);
        if (enabled) {
          const status = { needs_review: "is ready for review", needs_approval: "needs approval",
            failed: "failed or timed out", skipped: "was skipped" };
          const text = "Scheduled job " + status[ev.kind] + ".";
          const sessionId = ev.session_id;
          void showNotification(text, ev.id, sessionId ? {
            sessionId, open: () => void get().openNotificationSession(sessionId).catch(reportError),
          } : undefined).catch(() => undefined);
        }
        return;
      }
      if (ev.type === "activity.notification") {
        const { notificationPreferences: prefs, activeTabId } = get();
        const approval = ev.kind === "approval_required";
        const enabled = prefs.enabled !== false && (approval ? prefs.approval_requests : prefs.turn_completions);
        const viewingSession = activeTabId === `session:${ev.session_id}` && document.visibilityState === "visible" && document.hasFocus();
        if (enabled && !viewingSession) {
          const status = approval ? "is waiting for approval" : ev.kind === "turn_failed" ? "could not finish a turn" : "finished a turn";
          const state = get();
          const session = state.sessions.find((entry) => entry.id === ev.session_id);
          const title = session?.title ?? state.workspaceTabs.find((tab) => tab.id === `session:${ev.session_id}` ||
            tab.id === `side:${ev.session_id}`)?.title;
          const project = state.projects.find((project) => project.id === session?.project_id)?.name;
          const prefix = [project, title].filter(Boolean).join(" · ");
          void showNotification(`${prefix ? prefix + " · " : ""}@${ev.member_handle} ${status}.`.slice(0, 200), ev.id, {
            sessionId: ev.session_id,
            open: () => void get().openNotificationSession(ev.session_id).catch(reportError),
          }).catch(() => undefined);
        }
        return;
      }
      const eventSessionId =
        "message" in ev
          ? ev.message.session_id
          : "session" in ev
            ? ev.session.id
            : "session_id" in ev
              ? ev.session_id
              : "prompt" in ev
                ? ev.prompt.session_id
                : null;
      if (sessionLoad && eventSessionId === sessionLoad.id) {
        sessionLoad.events.push(ev);
        return;
      }
      if ((ev.type === "chat.message_created" || ev.type === "chat.message_completed") && ev.message.metadata.error === true) {
        const needsSignIn = ev.message.metadata.authentication_required === true;
        notifyInApp(ev.message.content, needsSignIn ? "warning" : "error", needsSignIn ? {
          label: "Open harness settings",
          run: () => set({ settingsOpen: true, settingsSection: "harnesses" }),
        } : undefined);
      }
      const activeSid = get().activeSession?.id;
      switch (ev.type) {
        case "chat.message_created": {
          if (ev.message.session_id !== activeSid) return;
          set((s) => {
            const previous = s.messages.find((m) => m.id === ev.message.id);
            if (previous && previous.seq >= ev.message.seq) return s;
            return {
              messages: appendInOrder(previous ? s.messages.filter((m) => m.id !== previous.id) : s.messages, ev.message, messageSequence),
            };
          });
          break;
        }
        case "chat.message_delta": {
          if (ev.session_id !== activeSid) return;
          const message = get().messages.find((item) => item.id === ev.message_id);
          if (message?.metadata.streaming === true && ev.revision && !ev.replace &&
              ev.revision > streamRevision(message) + 1) {
            void get().selectSession(ev.session_id);
            return;
          }
          set((s) => ({
            messages: s.messages.map((m) =>
              m.id === ev.message_id && m.metadata.streaming === true &&
                (!ev.revision || ev.revision > streamRevision(m))
                ? {
                    ...m,
                    content: ev.replace ? ev.delta : m.content + ev.delta,
                    metadata: ev.revision ? { ...m.metadata, stream_revision: ev.revision } : m.metadata,
                  }
                : m
            ),
          }));
          break;
        }
        case "chat.message_completed": {
          const drafts = get().questionDrafts;
          const questionDrafts = discardResolvedQuestionDrafts(drafts, [ev.message]);
          if (ev.message.session_id !== activeSid) {
            if (drafts !== questionDrafts) set({ questionDrafts });
            return;
          }
          const questionTurn = ev.message.kind === "user_question" && ev.message.metadata.question_state !== "pending"
            ? ev.message.turn_id : null;
          set((s) => ({
            questionDrafts,
            messages: s.messages.some((m) => m.id === ev.message.id && m.seq === ev.message.seq)
              ? s.messages.map((m) => (m.id === ev.message.id ? ev.message : m))
              : appendInOrder(s.messages.filter((m) => m.id !== ev.message.id), ev.message, messageSequence),
            ...(questionTurn && !s.turnQuestions[questionTurn]?.some((message) => message.id === ev.message.id) && {
              turnQuestions: {
                ...s.turnQuestions,
                [questionTurn]: [...(s.turnQuestions[questionTurn] ?? []), ev.message],
              },
            }),
          }));
          if (ev.message.metadata.turn_complete !== false) {
            const selected = sessionRequest;
            const request = ++trajectoryRequest;
            void api
              .listTrajectories(ev.message.session_id)
              .then((res) => {
                if (selected === sessionRequest && request === trajectoryRequest) {
                  set({ trajectories: res.trajectories });
                }
              })
              .catch(() => undefined);
          }
          break;
        }
        case "switch.consult_updated":
        case "switch.activity_pill": {
          if (ev.session_id !== activeSid) return;
          set((s) => {
            const messages = s.messages.some((m) => m.id === ev.message.id)
              ? s.messages.map((m) => m.id === ev.message.id ? ev.message : m)
              : appendInOrder(s.messages, ev.message, messageSequence);
            return { messages };
          });
          break;
        }
        case "switch.hop_limit_paused": {
          if (ev.session_id !== activeSid) return;
          set({
            hopPaused: {
              chain_id: ev.chain_id,
              hops_used: ev.hops_used,
              max_hops: ev.max_hops,
              pending_targets: ev.pending_targets,
              handoff: ev.handoff,
            },
          });
          break;
        }
        case "member.status_changed": {
          if (ev.session_id !== activeSid) return;
          set((s) => ({
            memberStatuses: {
              ...s.memberStatuses,
              [ev.handle]: { status: ev.status, turnId: ev.turn_id },
            },
            members: s.members.map((m) =>
              m.handle === ev.handle
                ? {
                    ...m,
                    active_model: ev.active_model ?? m.active_model,
                    active_effort: ev.active_effort ?? m.active_effort,
                  }
                : m
            ),
          }));
          break;
        }
        case "trajectory.event": {
          if (ev.session_id !== activeSid || !expandedTurns(get().expandedTurnSteps).includes(ev.turn_id)) return;
          set((s) => {
            const window = s.turnEventWindows[ev.turn_id];
            if (window?.historical) return s;
            const combined = mergeTurnEvents(s.turnEvents[ev.turn_id] ?? [], [ev.event]);
            return {
              turnEvents: { ...s.turnEvents, [ev.turn_id]: combined.slice(-MAX_TURN_EVENTS) },
              ...(window && !window.hasOlder && combined.length > MAX_TURN_EVENTS && {
                turnEventWindows: { ...s.turnEventWindows, [ev.turn_id]: {
                  ...window,
                  hasOlder: true,
                }},
              }),
            };
          });
          break;
        }
        case "trajectory.counters": {
          if (ev.session_id !== activeSid) return;
          set((s) => ({
            turnCounters: {
              ...s.turnCounters,
              [ev.turn_id]: {
                tool_calls: ev.tool_calls,
                file_edits: ev.file_edits,
                thoughts: ev.thoughts,
                latest_activity: ev.latest_activity,
              },
            },
          }));
          break;
        }
        case "git.branch_updated": {
          if (ev.session_id === activeSid) {
            ++diffRequest;
            set({ sessionDiffSummary: { integration_branch: ev.integration_branch, ahead_commits: ev.ahead_commits, diff_stat: ev.diff_stat } });
            if (get().diffModalOpen || get().workspaceTabs.some((tab) => tab.kind === "diff" && tab.sessionId === ev.session_id)) void get().refreshSessionDiff();
          }
          break;
        }
        case "git.check_updated": {
          const { type: _type, session_id, ...check } = ev;
          set((s) => ({
            activeSession: s.activeSession?.id === session_id
              ? { ...s.activeSession, last_check_status: check }
              : s.activeSession,
            sessions: s.sessions.map((session) => session.id === session_id
              ? { ...session, last_check_status: check }
              : session),
          }));
          break;
        }
        case "permission.requested": {
          if (ev.prompt.session_id !== activeSid) return;
          set((s) =>
            s.pendingPermissions.some((p) => p.request_id === ev.prompt.request_id)
              ? s
              : { pendingPermissions: [...s.pendingPermissions, ev.prompt] }
          );
          break;
        }
        case "permission.resolved": {
          if (ev.session_id !== activeSid) return;
          set((s) => ({
            pendingPermissions: s.pendingPermissions.filter(
              (p) => p.request_id !== ev.request_id
            ),
          }));
          break;
        }
        case "quota.updated": {
          set((s) =>
            (s.quotas[ev.snapshot.adapter_id]?.updated_at ?? 0) > ev.snapshot.updated_at
              ? s
              : { quotas: { ...s.quotas, [ev.snapshot.adapter_id]: ev.snapshot } }
          );
          break;
        }
        case "memory.job_curated": {
          if (ev.job.project_id === get().activeProjectId) {
            set((s) => ({
              memoryJobs: [ev.job, ...s.memoryJobs.filter((j) => j.id !== ev.job.id)],
            }));
          }
          break;
        }
        case "memory.fact_updated": {
          if (get().activeProjectId === ev.fact.project_id) {
            set((state) => {
              const current = state.memoryFacts.find((fact) => fact.id === ev.fact.id);
              if (current && current.updated_at > ev.fact.updated_at) return state;
              return { memoryFacts: [ev.fact, ...state.memoryFacts.filter((fact) => fact.id !== ev.fact.id)]
                .sort((a, b) => b.updated_at - a.updated_at).slice(0, 50) };
            });
          }
          break;
        }
        case "session.roster_changed": {
          if (activeSid === ev.session_id) void get().selectSession(ev.session_id);
          break;
        }
        case "sketchboard.plan_updated": {
          set(state => ({ sketchboardPlanRuns: { ...state.sketchboardPlanRuns, [ev.session_id]: ev.run } }));
          break;
        }
        case "session.base_update_progress": {
          set(state => ({ sessionBaseProgress: { ...state.sessionBaseProgress, [ev.session_id]: ev.phase } }));
          break;
        }
        case "session.base_status": {
          set((state) => state.sessionBaseBehind[ev.session_id] === ev.behind ? state : ({
            sessionBaseBehind: { ...state.sessionBaseBehind, [ev.session_id]: ev.behind },
          }));
          break;
        }
        case "session.updated": {
          syncSessionTabs(ev.session);
          set((s) => ({
            sessions: !ev.session.side_chat_parent_id && s.activeProjectId === ev.session.project_id && pendingDraftSessions.get(s.activeProjectId)?.session.id !== ev.session.id
              ? [...s.sessions.filter(item => item.id !== ev.session.id), ev.session].sort(compareSessions)
              : s.sessions,
            activeSession:
              s.activeSession?.id === ev.session.id
                ? ev.session
                : s.activeSession,
          }));
          break;
        }
        case "context.updated": {
          if (ev.session_id === activeSid) {
            contextRequest++;
            set({ sessionContext: ev.report });
          }
          break;
        }
        case "whiteboard.updated": {
          const state = get();
          if (!whiteboardInScope(ev.board, state)) break;
          const current = state.activeWhiteboard?.id === ev.board.id
            ? state.activeWhiteboard : state.whiteboards.find((board) => board.id === ev.board.id);
          if (current && !newerWhiteboard(ev.board, current)) break;
          const isActive = state.activeWhiteboard?.id === ev.board.id;
          const highlight = isActive && ev.actor_kind === "agent" && ev.changed_node_ids.length > 0;
          const boards = state.whiteboards;
          set({
            whiteboards: ev.board.archived_at != null && !state.whiteboardIncludeArchived
              ? boards.filter((board) => board.id !== ev.board.id)
              : boards.some((board) => board.id === ev.board.id)
                ? boards.map((board) => (board.id === ev.board.id ? ev.board : board))
                : [ev.board, ...boards],
            ...(isActive ? { activeWhiteboard: ev.board } : {}),
            workspaceTabs: state.workspaceTabs.map((tab) =>
              tab.kind === "whiteboard" && tab.boardId === ev.board.id ? { ...tab, title: ev.board.title } : tab
            ),
            ...(highlight ? { whiteboardHighlightedNodeIds: ev.changed_node_ids } : {}),
          });
          if (highlight) {
            window.setTimeout(() => {
              if (get().whiteboardHighlightedNodeIds === ev.changed_node_ids) {
                set({ whiteboardHighlightedNodeIds: [] });
              }
            }, 4200);
          }
          break;
        }
        case "whiteboard.list_changed": {
          const matchesOwner =
            (ev.project_id !== null && ev.project_id === get().activeProjectId) ||
            (ev.project_id === null && ev.session_id !== null && ev.session_id === activeSid);
          if (matchesOwner) {
            void get().loadWhiteboards();
          }
          break;
        }
      }
    },
  };
});

export const useAppStore = createAppStore();
