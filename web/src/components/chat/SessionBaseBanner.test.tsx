import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import { SessionBaseBanner } from "./SessionBaseBanner";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

it("shows the reviewed base commits and disables updating while a turn runs", async () => {
  vi.spyOn(api, "sessionBaseStatus").mockResolvedValue({ session_id: "base_fixture", base_branch: "main",
    baseline_sha: "baseline", base_head_sha: "new-head", behind: 2, ahead: 1, can_fast_forward: false,
    commit_subjects: ["Finish documentation", "Correct fixture output"], blocked_reason: null });
  render(<SessionBaseBanner sessionId="base_fixture" baseline="baseline" busy />);
  await screen.findByText(/has 2 new commits/);
  expect((screen.getByRole("button", { name: "Update session" }) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "View commits" }));
  expect(screen.getByText("Finish documentation")).toBeTruthy();
});

it("disables the duplicate base update while an approved proposal waits", async () => {
  const update = vi.spyOn(api, "updateSessionFromBase");
  vi.spyOn(api, "sessionBaseStatus").mockResolvedValue({
    session_id: "base_fixture", base_branch: "main", baseline_sha: "baseline", base_head_sha: "new-head",
    behind: 1, ahead: 0, can_fast_forward: true, commit_subjects: ["New commit"],
    blocked_reason: null, approved_update_waiting: true,
  });
  render(<SessionBaseBanner sessionId="base_fixture" baseline="baseline" busy={false} />);
  const pending = await screen.findByRole<HTMLButtonElement>("button", { name: "Update approved · waiting" });
  expect(pending.disabled).toBe(true);
  fireEvent.click(pending);
  expect(update).not.toHaveBeenCalled();
});
