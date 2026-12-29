import { act, fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { api } from "../../api/client";
import { testSession } from "../../appTestFixtures";
import { useAppStore } from "../../store/useAppStore";
import { DiffReviewModal } from "./DiffReviewModal";

vi.mock("./preview/MonacoDiffPreview", () => ({
  default: ({ modified, onChange }: { modified: string; onChange?: (value: string) => void }) =>
    <textarea value={modified} readOnly={!onChange} onChange={event => onChange?.(event.target.value)} />,
}));

it("shows the returning chat's unsaved diff while Git refreshes without enabling writes", async () => {
  const initial = useAppStore.getState();
  const save = vi.spyOn(api, "saveWorkspaceFile");
  const draft = {
    text: "Unsaved in second", etag: "original",
    diff: { path: "README.md", old_path: null, binary: false, truncated: false,
      original_content: "Old", modified_content: "New", unified_diff: "" },
  };
  const id = testSession.id;
  useAppStore.setState({
    activeSession: { ...testSession, isolation_mode: "worktree_per_member" },
    sessionDiffStatus: "loading", sessionDiff: null,
    workspaceTabs: ["other", id].map(sessionId => ({
      kind: "diff", id: `diff:${sessionId}`, sessionId, projectId: null, title: "Review",
      draft: sessionId === id ? draft : { ...draft, text: "Different draft" },
    })),
  });
  const view = render(<DiffReviewModal docked onClose={vi.fn()} />);
  try {
    const editor = await screen.findByDisplayValue(draft.text);
    expect(editor.hasAttribute("readonly")).toBe(true);
    expect(screen.queryByDisplayValue("Different draft")).toBeNull();
    expect(screen.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(true);
    fireEvent.keyDown(editor, { ctrlKey: true, key: "s" });
    expect(save).not.toHaveBeenCalled();
    expect(useAppStore.getState().workspaceTabs[1]).toMatchObject({ draft });
    act(() => useAppStore.setState({
      sessionDiffStatus: "ready",
      sessionDiff: {
        integration_branch: "review", base_branch: "main", base_commit_sha: "base",
        ahead_commits: 1, diff_stat: { files_changed: 1, insertions: 1, deletions: 1 },
        project_checkout: null, unified_diff: "", truncated: false,
        files: [{ path: draft.diff.path, status: "M", old_path: null, additions: 1, deletions: 1, binary: false }],
      },
    }));
    expect(screen.getByDisplayValue(draft.text)).toBe(editor);
    expect(editor.hasAttribute("readonly")).toBe(false);
    expect(screen.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false);
    expect(save).not.toHaveBeenCalled();
  } finally {
    view.unmount();
    useAppStore.setState(initial, true);
    save.mockRestore();
  }
});
