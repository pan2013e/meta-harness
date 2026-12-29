import { api } from "../../api/client";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { WorkspaceTab } from "../../store/workspaceSlice";
import type { ChangedFile } from "../../types/api";
import { confirm } from "./confirm";

export function hasDraft(tabs: WorkspaceTab[], sessionId: string, path?: string) {
  return tabs.some(tab => "sessionId" in tab && tab.sessionId === sessionId && (
    (tab.kind === "file" && tab.dirty && (!path || tab.path === path)) ||
    (tab.kind === "diff" && tab.draft && (!path || tab.draft.diff.path === path))
  ));
}

export function workspaceChanged(sessionId: string, {
  path, original, commit,
}: { path?: string; original?: string; commit?: string | null }) {
  const state = useAppStore.getState();
  if (state.activeSession?.id === sessionId && state.activeSession.isolation_mode === "worktree_per_member") {
    void state.refreshSessionDiff(false, commit);
  }
  // The diff belongs to the session, but a rename can affect two open editors.
  for (const changed of original ? [path, original] : [path]) {
    window.dispatchEvent(new CustomEvent("mh-workspace-changed", { detail: { sessionId, path: changed } }));
  }
}

export async function discardFile(
  sessionId: string,
  { path, old_path, status, fingerprint }: ChangedFile,
  onNavigate?: () => void,
) {
  const original = status === "R" && old_path ? old_path : undefined;
  const blocked = () => {
    const tabs = useAppStore.getState().workspaceTabs;
    return hasDraft(tabs, sessionId, path) || (!!original && hasDraft(tabs, sessionId, original));
  };
  if (blocked()) {
    notifyInApp("Save or discard the open draft before reverting this file.", "warning");
    return;
  }
  const review = useAppStore.getState().sessionDiff;
  const removing = status === "A" || status === "C" || status === "R";
  if (!await confirm({
    title: "Discard file changes?",
    body: original
      ? `Restore ${original} to the session base and delete ${path}. This replaces all changes to this file in the session checkout.`
      : removing
      ? `Delete ${path} from the session checkout. This path was not in the session base.`
      : `Restore ${path} to the session base. This replaces all changes to this file in the session checkout.`,
    confirmLabel: "Discard file",
    tone: "danger",
  }) || blocked() || useAppStore.getState().activeSession?.id !== sessionId) return;
  const current = useAppStore.getState();
  if (current.sessionDiffStatus !== "ready" || current.sessionDiff !== review) {
    notifyInApp("Changes were refreshed. Review the file again before discarding.", "warning");
    return;
  }
  try {
    const result = await api.revertWorkspaceFile(sessionId, path, fingerprint, original);
    if (!result.reverted) return;
    if (removing && result.warning?.path !== path && !blocked()) await useAppStore.getState().closeTab(`file:${sessionId}:${path}`);
    workspaceChanged(sessionId, { path, original, commit: result.commit });
    if (result.warning) {
      const { message, path: recoveryPath } = result.warning;
      notifyInApp(message, "warning", {
        label: "Open file",
        run: async () => {
          if (useAppStore.getState().activeSession?.id !== sessionId) {
            await useAppStore.getState().openReferencedChat(current.activeProjectId, sessionId);
            if (useAppStore.getState().activeSession?.id !== sessionId) return;
          }
          useAppStore.getState().openFileTab(sessionId, recoveryPath);
          onNavigate?.();
        },
      });
      return;
    }
    notifyInApp(`Discarded changes to ${path}.`, "success");
  } catch (error) {
    reportInAppError(error);
    // The file may have changed outside the app. Show what is there now.
    workspaceChanged(sessionId, { path });
  }
}
