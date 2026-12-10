import { expect } from "@playwright/test";
import { clickWorkspaceAction, fixtureGit, openWorkspace, sendChatMessage, test } from "./fixtures";

test("records completed work from a peer handoff in Project Memory and Git", async ({ page, request, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const handoff = [
    "Add a scheduler verification note. Check the startup path.",
    '[MOCK:WRITE path="verification.txt" content="The scheduler starts."]',
    '[MOCK:REPLY text="Added the scheduler verification note."]',
  ].join("\n");
  // Keep the outer mock turn from interpreting the nested mock commands.
  const args = JSON.stringify({ to: ["claude"], content: handoff }).replaceAll("[MOCK:", "\\u005bMOCK:");
  await sendChatMessage(page, `@codex [MOCK:MCP tool="chat_send_message" args=${args}]`, hasTouch);
  await expect(page.getByText("Added the scheduler verification note.", { exact: true })).toBeVisible();

  const response = await request.get(`/api/sessions/${workspace.sessionId}?view=chat`);
  await expect(response).toBeOK();
  const { session } = await response.json();
  await expect.poll(async () => {
    const memory = await request.get(`/api/projects/${session.project_id}/memory`);
    await expect(memory).toBeOK();
    return (await memory.json()).jobs;
  }).toEqual(expect.arrayContaining([expect.objectContaining({
    member_handle: "claude",
    curated_summary: "Add a scheduler verification note.",
    task_brief: expect.stringMatching(/^Add a scheduler verification note\./),
  })]));

  const commits = fixtureGit(session.integration_wt_path, "log", "--format=%s", "-5");
  expect(commits.split("\n")).toContain("mh(claude): Add a scheduler verification note.");
  expect(commits).not.toContain("From @codex");

  await clickWorkspaceAction(page, "Memory", hasTouch);
  const dialog = page.getByRole("dialog", { name: "Project memory" });
  await dialog.getByRole("button", { name: "Jobs", exact: true }).click();
  await expect(dialog.getByText("Add a scheduler verification note.", { exact: true })).toBeVisible();
});
