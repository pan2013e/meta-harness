import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, api } from "../../api/client";
import { useInAppNotifications } from "../../inAppNotifications";
import { ChatStoreContext } from "../../store/chatStore";
import { createAppStore } from "../../store/useAppStore";
import type { ChatMessage, Session } from "../../types/api";
import { finishConfirmation, useConfirmationQueue } from "../common/confirm";
import { GitHandoffReport } from "./GitHandoffReport";
import { WorkspaceCheckpointNotice } from "./WorkspaceCheckpointNotice";

const session: Session = {
  id: "session", project_id: null, title: "Fixture", base_branch: null, base_commit_sha: null,
  integration_branch: null, integration_wt_path: null, isolation_mode: "worktree_per_member",
  orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
  permission_policy: "require_approval", working_summary: "", created_at: 0, updated_at: 0,
};

const offer: ChatMessage = {
  id: "offer", seq: 1, session_id: session.id, chain_id: "chain", parent_msg_id: null,
  sender_kind: "system", sender_id: "git-broker", recipients: ["codex"],
  kind: "merge_notice", content: "Skipped automatic Git checkpoint.",
  turn_id: "turn", metadata: { existing_workspace_changes: true }, created_at: 0,
};

const saved: ChatMessage = {
  ...offer, id: "saved", seq: 2, content: "Saved workspace changes.",
  metadata: { checkpoint_for: offer.id },
};

function report(commitExists: boolean): ChatMessage {
  return {
    ...offer,
    metadata: {
      git_handoff_report: {
        reported_commit: "a".repeat(40),
        commit_exists: commitExists,
        changes: {
          staged: { count: 3, paths: ["docs/guide.md"] },
          unstaged: { count: 1, paths: ["src/app.ts"] },
          untracked: { count: 0, paths: [] },
        },
        recovery_ref: "refs/mh-recovery/session/turn",
      },
    },
  };
}

function showCheckpoint(messages = [offer]) {
  const store = createAppStore();
  store.setState({ activeSession: session, messages });
  render(
    <ChatStoreContext.Provider value={store}>
      <WorkspaceCheckpointNotice message={offer} />
    </ChatStoreContext.Provider>,
  );
  return store;
}

function confirmCheckpoint() {
  const [request] = useConfirmationQueue.getState().requests;
  expect(request?.options.title).toBe("Checkpoint these changes?");
  act(() => finishConfirmation(request, true));
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  useConfirmationQueue.setState({ requests: [] });
  useInAppNotifications.setState({ items: [] });
});

describe("failed Git handoff report", () => {
  it("shows file counts and the number of paths omitted", () => {
    render(<GitHandoffReport message={report(true)} />);

    expect(screen.getByText("aaaaaaa")).toBeTruthy();
    fireEvent.click(screen.getByText("Staged 3"));
    expect(screen.getByText("docs/guide.md")).toBeTruthy();
    expect(screen.getByText("2 more")).toBeTruthy();
    expect(screen.getByText("Unstaged 1")).toBeTruthy();
    expect(screen.getByText("Untracked 0")).toBeTruthy();
  });

  it("labels a reported commit that could not be verified", () => {
    render(<GitHandoffReport message={report(false)} />);
    expect(screen.getByText(/Commit could not be verified/)).toBeTruthy();
  });
});

describe("workspace checkpoint offer", () => {
  it("hides the action after the offered checkpoint is saved", () => {
    showCheckpoint([offer, saved]);
    expect(screen.queryByRole("region", { name: "Workspace checkpoint" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Checkpoint these changes" })).toBeNull();
  });

  it("waits for confirmation before publishing and inserts the saved notice", async () => {
    const checkpoint = vi.spyOn(api, "checkpointWorkspace").mockResolvedValue(saved);
    const store = showCheckpoint();
    fireEvent.click(screen.getByRole("button", { name: "Checkpoint these changes" }));
    expect(checkpoint).not.toHaveBeenCalled();
    confirmCheckpoint();
    await waitFor(() => expect(store.getState().messages).toContainEqual(saved));
    expect(checkpoint).toHaveBeenCalledWith(session.id, offer.id);
    expect(screen.queryByRole("button", { name: "Checkpoint these changes" })).toBeNull();
  });

  it("shows a conflict when the checkout changed since the offer", async () => {
    const message = "The checkout changed since this offer.";
    vi.spyOn(api, "checkpointWorkspace").mockRejectedValue(new ApiError(message, 409));
    const store = showCheckpoint();
    fireEvent.click(screen.getByRole("button", { name: "Checkpoint these changes" }));
    confirmCheckpoint();
    await waitFor(() => expect(useInAppNotifications.getState().items)
      .toContainEqual(expect.objectContaining({ message, severity: "error" })));
    expect(store.getState().messages).toEqual([offer]);
    expect(screen.getByRole("button", { name: "Checkpoint these changes" })).toBeTruthy();
  });
});
