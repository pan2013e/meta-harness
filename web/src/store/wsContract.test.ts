import { expect, it } from "vitest";
import { contract } from "../types/wsContract.fixture";
import { useAppStore } from "./useAppStore";

it("handles the same status, permission, Git and handoff payloads as Rust", () => {
  const original = useAppStore.getState();
  try {
    useAppStore.setState({ activeSession: {
      id: "chat", title: "Review", project_id: null, isolation_mode: "shared_cwd",
      base_branch: null, base_commit_sha: null, integration_branch: null, integration_wt_path: null,
      orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
      permission_policy: "require_approval", working_summary: "", created_at: 0, updated_at: 0,
    } });
    for (const event of contract.events) original.handleWsEvent(event);
    const state = useAppStore.getState();
    expect(state.memberStatuses.codex).toEqual({ status: "running_tool", turnId: "turn" });
    expect(state.pendingPermissions[0].options[0].option_id).toBe("once");
    expect(state.sessionDiffSummary?.diff_stat).toEqual({ files_changed: 1, insertions: 3, deletions: 1 });
    expect(state.hopPaused?.handoff).toEqual(["msg", 12]);
  } finally {
    useAppStore.setState(original, true);
  }
});
