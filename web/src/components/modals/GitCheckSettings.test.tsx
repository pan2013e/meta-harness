import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import type { ChatMessage, Project, Session } from "../../types/api";
import { PostMergeCheckCard } from "../chat/PostMergeCheckCard";
import { ProjectGitSettings, SessionGitSettings } from "./GitCheckSettings";

function selectComboboxOption(combobox: HTMLElement, optionLabel: string) {
  if (combobox.getAttribute("aria-expanded") !== "true") fireEvent.click(combobox);
  fireEvent.click(screen.getByRole("option", { name: optionLabel }));
}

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
    const advanced = screen.getByRole("button", { name: /^Advanced\b/ });
    if (advanced.getAttribute("aria-expanded") !== "true") fireEvent.click(advanced);
    fireEvent.change(screen.getByLabelText("Project check command"), { target: { value: " npm test " } });
    fireEvent.change(screen.getByLabelText("Copy-on-write seed directories"), { target: { value: "node_modules\n\nweb/.cache" } });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Save project defaults" })); });
    await waitFor(() => expect(patch).toHaveBeenCalledWith("p", {
      check_command: "npm test", cow_seed_dirs: ["node_modules", "web/.cache"],
    }));
  });

  it("shows the inherited settings and saves all three check choices explicitly", async () => {
    const patch = vi.spyOn(api, "patchSession").mockImplementation(async (_id, payload) => ({
      session: { ...session, check_command_override: payload.check_command_override },
    }));
    render(<SessionGitSettings session={session} project={{ ...project, check_command: "npm test", workspace_backend: "vfs" }} />);
    const picker = screen.getByRole("combobox", { name: "Post-merge check" });
    const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save session settings" });
    expect(picker.getAttribute("data-value")).toBe("project");
    expect(screen.getByText("Inherited command", { exact: false }).textContent).toContain("npm test");
    expect(screen.getByText("Project default is", { exact: false }).textContent).toContain("Virtual");
    selectComboboxOption(picker, "Run a custom check");
    expect(save.disabled).toBe(true);
    fireEvent.change(screen.getByLabelText("Session check command"), { target: { value: " cargo test " } });
    await act(async () => { fireEvent.click(save); });
    expect(patch).toHaveBeenNthCalledWith(1, "s", { check_command_override: "cargo test" });
    selectComboboxOption(picker, "Disable checks for this session");
    expect(screen.queryByLabelText("Session check command")).toBeNull();
    await act(async () => { fireEvent.click(save); });
    expect(patch).toHaveBeenNthCalledWith(2, "s", { check_command_override: "" });
    selectComboboxOption(picker, "Use project check");
    await act(async () => { fireEvent.click(save); });
    expect(patch).toHaveBeenNthCalledWith(3, "s", { check_command_override: null });
    expect(screen.getByRole("status").textContent).toBe("Session worktree settings saved.");
  });

  it("stages backend changes until save and discards local changes without a request", async () => {
    const patch = vi.spyOn(api, "patchSession").mockResolvedValue({ session: { ...session, workspace_backend_override: "native" } });
    render(<SessionGitSettings session={session} project={project} />);
    const backend = screen.getByRole("combobox", { name: "Session workspace backend" });
    const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save session settings" });
    expect(backend.getAttribute("data-value")).toBe("inherit");
    selectComboboxOption(backend, "Native Git worktree");
    expect(patch).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Discard changes" }));
    expect(backend.getAttribute("data-value")).toBe("inherit");
    expect(save.disabled).toBe(true);
    selectComboboxOption(backend, "Native Git worktree");
    await act(async () => { fireEvent.click(save); });
    expect(patch).toHaveBeenCalledExactlyOnceWith("s", { workspace_backend_override: "native" });
  });

  it("offers an explicit native backend in standalone sessions without a project default", () => {
    render(<SessionGitSettings session={{ ...session, project_id: null }} />);
    const picker = screen.getByRole("combobox", { name: "Session workspace backend" });
    fireEvent.click(picker);
    expect(screen.queryByRole("option", { name: "Use project backend" })).toBeNull();
    expect(screen.queryByRole("option", { name: "Use project check" })).toBeNull();
    expect(picker.getAttribute("data-value")).toBe("native");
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
    const advanced = screen.getByRole("button", { name: /^Advanced\b/ });
    if (advanced.getAttribute("aria-expanded") !== "true") fireEvent.click(advanced);
    const picker = screen.getByRole("combobox", { name: "Project workspace backend" });
    expect(picker.getAttribute("data-value")).toBe("native");
    view.rerender(<ProjectGitSettings project={{ ...project, workspace_backend: "vfs" }} />);
    await waitFor(() => expect(picker.getAttribute("data-value")).toBe("vfs"));
    fireEvent.click(picker);
    expect(screen.getByRole("option", { name: "Virtual copy-on-write worktree (Beta)" })).toBeTruthy();
    expect(screen.getByText(/including sessions that inherit/)).toBeTruthy();
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Save project defaults" })); });
    expect(patch).not.toHaveBeenCalled();
  });

  it("explains where SSH checks run and why seed directories are unavailable", () => {
    const ssh = { ...project, kind: "ssh" } satisfies Project;
    render(<><SessionGitSettings session={session} project={ssh} /><ProjectGitSettings project={ssh} /></>);
    const advanced = screen.getByRole("button", { name: /^Advanced\b/ });
    if (advanced.getAttribute("aria-expanded") !== "true") fireEvent.click(advanced);
    expect(screen.getByText(/integration worktree on the SSH host/)).toBeTruthy();
    expect(screen.getByText(/Seed directories are unavailable for SSH projects/)).toBeTruthy();
    expect(screen.queryByLabelText("Copy-on-write seed directories")).toBeNull();
    expect(screen.queryByRole("combobox", { name: /workspace backend/i })).toBeNull();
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
    expect(screen.queryByRole("button", { name: "Request fix" })).toBeNull();
    view.rerender(<PostMergeCheckCard message={card} currentCommit="bad" />);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Request fix" })); });
    await waitFor(() => expect(fix).toHaveBeenCalledOnce());
    expect(fix).toHaveBeenCalledWith("s", "bad");
    const requested = await screen.findByRole("button", { name: "Fix requested" }) as HTMLButtonElement;
    expect(requested.disabled).toBe(true);
  });
});
