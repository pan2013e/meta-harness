import { currentGroup, splitSelection, tabGroup, tabSelection, withoutTabSelections } from "./tabGroups";
import type { StoreApi } from "zustand";
import { api } from "../api/client";
import { confirm } from "../components/common/confirm";
import { notifyInApp } from "../inAppNotifications";
import type { FileDiff, Session, SessionActivity, SessionMember, WhiteboardSummary } from "../types/api";
import { composerDraftKey } from "./draftSlice";
import { compareSessions } from "./sessionSlice";
import type { AppState } from "./useAppStore";

export interface FileLocation { startLine: number; endLine?: number; column?: number }

export interface DiffDraft {
  diff: FileDiff;
  text: string;
  etag: string;
}

export type WorkspaceTab =
  | { kind: "session"; id: string; sessionId: string; projectId: string | null; title: string }
  | { kind: "diff"; path?: string; draft?: DiffDraft; id: string; sessionId: string; projectId: string | null; title: string }
  | { kind: "file"; groupId?: string; id: string; sessionId: string | null; projectId: string | null; path: string; title: string; location?: FileLocation; dirty?: boolean }
  | { kind: "port"; groupId?: string; id: string; sessionId: string; port: number; path: string; title: string }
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

export interface WorkspaceSlice {
  diffModalOpen: boolean;
  workspaceTabs: WorkspaceTab[];
  activeTabId: string | null;
  activeTabByGroup: Record<string, string>;
  splitTabByGroup: Record<string, string | null>;
  sideChatUpdates: Record<string, Pick<Session, "title" | "orchestrator_member" | "updated_at" | "side_chat_parent_id">>;
  syncSideChat: (session: Session) => void;
  whiteboardSplitOpen: boolean;
  splitWorkspaceTabId: string | null;
  whiteboardSplitWidthPct: number;
  setDiffModalOpen: (open: boolean, path?: string) => void;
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
  openSessionTab: (sessionId: string, restore?: boolean) => Promise<void>;
  sessionActivity: Record<string, SessionActivity>;
  openNotificationSession: (id: string) => Promise<void>;
  openReferencedChat: (projectId: string | null, chat: string, side?: { id: string; title: string },
    jump?: { sessionId: string; messageId: string; seq: number }) => Promise<void>;
  messageJump: { sessionId: string; messageId: string; seq: number } | null;
  activateTab: (tabId: string) => Promise<void>;
  closeTab: (tabId: string) => void;
  openSideChatTab: (parentId: string, sideId: string, title: string) => void;
  setWorkspaceSplit: (tabId: string | null) => void;
  startSessionDraft: () => void;
}

interface WorkspaceDependencies {
  clearSession: () => void;
  projectRequest: () => number;
  sessionRequest: () => number;
  whiteboardInScope: (board: WhiteboardSummary) => boolean;
  releasePendingDraft: (projectId: string | null) => Session | undefined;
}

export function createWorkspaceSlice(
  set: StoreApi<AppState>["setState"],
  get: StoreApi<AppState>["getState"],
  { clearSession, projectRequest, sessionRequest, whiteboardInScope, releasePendingDraft }: WorkspaceDependencies,
) {
  let tabActivation = 0;
  let referenceRequest = 0;

  const showTab = (tab: WorkspaceTab, activate = true) => {
    if (activate && get().activeTabId !== tab.id) tabActivation++;
    set((state) => ({
      workspaceTabs: state.workspaceTabs.some(({ id }) => id === tab.id)
        ? state.workspaceTabs.map((item) => item.id === tab.id ? tab : item)
        : [...state.workspaceTabs, tab],
      ...(activate && tabSelection(state, tab)),
    }));
  };

  const showSessionTab = (session: Session, activate = true, restore = false) => {
    const id = `session:${session.id}`;
    const saved = get().activeTabByGroup[id];
    const child = activate && restore && saved !== id && get().workspaceTabs.find(tab => tab.id === saved && tabGroup(tab) === id);
    showTab({ id, kind: "session", sessionId: session.id, projectId: session.project_id, title: session.title }, activate && !child);
    if (child) showTab(child);
  };

  // A read-only link opened inside a side chat belongs to its parent workspace.
  const previewGroup = (sessionId: string) => {
    const side = get().workspaceTabs.find(tab => tab.kind === "side" && tab.sideId === sessionId);
    return side ? tabGroup(side) : undefined;
  };

  const closeSessionTabs = (sessionId: string) => {
    const tabs = get().workspaceTabs.filter(tab => tabGroup(tab) === `session:${sessionId}`);
    for (const tab of tabs) get().closeTab(tab.id);
  };

  const syncSessionTabs = (session: Session) => {
    if (session.side_chat_parent_id) {
      get().syncSideChat(session);
      return;
    }
    const shellId = `shell:${session.id}`;
    if (session.archived_at != null) get().closeTab(shellId);
    const id = `session:${session.id}`;
    if (get().workspaceTabs.some(tab => tab.id === id && tab.title !== session.title)) {
      set(state => ({ workspaceTabs: state.workspaceTabs.map(tab => tab.id === id ? { ...tab, title: session.title } : tab) }));
    }
  };

  const slice: WorkspaceSlice = {
    workspaceTabs: [],
    activeTabByGroup: {},
    splitTabByGroup: {},
    sideChatUpdates: {},
    syncSideChat: ({ id, title, orchestrator_member, updated_at, side_chat_parent_id }) => {
      if (!side_chat_parent_id || get().sideChatUpdates[id]?.updated_at > updated_at) return;
      set(state => ({
        sideChatUpdates: { ...state.sideChatUpdates, [id]: { title, orchestrator_member, updated_at, side_chat_parent_id } },
        workspaceTabs: state.workspaceTabs.map(tab => tab.kind === "side" && tab.sideId === id ? { ...tab, title } : tab),
      }));
    },
    activeTabId: null,
    messageJump: null,
    sessionActivity: {},
    whiteboardSplitOpen: false,
    splitWorkspaceTabId: null,
    whiteboardSplitWidthPct: 46,
    diffModalOpen: false,
    setDiffModalOpen: (open, path) => {
      const session = get().activeSession;
      if (!open) {
        set({ diffModalOpen: false });
        if (session) get().closeTab(`diff:${session.id}`);
        return;
      }
      if (!session) return;
      const id = `diff:${session.id}`;
      const existing = get().workspaceTabs.find(tab => tab.id === id);
      if (existing?.kind === "diff") {
        if (path && existing.draft && existing.draft.diff.path !== path) {
          notifyInApp("Save or discard the current diff draft before changing files.", "warning");
        }
        showTab({ ...existing, path: existing.draft?.diff.path ?? path ?? existing.path });
      } else {
        showTab({ kind: "diff", id, path, title: "Review changes", projectId: session.project_id, sessionId: session.id });
      }
      void get().refreshSessionDiff();
    },
    openFileTab: (sessionId, path, location) => {
      set({ diffModalOpen: false });
      const { activeSession, activeProjectId } = get();
      const projectId = activeSession?.id === sessionId ? activeSession.project_id : activeProjectId;
      const id = `file:${sessionId}:${path}`;
      const existing = get().workspaceTabs.find((tab) => tab.kind === "file" && tab.id === id);
      const dirty = existing?.kind === "file" && existing.dirty;
      showTab({ id, kind: "file", groupId: previewGroup(sessionId), sessionId, projectId, path, location, dirty,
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
      showTab({ id: `port:${sessionId}:${port}:${path}`, kind: "port", groupId: previewGroup(sessionId), sessionId, port, path, title: `Port ${port} preview` });
    },
    openShellTab: () => {
      const { activeSession, members, projects, sessionLoading, workspaceLoadError, workspaceTabs } = get();
      if (!activeSession || sessionLoading || workspaceLoadError || activeSession.archived_at != null) return;
      const id = `shell:${activeSession.id}`;
      const existing = workspaceTabs.find(tab => tab.id === id);
      if (existing) {
        showTab(existing);
        return;
      }
      const project = projects.find((item) => item.id === activeSession.project_id);
      showTab({
        kind: "shell", id, sessionId: activeSession.id, projectId: activeSession.project_id,
        title: "Shell",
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
      const group = currentGroup(state);
      const targetId = opts?.boardId ?? state.activeWhiteboard?.id ?? state.activeSession?.active_whiteboard_id ?? state.whiteboards[0]?.id;
      if (!targetId) {
        await get().loadWhiteboards();
      }
      if (currentGroup(get()) !== group) return;
      const nextId = opts?.boardId ?? get().activeWhiteboard?.id ?? get().activeSession?.active_whiteboard_id ?? get().whiteboards[0]?.id;
      if (nextId && get().activeWhiteboard?.id !== nextId) {
        await get().selectWhiteboard(nextId);
      }
      const board = get().activeWhiteboard;
      if (currentGroup(get()) !== group || !board || !whiteboardInScope(board) || (opts?.boardId && board.id !== opts.boardId)) return;
      const wide = typeof window !== "undefined" && window.innerWidth >= 1024;
      const canSplit = wide && (get().activeSession !== null || get().activeProjectId !== null);
      const useSplit = opts?.preferSplit === true && canSplit;
      if (useSplit) {
        const active = get().workspaceTabs.find((t) => t.id === get().activeTabId);
        if (active && active.kind !== "session" && active.kind !== "draft" && get().activeSession) {
          showSessionTab(get().activeSession!);
        }
        set(splitSelection(get(), group, `board:${board.id}`));
      } else {
        showTab({
          id: `whiteboard:${group}:${board.id}`,
          kind: "whiteboard",
          boardId: board.id,
          projectId: board.project_id ?? null,
          sessionId: state.activeSession?.id ?? board.session_id ?? null,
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
    setWhiteboardSplitOpen: (open) => set(state => splitSelection(state, currentGroup(state), open && state.activeWhiteboard ? `board:${state.activeWhiteboard.id}` : null)),
    setWhiteboardSplitWidthPct: (pct) => set({ whiteboardSplitWidthPct: Math.min(68, Math.max(28, Math.round(pct))) }),
    openSessionTab: async (sessionId, restore = true) => {
      const active = get().activeSession;
      if (active?.id === sessionId) {
        showSessionTab(active);
      } else {
        tabActivation++;
        await get().selectSession(sessionId, undefined, restore);
      }
    },
    openNotificationSession: async (id) => {
      const request = ++referenceRequest;
      const [tab, project, chat] = [tabActivation, projectRequest(), sessionRequest()];
      const session = await api.sessionReference(id);
      if (request !== referenceRequest || tab !== tabActivation || project !== projectRequest() || chat !== sessionRequest()) return;
      await get().openReferencedChat(session.project_id, session.side_chat_parent_id ?? id,
        session.side_chat_parent_id ? { id, title: session.title } : undefined);
    },
    openReferencedChat: async (projectId, chat, side, jump) => {
      const request = ++referenceRequest;
      const opened = get().activeProjectId !== projectId ? get().selectProject(projectId, chat) : get().openSessionTab(chat, false);
      const [tab, project] = [tabActivation, projectRequest()];
      await opened;
      const state = get();
      if (request !== referenceRequest || tab !== tabActivation || project !== projectRequest() ||
          state.activeProjectId !== projectId || state.activeSession?.id !== chat ||
          state.activeTabId !== `session:${chat}` || state.workspaceLoadError) return;
      if (side) state.openSideChatTab(chat, side.id, side.title);
      if (jump) set({ messageJump: jump });
    },
    activateTab: async (tabId) => {
      const tab = get().workspaceTabs.find(({ id }) => id === tabId);
      if (!tab) return;
      const activation = ++tabActivation;
      set(tabSelection(get(), tab));
      if (tab.kind === "session") {
        if (get().activeProjectId !== tab.projectId) await get().selectProject(tab.projectId, tab.sessionId);
        else if (get().activeSession?.id !== tab.sessionId) await get().selectSession(tab.sessionId);
      } else if (tab.kind === "diff") {
        if (get().activeProjectId !== tab.projectId) await get().selectProject(tab.projectId, tab.sessionId);
        else if (get().activeSession?.id !== tab.sessionId) await get().selectSession(tab.sessionId);
        if (activation === tabActivation && get().activeSession?.id === tab.sessionId &&
            get().workspaceTabs.some(({ id }) => id === tabId)) {
          set(tabSelection(get(), tab));
          if (tab.kind === "diff") void get().refreshSessionDiff();
        }
      } else if (tab.kind === "draft") {
        if (get().activeProjectId !== tab.projectId) await get().selectProject(tab.projectId, null);
        else get().startSessionDraft();
      } else if (tab.kind === "whiteboard") {
        if (get().activeProjectId !== tab.projectId) {
          await get().selectProject(tab.projectId, tab.sessionId ?? undefined);
        } else if (!tab.projectId && tab.sessionId && get().activeSession?.id !== tab.sessionId) {
          await get().selectSession(tab.sessionId);
        }
        if (activation !== tabActivation || !get().workspaceTabs.some(({ id }) => id === tabId)) return;
        await get().selectWhiteboard(tab.boardId);
        if (activation === tabActivation && get().activeWhiteboard?.id === tab.boardId &&
            get().workspaceTabs.some(({ id }) => id === tabId)) {
          set(tabSelection(get(), tab));
        }
      }
    },
    openSideChatTab: (parentId, sideId, title) => {
      if (get().activeSession?.id !== parentId) return;
      showTab({ kind: "side", id: `side:${sideId}`, sideId, sessionId: parentId,
        projectId: get().activeProjectId, title: get().sideChatUpdates[sideId]?.title ?? title });
    },
    setWorkspaceSplit: (tabId) => {
      const group = currentGroup(get());
      if (!tabId) { set(splitSelection(get(), group, null)); return; }
      const tab = get().workspaceTabs.find((candidate) => candidate.id === tabId);
      if (!tab || tabGroup(tab) !== group || (tab.kind !== "shell" && tab.kind !== "side" && tab.kind !== "diff") || window.innerWidth < 1024) return;
      set(splitSelection(get(), group, tabId));
      void get().openSessionTab(tab.sessionId);
    },
    closeTab: async (tabId) => {
      const candidate = get().workspaceTabs.find(({ id }) => id === tabId);
      if (((candidate?.kind === "file" && candidate.dirty) || (candidate?.kind === "diff" && candidate.draft)) && !await confirm({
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
        const pending = releasePendingDraft(tab.projectId);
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
      const group = tabGroup(tab);
      const siblings = remaining.filter(item => tabGroup(item) === group);
      const position = workspaceTabs.slice(0, index).filter(item => tabGroup(item) === group).length;
      const next = siblings[Math.min(position, siblings.length - 1)];
      set({ workspaceTabs: remaining, ...withoutTabSelections(get(), remaining) });
      if (activeTabId !== tabId) return;
      const session = get().activeSession;
      if (next) void get().activateTab(next.id);
      else if (tab.kind !== "session" && session && group === `session:${session.id}`) {
        showSessionTab(session);
      } else {
        clearSession();
        set({ activeTabId: null, whiteboardSplitOpen: false, splitWorkspaceTabId: null });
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

  };

  return {
    slice, showSessionTab, closeSessionTabs, syncSessionTabs,
    invalidateTabActivation: () => { tabActivation++; },
  };
}
