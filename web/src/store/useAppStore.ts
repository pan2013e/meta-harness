import { create } from "zustand";
import { takeRecoveryLink } from "./recoveryLink";
import { api, WsHubClient, type InboxChat, type WorkspaceBootstrap } from "../api/client";
import { showNotification } from "../notifications";
import { mobilePushHandlesActivity } from "../mobilePush";
import { notifyInApp, reportInAppError } from "../inAppNotifications";
import type {
  AccessScope,
  AdapterConfig,
  AdapterModelCatalog,
  AdapterModelPref,
  AdapterProbeStatus,
  ChatMessage,
  DarkThemeId,
  EpisodicJob,
  GitStatus,
  IsolationMode,
  GlobalPersona,
  NotificationPreferences,
  PreviewPortRange,
  Project,
  ProjectFact,
  QuotaSnapshot,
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

import { createDraftSlice, discardResolvedQuestionDrafts, type DraftSlice } from "./draftSlice";
import { chatAdapterAvailable } from "./orchestratorSelection";
import { compareSessions, createSessionSlice, streamRevision, type SessionSlice } from "./sessionSlice";
import { createWorkspaceSlice, type WorkspaceSlice } from "./workspaceSlice";
import { applyCodeLigaturesToDom } from "../components/common/codeFont";

export { composerDraftKey, EMPTY_COMPOSER_DRAFT, readComposerModelOverrides } from "./draftSlice";
export type { ComposerDraft, DraftSettings } from "./draftSlice";
export { chatAdapterAvailable } from "./orchestratorSelection";
export type { FileLocation, WorkspaceTab } from "./workspaceSlice";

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
export type SettingsSection = "memory" | "experimental" | "jobs" | "appearance" | "notifications" | "harnesses" | "skills" | "personas" | "session" | "github" | "authentication" | "packages" | "network" | "storage" | "about";

function mergeQuestions(previous: Record<string, ChatMessage[]>, turnId: string, incoming?: ChatMessage[]) {
  if (!incoming?.length) return previous;
  const merged = new Map(incoming.map((message) => [message.id, message]));
  for (const message of previous[turnId] ?? []) merged.set(message.id, message);
  return { ...previous, [turnId]: [...merged.values()] };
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

const QUIET_CHAT_KEY = "mh_quiet_chat";

function getInitialQuietChat() {
  try { return window.localStorage.getItem(QUIET_CHAT_KEY) !== "false"; }
  catch { return true; }
}

function getInitialMessageSpelling(): boolean {
  try {
    return window.localStorage.getItem("mh_check_message_spelling") === "true";
  } catch {
    return false;
  }
}

function getInitialCodeLigatures(): boolean {
  try {
    return window.localStorage.getItem("mh_code_ligatures") === "true";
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

export interface AppState extends DraftSlice, SessionSlice, WorkspaceSlice {
  quietChat: boolean;
  setQuietChat: (quiet: boolean) => void;
  sketchboardPlanRuns: Record<string, import("../types/api").SketchboardPlanRun>;
  sessionBaseBehind: Record<string, number>;
  sessionBaseProgress: Record<string, import("../types/api").BaseUpdatePhase>;
  remoteAccess: boolean;
  passkeyOnly: boolean;
  registerReplacement: (() => Promise<void>) | null;
  previewPortRanges: PreviewPortRange[];
  authRequired: boolean;
  authenticated: boolean;
  bootstrapping: boolean;
  startupFailed: boolean;
  startupPhase: "connecting" | "detecting";
  startupTasks: StartupTask[];
  gitStatus: GitStatus | null;
  defaultIsolationMode: IsolationMode;

  theme: ThemeId;
  systemDarkTheme: DarkThemeId;
  checkMessageSpelling: boolean;
  codeLigatures: boolean;
  editorFontSize: number;
  editorAutoSave: boolean;
  sidebarCollapsed: boolean;
  folderModalOpen: boolean;
  projectPickerMode: "open" | "clone" | "ssh";
  settingsOpen: boolean;
  attentionChats: InboxChat[];
  settingsSection: SettingsSection;
  importModalOpen: boolean;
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
  whiteboardHighlightedNodeIds: string[];
  whiteboardFocusRequest: { boardId: string; nodeIds: string[]; seq: number } | null;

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
  setCodeLigatures: (enabled: boolean) => void;
  setEditorFontSize: (size: number) => void;
  setEditorAutoSave: (enabled: boolean) => void;
  toggleSidebar: () => void;
  setFolderModalOpen: (open: boolean, mode?: "open" | "clone" | "ssh") => void;
  setSettingsOpen: (open: boolean) => void;
  setImportModalOpen: (open: boolean) => void;
  setSettingsSection: (section: SettingsSection) => void;
  openMemorySettings: () => void;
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
  clearWhiteboardHighlight: () => void;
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

  saveGlobalPersona: (persona: GlobalPersona) => Promise<void>;
  deleteGlobalPersona: (handle: string) => Promise<void>;
  importSettings: (file: unknown) => Promise<void>;
  selectHarnessProfile: (id: string, profile: "default" | "separate") => Promise<void>;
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

function appendInOrder<T>(items: readonly T[], incoming: T, order: (item: T) => number): T[] {
  const next = [...items, incoming];
  const last = items.at(-1);
  if (last !== undefined && order(last) > order(incoming)) {
    next.sort((left, right) => order(left) - order(right));
  }
  return next;
}

const messageSequence = (message: ChatMessage) => message.seq;
export const createAppStore = () => create<AppState>((set, get) => {
  let initializing = false;
  let projectRequest = 0;
  let projectsRequest = 0;
  let sessionsRevision = 0;
  let memoryRequest = 0;
  let skillsRequest = 0;
  let whiteboardListRequest = 0;
  let whiteboardSelectionRequest = 0;
  let catalogRequest = 0;
  let probeRefresh: Promise<void> | undefined;
  let startupRequest = 0;
  const turnRequests = new Map<string, { promise: Promise<void>; controller: AbortController }>();
  const turnCatchups = new Map<string, { repeat: boolean; controller: AbortController }>();
  const turnWindowVersions = new Map<string, number>();
  let turnGeneration = 0;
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

  const workspaceState = createWorkspaceSlice(set, get, {
    projectRequest: () => projectRequest,
    sessionRequest: () => session.requestVersion,
    clearSession: () => session.clearSession(),
    releasePendingDraft: (projectId) => session.releasePendingDraft(projectId),
    whiteboardInScope,
  });
  const session = createSessionSlice(set, get, {
    projectRequest: () => projectRequest,
    catchUpTurn,
    showSessionTab: workspaceState.showSessionTab,
    closeSessionTabs: workspaceState.closeSessionTabs,
    cancelTurnLoads: () => {
      turnGeneration++;
      for (const { controller } of [...turnRequests.values(), ...turnCatchups.values()]) controller.abort();
      turnWindowVersions.clear();
    },
    clearSessionWhiteboards: () => {
      whiteboardListRequest++;
      whiteboardSelectionRequest++;
      set({ whiteboards: [], activeWhiteboard: null, whiteboardRevisions: [], whiteboardLoading: false,
        whiteboardHighlightedNodeIds: [], whiteboardFocusRequest: null });
    },
  });
  const { clearSession, dropSession, visibleSessions } = session;
  const { syncSessionTabs } = workspaceState;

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
    const selected = session.requestVersion;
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
    const id = session.loadingSessionId ?? get().activeSession?.id;
    if (request === projectRequest && selected === session.requestVersion && id) await get().selectSession(id);
    if (request === projectRequest && get().activeWhiteboard) await get().loadWhiteboards();
  };

  return {
    ...createDraftSlice(set, get),
    ...workspaceState.slice,
    ...session.slice,
    remoteAccess: false,
    passkeyOnly: false,
    registerReplacement: null,
    previewPortRanges: [],
    authRequired: false,
    authenticated: true,
    bootstrapping: true,
    startupFailed: false,
    startupPhase: "connecting",
    startupTasks: [],
    gitStatus: null,
    defaultIsolationMode: "worktree_per_member",

    theme: getInitialTheme(),
    systemDarkTheme: getInitialSystemDarkTheme(),
    checkMessageSpelling: getInitialMessageSpelling(),
    codeLigatures: getInitialCodeLigatures(),
    editorFontSize: getInitialEditorFontSize(),
    editorAutoSave: getInitialEditorAutoSave(),
    sidebarCollapsed: false,
    folderModalOpen: false,
    projectPickerMode: "open",
    settingsOpen: false,
    attentionChats: [],
    settingsSection: "harnesses",
    importModalOpen: false,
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
    sessionBaseBehind: {},
    sessionBaseProgress: {},
    sketchboardPlanRuns: {},
    quietChat: getInitialQuietChat(),
    setQuietChat: (quiet) => {
      try { window.localStorage.setItem(QUIET_CHAT_KEY, String(quiet)); } catch { /* Storage can be disabled. */ }
      set({ quietChat: quiet });
    },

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
    whiteboardHighlightedNodeIds: [],
    whiteboardFocusRequest: null,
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
    setCodeLigatures: (enabled) => {
      try {
        window.localStorage.setItem("mh_code_ligatures", String(enabled));
      } catch {
        // The preference still applies for this app session.
      }
      applyCodeLigaturesToDom(enabled);
      set({ codeLigatures: enabled });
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
    openMemorySettings: () => set({ settingsOpen: true, settingsSection: "memory" }),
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
      for (const tab of get().workspaceTabs) {
        if (tab.kind === "whiteboard" && tab.boardId === boardId) get().closeTab(tab.id);
      }
      set(state => ({ splitTabByGroup: Object.fromEntries(Object.entries(state.splitTabByGroup)
        .filter(([, pane]) => pane !== `board:${boardId}`)),
        whiteboardSplitOpen: state.activeWhiteboard?.id === boardId ? false : state.whiteboardSplitOpen }));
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
    clearWhiteboardHighlight: () => set({ whiteboardHighlightedNodeIds: [] }),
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
      session.clearRecentChats();
      set({ bootstrapping: true, startupFailed: false, startupPhase: "connecting", startupTasks: [] });
      const finish = (task: StartupTask) => {
        if (startup === startupRequest) {
          set((state) => ({ startupTasks: state.startupTasks.filter((pending) => pending !== task) }));
        }
      };
      applyThemeToDom(get().theme, get().systemDarkTheme);
      applyCodeLigaturesToDom(get().codeLigatures);
      try {
        const recovery = takeRecoveryLink() ?? get().registerReplacement;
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
        const passkeyOnly = auth.remote === true && auth.passkey_only === true;
        set({ remoteAccess: auth.remote === true, previewPortRanges: auth.preview_port_ranges ?? [], passkeyOnly,
          registerReplacement: passkeyOnly && !auth.authenticated ? recovery : null });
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
            session.resetForSignOut();
            workspaceState.invalidateTabActivation();
            projectRequest++;
            projectsRequest++;
            sessionsRevision++;
            catalogRequest++;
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
              workspaceTabs: [], activeTabByGroup: {}, splitTabByGroup: {}, sideChatUpdates: {}, activeTabId: null, splitWorkspaceTabId: null, messageJump: null, sessionActivity: {}, attentionChats: [],
              whiteboards: [], activeWhiteboard: null, whiteboardRevisions: [],
              whiteboardLoading: false, whiteboardSplitOpen: false,
              whiteboardHighlightedNodeIds: [], whiteboardFocusRequest: null,
              memoryJobs: [], memoryFacts: [], skills: [], skillsDir: "", skillsLoading: false,
              composerDrafts: {}, pendingDraftSessions: new Map(), questionDrafts: {}, composerFocusKey: null,
              folderModalOpen: false, pickingFolder: false, settingsOpen: false,
              diffModalOpen: false, storageSummary: null,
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
          defaultIsolationMode: workspace?.default_isolation_mode ?? "worktree_per_member",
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
        if (!urlParams.has("job_alert") && jobProject && projRes.projects.some(project => project.id === jobProject)) {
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
          ...(auth && { authRequired: auth.required, authenticated: auth.authenticated, remoteAccess: auth.remote === true,
            passkeyOnly: auth.remote === true && auth.passkey_only === true }),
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
      const selection = session.requestVersion;
      const tabId = sessionId ? `session:${sessionId}` : null;
      set({ activeProjectId: projectId, activeTabId: tabId, whiteboardSplitOpen: false, splitWorkspaceTabId: null,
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
        if (selection !== session.requestVersion || get().activeTabId !== tabId) return;
        if (sessionId === null) {
          get().startSessionDraft();
        } else {
          const firstActive = visible.find((s) => s.archived_at == null && !get().deletingSessionIds.includes(s.id));
          const target = sessionId ?? firstActive?.id;
          if (target) await get().selectSession(target, preload?.chat?.session.id === target ? preload.chat : undefined, sessionId === undefined);
        }
      } catch (error) {
        if (request === projectRequest) {
          if (selection === session.requestVersion && get().activeTabId === tabId) {
            set({ workspaceLoadError: { message: "Could not load the session list.", retry: () => get().selectProject(projectId, sessionId) } });
          }
          reportError(error);
        }
      } finally {
        if (request === projectRequest && !session.loadingSessionId && get().sessionLoading) set({ sessionLoading: null });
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
      notifyInApp(`Cloned “${project.name}”.`, "success");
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
          void (async () => {
            if (state.remoteAccess && !window.metaHarnessDesktop && await mobilePushHandlesActivity(ev.kind)) return;
            await showNotification(`${prefix ? prefix + " · " : ""}@${ev.member_handle} ${status}.`.slice(0, 200), ev.id, {
              sessionId: ev.session_id,
              open: () => void get().openNotificationSession(ev.session_id).catch(reportError),
            });
          })().catch(() => undefined);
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
      if (session.bufferSessionEvent(eventSessionId, ev)) return;
      if ((ev.type === "chat.message_created" || ev.type === "chat.message_completed") && ev.message.metadata.error === true) {
        const needsSignIn = ev.message.metadata.authentication_required === true;
        notifyInApp(ev.message.content, needsSignIn ? "warning" : "error", needsSignIn ? {
          label: "Open harness settings",
          run: () => set({ settingsOpen: true, settingsSection: "harnesses" }),
        } : undefined);
      }
      const activeSid = get().activeSession?.id;
      switch (ev.type) {
        case "chat.request_turns": {
          if (ev.session_id === activeSid) set(s => ({ requestTurns: { ...s.requestTurns, ...ev.turns } }));
          break;
        }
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
            session.refreshTrajectoriesAfterTurn(ev.message.session_id);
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
          const previous = get().memberStatuses[ev.handle];
          const chainId = ev.chain_id ?? (ev.turn_id && previous?.turnId === ev.turn_id ? previous.chainId : undefined);
          set((s) => ({
            memberStatuses: {
              ...s.memberStatuses,
              [ev.handle]: { status: ev.status, turnId: ev.turn_id, ...(chainId && { chainId }) },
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
            session.invalidateDiffRequest(ev.commit);
            set({ sessionDiffSummary: { commit: ev.commit, integration_branch: ev.integration_branch, ahead_commits: ev.ahead_commits, diff_stat: ev.diff_stat } });
            if (get().diffModalOpen || get().workspaceTabs.some((tab) => tab.kind === "diff" && tab.sessionId === ev.session_id)) void get().refreshSessionDiff(false, ev.commit);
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
            sessions: !ev.session.side_chat_parent_id && s.activeProjectId === ev.session.project_id && !session.isPendingDraft(s.activeProjectId, ev.session.id)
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
            session.invalidateContextRequest();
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
