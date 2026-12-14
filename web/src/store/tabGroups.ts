import type { WorkspaceSlice, WorkspaceTab } from "./workspaceSlice";
import type { AppState } from "./useAppStore";

export function tabGroup(tab: WorkspaceTab): string {
  if ("groupId" in tab && tab.groupId) return tab.groupId;
  if ("sessionId" in tab && tab.sessionId) return `session:${tab.sessionId}`;
  const project = "projectId" in tab ? tab.projectId : null;
  return `draft:${project ?? "quick"}`;
}

export function currentGroup(state: AppState) {
  const tab = state.workspaceTabs.find(item => item.id === state.activeTabId);
  if (tab) return tabGroup(tab);
  if (state.activeTabId?.startsWith("session:")) return state.activeTabId;
  return state.activeSession ? `session:${state.activeSession.id}` : `draft:${state.activeProjectId ?? "quick"}`;
}

export function groupTabs(state: AppState) {
  const group = currentGroup(state);
  return state.workspaceTabs.filter(tab => tabGroup(tab) === group);
}

// A split board is a pane, not an open tab. Remember its board ID separately
// from the global project selection so two chats can use different boards.
export function splitSelection(state: WorkspaceSlice, group: string, id: string | null) {
  const board = id?.startsWith("board:") ?? false;
  return {
    splitTabByGroup: { ...state.splitTabByGroup, [group]: id },
    splitWorkspaceTabId: board ? null : id,
    whiteboardSplitOpen: board,
  };
}

export function tabSelection(state: WorkspaceSlice, tab: WorkspaceTab) {
  const group = tabGroup(tab);
  const split = state.splitTabByGroup[group];
  const keep = split && split !== tab.id && (split.startsWith("board:")
    ? tab.kind !== "whiteboard"
    : state.workspaceTabs.some(item => item.id === split && tabGroup(item) === group));
  return {
    activeTabId: tab.id,
    activeTabByGroup: { ...state.activeTabByGroup, [group]: tab.id },
    ...splitSelection(state, group, keep ? split : null),
  };
}

export function withoutTabSelections(state: WorkspaceSlice, remaining: WorkspaceTab[]) {
  const ids = new Set(remaining.map(tab => tab.id));
  const groups = new Set(remaining.map(tabGroup));
  return {
    activeTabByGroup: Object.fromEntries(Object.entries(state.activeTabByGroup)
      .filter(([group, id]) => groups.has(group) && ids.has(id))),
    splitTabByGroup: Object.fromEntries(Object.entries(state.splitTabByGroup)
      .filter(([group, id]) => groups.has(group) && id && (id.startsWith("board:") || ids.has(id)))),
    splitWorkspaceTabId: state.splitWorkspaceTabId && ids.has(state.splitWorkspaceTabId) ? state.splitWorkspaceTabId : null,
  };
}
