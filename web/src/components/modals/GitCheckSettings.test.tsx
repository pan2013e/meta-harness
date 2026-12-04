import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import type { ChatMessage, Project, Session } from "../../types/api";
import { PostMergeCheckCard } from "../chat/PostMergeCheckCard";
import { ProjectGitSettings, SessionGitSettings } from "./GitCheckSettings";

const project: Project = {
  id: "p", name: "Project", root_path: "/workspace/project", is_git_repo: true,
  created_at: 1, last_opened_at: 1,
};
const session: Session = {
  id: "s", project_id: "p", title: "Session", base_branch: "main", base_commit_sha: "old",
  integration_branch: "integration", integration_wt_path: "/workspace/integration",
  isolation_mode: "worktree_per_member", orchestrator_member: "codex", confirm_before_dispatch: false,
  max_hops: 6, permission_policy: "require_approval", working_summary: "", created_at: 1, updated_at: 1,
};

afterEach(() => vi.restoreAllMocks());

describe("worktree settings", () => {
  it("saves a project check command and workspace-relative seed directories", async () => {
    const updated = { ...project, check_command: "npm test", cow_seed_dirs: ["node_modules", "web/.cache"] };
    const patch = vi.spyOn(api, "patchProject").mockResolvedValue({ project: updated });
    vi.spyOn(api, "listProjects").mockResolvedValue({ projects: [updated] });
    render(<ProjectGitSettings project={project} />);
    fireEvent.change(screen.getByLabelText("Project check command"), { target: { value: " npm test " } });
    fireEvent.change(screen.getByLabelText("Copy-on-write seed directories"), { target: { value: "node_modules\n\nweb/.cache" } });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Save project worktree settings" })); });
    await waitFor(() => expect(patch).toHaveBeenCalledWith("p", {
      check_command: "npm test", cow_seed_dirs: ["node_modules", "web/.cache"],
    }));
  });

  it("saves a blank override to disable the check and clears the override to inherit", async () => {
    const patch = vi.spyOn(api, "patchSession").mockImplementation(async (_id, payload) => ({
      session: { ...session, check_command_override: payload.check_command_override },
    }));
    render(<SessionGitSettings session={{ ...session, check_command_override: "cargo test" }} />);
    fireEvent.change(screen.getByLabelText("Session check command"), { target: { value: "" } });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Save session check" })); });
    await waitFor(() => expect(patch).toHaveBeenCalledWith("s", { check_command_override: "" }));
    const inherit = screen.getByRole("button", { name: "Use project default" }) as HTMLButtonElement;
    await waitFor(() => expect(inherit.disabled).toBe(false));
    await act(async () => { fireEvent.click(inherit); });
    await waitFor(() => expect(patch).toHaveBeenCalledWith("s", { check_command_override: null }));
  });

  it("offers an explicit native backend in standalone sessions without a project default", () => {
    render(<SessionGitSettings session={{ ...session, project_id: null }} />);
    const picker = screen.getByRole<HTMLSelectElement>("combobox", { name: "Session workspace backend" });
    expect(screen.queryByRole("option", { name: "Use project default" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Use project default" })).toBeNull();
    expect(picker.value).toBe("native");
  });

  it("updates the backend when receiving refreshed settings for the same project", async () => {
    vi.spyOn(api, "vfsStatus").mockResolvedValue({
      status: { driver: "fuse3", available: true, detail: "" },
    });
    const patch = vi.spyOn(api, "patchProject").mockResolvedValue({
      project: { ...project, workspace_backend: "vfs" },
    });
    vi.spyOn(api, "listProjects").mockResolvedValue({ projects: [] });
    const view = render(<ProjectGitSettings project={{ ...project, workspace_backend: "native" }} />);
    const picker = screen.getByRole<HTMLSelectElement>("combobox", { name: "Project workspace backend" });
    expect(picker.value).toBe("native");
    view.rerender(<ProjectGitSettings project={{ ...project, workspace_backend: "vfs" }} />);
    await waitFor(() => expect(picker.value).toBe("vfs"));
    expect(screen.getByRole("option", { name: "Virtual copy-on-write worktree (Beta)" })).toBeTruthy();
    expect(screen.getByText("Requires a compatible virtual filesystem driver.")).toBeTruthy();
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Save project worktree settings" })); });
    expect(patch).toHaveBeenCalledExactlyOnceWith("p", { check_command: null, cow_seed_dirs: [] });
  });

  it("can request a fix once for the current failed commit", async () => {
    const card: ChatMessage = {
      seq: 1, id: "m", session_id: "s", chain_id: "c", parent_msg_id: null,
      sender_kind: "system", sender_id: "git-broker", recipients: [],
      kind: "merge_notice", content: "Post-merge check failed.", turn_id: null, created_at: 1,
      metadata: { kind: "post_merge_check_failed", commit_sha: "bad", command: "npm test", output_excerpt: "failing check" },
    };
    const fix = vi.spyOn(api, "requestCheckFix").mockResolvedValue({ message: card });
    const view = render(<PostMergeCheckCard message={card} currentCommit="different" />);
    expect(screen.queryByRole("button", { name: "Fix" })).toBeNull();
    view.rerender(<PostMergeCheckCard message={card} currentCommit="bad" />);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Fix" })); });
    await waitFor(() => expect(fix).toHaveBeenCalledOnce());
    expect(fix).toHaveBeenCalledWith("s", "bad");
    const requested = await screen.findByRole("button", { name: "Fix requested" }) as HTMLButtonElement;
    expect(requested.disabled).toBe(true);
  });
});
