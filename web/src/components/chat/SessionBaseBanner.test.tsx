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
