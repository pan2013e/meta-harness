import { expect, it, vi } from "vitest";
import { api } from "../../api/client";
import { discardFile } from "./workspaceChanges";

const state = vi.hoisted(() => ({
  activeSession: { id: "s", isolation_mode: "worktree_per_member" },
  workspaceTabs: [],
  sessionDiff: {},
  sessionDiffStatus: "ready",
  refreshSessionDiff: vi.fn(),
  closeTab: vi.fn(),
}));
vi.mock("../../store/useAppStore", () => ({ useAppStore: { getState: () => state } }));
vi.mock("../../api/client", () => ({ api: { revertWorkspaceFile: vi.fn().mockResolvedValue({ reverted: true, commit: "reverted" }) } }));
vi.mock("../../inAppNotifications", () => ({ notifyInApp: vi.fn(), reportInAppError: vi.fn() }));
vi.mock("./confirm", () => ({ confirm: vi.fn().mockResolvedValue(true) }));

it("refreshes the review once and invalidates both file tabs after reverting a rename", async () => {
  const events: unknown[] = [];
  const record = (event: Event) => events.push((event as CustomEvent<unknown>).detail);
  window.addEventListener("mh-workspace-changed", record);
  try {
    await discardFile("s", {
      path: "new.txt", old_path: "old.txt", fingerprint: "reviewed", status: "R",
      additions: 0, deletions: 0, binary: false,
    });
  } finally {
    window.removeEventListener("mh-workspace-changed", record);
  }
  expect(api.revertWorkspaceFile).toHaveBeenCalledWith("s", "new.txt", "reviewed", "old.txt");
  expect(state.closeTab).toHaveBeenCalledWith("file:s:new.txt");
  expect(events).toEqual([{ sessionId: "s", path: "new.txt" }, { sessionId: "s", path: "old.txt" }]);
  expect(state.refreshSessionDiff).toHaveBeenCalledTimes(1);
  expect(state.refreshSessionDiff).toHaveBeenCalledWith(false, "reverted");
});
