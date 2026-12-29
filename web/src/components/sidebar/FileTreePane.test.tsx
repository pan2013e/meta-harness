import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import { testSession } from "../../appTestFixtures";
import { useAppStore } from "../../store/useAppStore";
import { FileTreePane } from "./FileTreePane";

const initial = useAppStore.getState();
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  useAppStore.setState(initial, true);
});

it("loads file markers without waiting for a slow header summary", async () => {
  vi.spyOn(api, "workspaceDirectory").mockResolvedValue({ entries: [] });
  let finish!: () => void;
  vi.spyOn(api, "getSessionDiffSummary").mockImplementation(() => new Promise(resolve => {
    finish = () => resolve({ diff: null });
  }));
  const review = vi.spyOn(api, "getSessionDiff").mockResolvedValue({ diff: null });
  useAppStore.setState({ activeSession: { ...testSession, isolation_mode: "worktree_per_member" } });
  const summary = useAppStore.getState().refreshSessionDiff(true);
  render(<FileTreePane target={{ kind: "session", id: testSession.id }} />);
  expect(review).toHaveBeenCalledExactlyOnceWith(testSession.id);
  finish();
  await summary;
  expect(review).toHaveBeenCalledTimes(1);
});

it.each(["busy", "shared", "other"])("avoids a redundant or unrelated review for a %s session", state => {
  vi.spyOn(api, "workspaceDirectory").mockResolvedValue({ entries: [] });
  const review = vi.spyOn(api, "getSessionDiff").mockResolvedValue({ diff: null });
  useAppStore.setState({
    activeSession: { ...testSession, isolation_mode: state === "shared" ? "shared_cwd" : "worktree_per_member" },
    sessionDiffStatus: state === "busy" ? "loading" : "ready",
  });
  render(<FileTreePane target={{ kind: "session", id: state === "other" ? "other" : testSession.id }} />);
  expect(review).not.toHaveBeenCalled();
});

it("does not start a full review for a known clean checkout", () => {
  vi.spyOn(api, "workspaceDirectory").mockResolvedValue({ entries: [] });
  const review = vi.spyOn(api, "getSessionDiff").mockResolvedValue({ diff: null });
  useAppStore.setState({
    activeSession: { ...testSession, isolation_mode: "worktree_per_member" },
    sessionDiffSummary: { integration_branch: "integration", ahead_commits: 0,
      diff_stat: { files_changed: 0, insertions: 0, deletions: 0 } },
  });
  render(<FileTreePane target={{ kind: "session", id: testSession.id }} />);
  expect(review).not.toHaveBeenCalled();
});
