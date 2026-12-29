import { tabGroup, withoutTabSelections } from "./tabGroups";
import type { StoreApi } from "zustand";
import { api, WsHubClient, type ChatSnapshot } from "../api/client";
import { notifyInApp, reportInAppError } from "../inAppNotifications";
import type {
  ChatMessage, DiscoveredConfigOption, MemberStatus, MessageOptions, PendingPermissionView,
  PermissionRule, RequestTurns, Session, SessionContextReport, SessionDiffReport, SessionDiffSummary,
  SessionMember, TurnTrajectory, WsEvent,
} from "../types/api";
import { canChooseWorkspace, composerDraftKey, discardResolvedQuestionDrafts, EMPTY_COMPOSER_DRAFT, saveComposerModelOverrides, type PendingDraftSession } from "./draftSlice";
import { selectOrchestrator } from "./orchestratorSelection";
import type { AppState } from "./useAppStore";
import type { WorkspaceTab } from "./workspaceSlice";

interface HopPausedBanner {
  chain_id: string;
  hops_used: number;
  max_hops: number;
  handoff?: [string, number] | null;
  pending_targets: string[];
}

export interface SessionSlice {
  sessions: Session[];
  deletingSessionIds: string[];
  activeSession: Session | null;
  sessionLoading: { sessionId: string | null } | null;
  workspaceLoadError: { message: string; retry: () => Promise<void> } | null;
  members: SessionMember[];
  memberOptions: Record<string, DiscoveredConfigOption[]>;
  memberStatuses: Record<string, { status: MemberStatus; turnId: string | null; chainId?: string }>;
  permissionRules: PermissionRule[];
  pendingPermissions: PendingPermissionView[];
  sessionDiff: SessionDiffReport | null;
  sessionDiffSummary: SessionDiffSummary | null;
  sessionDiffStatus: "ready" | "loading" | "error";
  sessionContext: SessionContextReport | null;
  hopPaused: HopPausedBanner | null;

  messages: ChatMessage[];
  requestTurns: RequestTurns;
  hasOlderMessages: boolean;
  loadingOlderMessages: boolean;
  loadOlderMessages: () => Promise<void>;
  trajectories: TurnTrajectory[];
  connectSideChat: (sessionId: string) => () => void;
  selectSession: (sessionId: string, preload?: ChatSnapshot, restore?: boolean) => Promise<void>;
  renameSession: (sessionId: string, title: string) => Promise<void>;
  setSessionPinned: (sessionId: string, pinned: boolean) => Promise<void>;
  forkSession: (sessionId: string, throughSeq?: number) => Promise<void>;
  archiveSession: (sessionId: string, archived: boolean) => Promise<void>;
  deleteSessionById: (sessionId: string) => Promise<void>;
  refreshSessionDiff: (summaryOnly?: boolean, commit?: string | null) => Promise<void>;
  refreshSessionContext: () => Promise<void>;

  sendMessage: (
    content: string,
    opts?: MessageOptions
  ) => Promise<void>;

  stopAll: () => Promise<void>;
  continueHopChain: (chainId: string) => Promise<void>;
}

export async function updateAndReloadSession(
  getState: StoreApi<AppState>["getState"],
  sessionId: string,
  update: (sessionId: string) => Promise<unknown>,
): Promise<void> {
  const { selectSession } = getState();
  await update(sessionId);
  if (getState().activeSession?.id === sessionId) await selectSession(sessionId);
}

export function streamRevision(message: ChatMessage): number {
  const revision = message.metadata.stream_revision;
  return typeof revision === "number" ? revision : 0;
}

export const compareSessions = (a: Session, b: Session) =>
  Number(Boolean(b.pinned)) - Number(Boolean(a.pinned)) || b.updated_at - a.updated_at;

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
  requestTurns: {},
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

type CachedChat = Pick<AppState, "messages" | "requestTurns" | "members" | "memberOptions" | "hasOlderMessages" |
  "sessionContext" | "sessionDiffSummary" | "trajectories"> & { activeSession: Session; detailsAt: number };

interface SessionDependencies {
  projectRequest: () => number;
  catchUpTurn: (turnId: string) => Promise<void>;
  cancelTurnLoads: () => void;
  clearSessionWhiteboards: () => void;
  showSessionTab: (session: Session, activate?: boolean, restore?: boolean) => void;
  closeSessionTabs: (sessionId: string) => void;
}

export function createSessionSlice(
  set: StoreApi<AppState>["setState"],
  get: StoreApi<AppState>["getState"],
  { projectRequest, catchUpTurn, cancelTurnLoads, clearSessionWhiteboards, showSessionTab, closeSessionTabs }: SessionDependencies,
) {
  let sessionRequest = 0;
  let sessionFetch: AbortController | undefined;
  let contextRequest = 0;
  let diffRequest = 0;
  let pendingReview: {
    sid: string;
    selected: number;
    commit: string;
    read: ReturnType<typeof api.getSessionDiff>;
  } | undefined;
  let diffSummaryRequest = 0;
  let trajectoryRequest = 0;
  let sessionLoad: { id: string; events: WsEvent[] } | null = null;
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
    const requests = new Set(messages.map(message => message.chain_id));
    rememberChat({
      requestTurns: Object.fromEntries(Object.entries(state.requestTurns).filter(([,turn]) => requests.has(turn.request_id))),
      activeSession, messages: messages.reverse(), members, memberOptions, sessionContext, sessionDiffSummary,
      trajectories, detailsAt, hasOlderMessages: state.hasOlderMessages || messages.length < state.messages.length,
    });
  };

  const clearSession = (sessionLoading: AppState["sessionLoading"] = null, cached?: CachedChat) => {
    cacheActiveChat();
    if (!get().activeProjectId) clearSessionWhiteboards();
    sessionRequest++;
    cancelTurnLoads();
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

  const visibleSessions = (projectId: string | null, sessions: Session[]) => {
    const pending = get().pendingDraftSessions.get(projectId)?.session;
    return pending ? sessions.filter(({ id }) => id !== pending.id) : sessions;
  };

  const dropSession = (id: string) => {
    const state = get();
    const lostSession = state.activeSession?.id === id || sessionLoad?.id === id;
    const belongsToSession = (tab: WorkspaceTab) => tabGroup(tab) === `session:${id}` || ("sessionId" in tab && tab.sessionId === id)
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
    const pendingDraftSessions = new Map(state.pendingDraftSessions);
    for (const [project, pending] of pendingDraftSessions) if (pending.session.id === id) pendingDraftSessions.delete(project);
    const removed = new Set([id, ...state.workspaceTabs.flatMap((tab) =>
      tab.kind === "side" && tab.sessionId === id ? [tab.sideId] : [])]);
    set({ sessions: state.sessions.filter(s => s.id !== id), workspaceTabs: tabs, composerDrafts, pendingDraftSessions, questionDrafts,
      sessionActivity: Object.fromEntries(Object.entries(state.sessionActivity).filter(([id]) => !removed.has(id))),
      ...withoutTabSelections(state, tabs),
      sideChatUpdates: Object.fromEntries(Object.entries(state.sideChatUpdates)
        .filter(([side, update]) => side !== id && update.side_chat_parent_id !== id)),
      ...(lostTab && { activeTabId: null }) });
    if (lostTab) {
      const parent = get().activeSession;
      if (parent && parent.id !== id) showSessionTab(parent);
      else get().startSessionDraft();
    }
  };
  const refreshTrajectoriesAfterTurn = (sessionId: string) => {
    const selected = sessionRequest;
    const request = ++trajectoryRequest;
    void api
      .listTrajectories(sessionId)
      .then((res) => {
        if (selected === sessionRequest && request === trajectoryRequest) {
          set({ trajectories: res.trajectories });
        }
      })
      .catch(() => undefined);
  };

  const savePendingDraft = (projectId: string | null, draft: PendingDraftSession) => {
    set(state => ({ pendingDraftSessions: new Map(state.pendingDraftSessions).set(projectId, draft) }));
  };

  const releasePendingDraft = (projectId: string | null) => {
    const pendingDraftSessions = new Map(get().pendingDraftSessions);
    const pending = pendingDraftSessions.get(projectId);
    if (pendingDraftSessions.delete(projectId)) set({ pendingDraftSessions });
    return pending?.session;
  };

  const slice: SessionSlice = {
    sessions: [],
    deletingSessionIds: [],
    activeSession: null,
    sessionLoading: null,
    workspaceLoadError: null,
    members: [],
    memberOptions: {},
    memberStatuses: {},
    permissionRules: [],
    pendingPermissions: [],
    sessionDiff: null,
    sessionDiffSummary: null,
    sessionDiffStatus: "ready",
    sessionContext: null,
    hopPaused: null,

    messages: [],
    requestTurns: {},
    hasOlderMessages: false,
    loadingOlderMessages: false,
    trajectories: [],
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

    selectSession: async (sessionId: string, preload?: ChatSnapshot, restore = false) => {
      if (get().deletingSessionIds.includes(sessionId)) return;
      const state = get();
      const current = state.activeSession?.id === sessionId;
      const unverified = current && Boolean(state.sessionLoading || state.workspaceLoadError);
      if (!current) set({ activeTabId: `session:${sessionId}`, splitWorkspaceTabId: null, whiteboardSplitOpen: false });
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
        const page = detail.messages ? undefined : await api.listMessages(sessionId);
        const messages = detail.messages ?? page!.messages;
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
            { status, turnId, ...(turnId && detail.live_turn_chains?.[turnId] ? { chainId: detail.live_turn_chains[turnId] } : {}) },
          ])
        );
        set({
          activeSession: detail.session,
          sessionLoading: null,
          workspaceLoadError: null,
          questionDrafts: discardResolvedQuestionDrafts(get().questionDrafts, messages),
          members: detail.members,
          memberOptions: detail.discovered_options ?? {},
          permissionRules: detail.permission_rules,
          pendingPermissions: detail.pending_permissions,
          hopPaused: detail.hop_paused ?? null,
          memberStatuses: statusMap,
          requestTurns: { ...(earlier.length ? get().requestTurns : {}), ...page?.request_turns, ...detail.request_turns },
          ...(detail.sketchboard_plan && {
            sketchboardPlanRuns: {
              ...get().sketchboardPlanRuns,
              [detail.session.id]: detail.sketchboard_plan,
            },
          }),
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
          showSessionTab(detail.session, get().activeTabId === `session:${sessionId}`, restore && !current);
        }
        sessionLoad = null;
        const trajectory = ++trajectoryRequest;
        if (!reuseDetails) void api.listTrajectories(sessionId, signal).then(({ trajectories }) => {
          if (request !== sessionRequest || trajectory !== trajectoryRequest) return;
          detailsAt = Date.now();
          set({ trajectories });
        }).catch(() => undefined);
        if (!detail.context && (!reuseDetails || !cached.sessionContext)) void get().refreshSessionContext();
        const workspace = get();
        const selected = workspace.workspaceTabs.find(tab => tab.id === workspace.activeTabId);
        const split = workspace.splitTabByGroup[`session:${sessionId}`];
        const needsDiff = workspace.diffModalOpen || selected?.kind === "diff" || split === `diff:${sessionId}`;
        if (!detail.session.side_chat_parent_id && (!reuseDetails || !cached.sessionDiffSummary || needsDiff)) {
          void workspace.refreshSessionDiff(!needsDiff);
        }
        const board = selected?.kind === "whiteboard" ? selected.boardId
          : split?.startsWith("board:") ? split.slice(6) : detail.session.active_whiteboard_id;
        if (!detail.session.side_chat_parent_id && (!detail.session.project_id || board)) {
          void workspace.loadWhiteboards({ selectBoardId: board ?? undefined });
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
          reportInAppError(error);
        }
      }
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
      const request = projectRequest();
      pendingForks.add(sessionId);
      notifyInApp("Forking chat…");
      try {
        const { session } = await (throughSeq === undefined ? api.forkSession(sessionId) : api.forkSession(sessionId, throughSeq));
        if (request === projectRequest()) {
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
      const request = projectRequest();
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
      } else if (!archived && request === projectRequest() && selection === sessionRequest && get().activeTabId === activeTabId) {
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

    refreshSessionDiff: async (summaryOnly = false, commit) => {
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
      let read: ReturnType<typeof api.getSessionDiff> | undefined;
      set({ sessionDiffStatus: "loading" });
      try {
        // An edit announces the same commit over WebSocket and HTTP. Share
        // only the read in flight for that commit and this session selection.
        read = commit && pendingReview?.commit === commit &&
          pendingReview.sid === sid && pendingReview.selected === selected
          ? pendingReview.read : api.getSessionDiff(sid);
        pendingReview = commit ? { sid, selected, commit, read } : undefined;
        const { diff } = await read;
        if (request === diffRequest && selected === sessionRequest) {
          const summary = diff && { integration_branch: diff.integration_branch, ahead_commits: diff.ahead_commits, diff_stat: diff.diff_stat };
          set({ sessionDiff: diff, sessionDiffStatus: "ready",
            ...(summaryRequest === diffSummaryRequest ? { sessionDiffSummary: summary } : {}) });
        }
      } catch {
        if (request === diffRequest && selected === sessionRequest) {
          set({ sessionDiffStatus: "error" });
        }
      } finally {
        if (pendingReview?.read === read) pendingReview = undefined;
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

    sendMessage: async (content, opts) => {
      if (!content.trim() && !opts?.images?.length && !opts?.attachments?.length) return;
      const current = get();
      if (current.sessionLoading || current.workspaceLoadError) throw new Error("Open the session before sending a message.");
      const project = current.activeProjectId;
      const request = projectRequest();
      const selection = sessionRequest;
      const draftTab = current.workspaceTabs.find((tab) => tab.id === current.activeTabId && tab.kind === "draft");
      const draftKey = composerDraftKey(current.activeSession?.id, project);
      const optimistic = current.composerDrafts[draftKey]?.pending;
      let sid = current.activeSession?.id;
      let draft: PendingDraftSession | undefined;
      if (!sid) {
        const { orchestrator_member: preferredHandle, isolation_mode, ...settings } = current.composerDrafts[draftKey]?.settings ?? {};
        const { max_hops, guidance_mode, ...initial } = settings;
        let pending = current.pendingDraftSessions.get(project);
        const retrying = !!pending;
        const { currentHandle } = selectOrchestrator({
          probes: current.probes, remote: current.remoteAccess, adapterDefaults: current.adapterDefaults,
          globalPersonas: current.globalPersonas, preferredHandle, pending,
        });
        const orchestrator = currentHandle ? { orchestrator_member: currentHandle } : {};
        if (!pending) {
          const payload = { title: "New session", permission_policy: initial.permission_policy ?? "approve_for_me" as const,
            ...initial, ...orchestrator,
            // The mode is immutable after creation, including when the first send is retried.
            ...(isolation_mode && canChooseWorkspace(current) && { isolation_mode }) };
          const { session, members } = project ? await api.createSession(project, payload) : await api.createStandaloneSession(payload);
          pending = { session, members, defaultMaxHops: session.max_hops };
          savePendingDraft(project, pending);
          if (get().activeProjectId === project) set(s => ({ sessions: s.sessions.filter(item => item.id !== session.id) }));
        }
        const restoreDefaultHops = retrying && max_hops === undefined &&
          ("max_hops" in settings || pending.session.max_hops !== pending.defaultMaxHops);
        const changeOrchestrator = retrying && currentHandle && currentHandle !== pending.session.orchestrator_member;
        if (restoreDefaultHops || changeOrchestrator || (retrying && Object.keys(settings).length > 0) || max_hops !== undefined || guidance_mode !== undefined) {
          const { session } = await api.patchSession(pending.session.id, {
            ...settings,
            ...(restoreDefaultHops && { max_hops: pending.defaultMaxHops }),
            ...(changeOrchestrator && orchestrator),
          });
          pending = { ...pending, session };
          savePendingDraft(project, pending);
        }
        draft = pending;
        if (request !== projectRequest() || selection !== sessionRequest || get().activeTabId !== current.activeTabId) {
          throw new Error("The selected workspace changed before the message could be sent.");
        }
        sid = draft.session.id;
        if (optimistic) get().updateComposerDraft(draftKey, ({ pending }) =>
          pending?.id === optimistic.id ? { pending: { ...pending, preparing: false } } : {});
      }
      set({ hopPaused: null });
      const { message } = await api.postMessage(sid, content, optimistic ? { ...opts, client_message_id: optimistic.id } : opts);
      if (draft) {
        releasePendingDraft(project);
        const { session: created, members: draftMembers } = draft;
        const canSelect = request === projectRequest() && selection === sessionRequest && get().activeTabId === current.activeTabId;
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
          rememberChat({ activeSession: created, messages: [message], requestTurns: {}, members: draftMembers, memberOptions: {},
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
            requestTurns: { ...page.request_turns, ...state.requestTurns },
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

  };

  return {
    slice, clearSession, dropSession, visibleSessions, refreshTrajectoriesAfterTurn,
    get requestVersion() { return sessionRequest; },
    get loadingSessionId() { return sessionLoad?.id; },
    isPendingDraft: (projectId: string | null, sessionId: string) => get().pendingDraftSessions.get(projectId)?.session.id === sessionId,
    releasePendingDraft,
    bufferSessionEvent: (sessionId: string | null, event: WsEvent) => {
      if (!sessionLoad || sessionId !== sessionLoad.id) return false;
      sessionLoad.events.push(event);
      return true;
    },
    clearRecentChats: () => recentChats.clear(),
    resetForSignOut: () => {
      recentChats.clear();
      pendingForks.clear();
      contextRequest++;
      pendingReview = undefined;
      diffRequest++;
    },
    invalidateDiffRequest: (commit?: string) => {
      if (!commit || pendingReview?.commit !== commit) pendingReview = undefined;
      diffRequest++;
    },
    invalidateContextRequest: () => { contextRequest++; },
  };
}
