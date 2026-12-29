import { expect } from "@playwright/test";
import { openMemorySettings, fixtureGit, openWorkspace, sendChatMessage, test } from "./fixtures";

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
  // The reply arrives before Git publication. Memory records the integrated
  // work, so verify the merge and its actual checkout before reading memory.
  let merged: string | undefined;
  await expect.poll(async () => {
    const snapshot = await request.get(`/api/sessions/${workspace.sessionId}?view=chat`);
    await expect(snapshot).toBeOK();
    const { messages }: { messages: { metadata?: { merged_sha?: string } }[] } = await snapshot.json();
    merged = messages.find(message => message.metadata?.merged_sha)?.metadata?.merged_sha;
    return merged;
  }).toMatch(/^[a-f0-9]{40}$/);
  expect(fixtureGit(session.integration_wt_path, "rev-parse", "HEAD").trim()).toBe(merged);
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

  await openMemorySettings(page, hasTouch);
  const dialog = page.getByRole("region", { name: "Project memory" });
  await dialog.getByRole("button", { name: "Jobs", exact: true }).click();
  await expect(dialog.getByText("Add a scheduler verification note.", { exact: true })).toBeVisible();
});
