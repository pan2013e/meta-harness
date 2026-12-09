import { create } from "zustand";
import { api } from "./api/client";
import { notifyInApp, reportInAppError } from "./inAppNotifications";

type PushTarget = { expected_branch?: string; expected_head_sha?: string };

export const useProjectPush = create<{
  pending: ReadonlySet<string>;
  push: (projectId: string, target?: PushTarget) => Promise<void>;
}>((set, get) => ({
  pending: new Set(),
  push: async (projectId, target) => {
    if (get().pending.has(projectId)) return;
    set(({ pending }) => ({ pending: new Set(pending).add(projectId) }));
    try {
      const { message } = await api.gitPushProject(projectId, target);
      notifyInApp(message, "success");
    } catch (error) {
      reportInAppError(error);
    } finally {
      set(({ pending }) => {
        const next = new Set(pending);
        next.delete(projectId);
        return { pending: next };
      });
    }
  },
}));
