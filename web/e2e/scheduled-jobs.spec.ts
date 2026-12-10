import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

test("saves and reopens a one-off job with one run time", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) {
    await clickWorkspaceAction(page, "Settings", hasTouch);
  } else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  await page.getByRole("button", { name: "Jobs", exact: true }).click();
  await page.getByRole("button", { name: "New job" }).click();
  const editor = page.getByRole("dialog", { name: "New scheduled job" });
  await editor.getByRole("textbox", { name: "What should happen?" }).fill("Review the migration");
  await editor.getByRole("button", { name: "Once", exact: true }).click();
  const save = editor.getByRole("button", { name: "Create job" });
  await expect(save).toBeDisabled();
  const date = new Date(Date.now() + 2 * 86_400_000).toISOString().slice(0, 10);
  await editor.getByLabel("Date", { exact: true }).fill(date);
  await editor.getByLabel("Time", { exact: true }).fill("15:00");
  await expect(editor.getByText(/^Runs once · /)).toBeVisible();
  await save.click();
  await expect(editor).toBeHidden();
  const job = page.getByRole("article").filter({ hasText: "Review the migration" });
  await expect(job.getByText(/^Runs once · /)).toBeVisible();
  await expect(job.getByRole("switch")).toBeChecked();
  await job.getByRole("button", { name: "Options for Review the migration" }).click();
  await page.getByRole("menuitem", { name: "Edit" }).click();
  const reopened = page.getByRole("dialog", { name: "Edit scheduled job" });
  await expect(reopened.getByLabel("Date", { exact: true })).toHaveValue(date);
  await expect(reopened.getByLabel("Time", { exact: true })).toHaveValue("15:00");
});

test("a separate-chat one-off still needs owner approval", async ({ page, workspace, hasTouch, request }) => {
  await openWorkspace(page, workspace, hasTouch);
  const args = JSON.stringify({ settings: {
    title: "Check the release", instruction: "Check the release notes",
    schedule: "in 20 minutes", target: { kind: "adapter", adapter_id: "codex" },
  } });
  const response = await request.post(`/api/sessions/${workspace.sessionId}/messages`, { data: {
    content: `@codex [MOCK:MCP tool="job_create" args=${args}]`,
  } });
  await expect(response).toBeOK();
  const card = page.getByRole("article", { name: /wants to create a scheduled job/ });
  await expect(card.getByText("Needs your OK")).toBeVisible({ timeout: 15_000 });
  await expect(card.getByText("Runs once · UTC")).toBeVisible();
  await card.getByRole("button", { name: "Enable job" }).click();
  await expect(page.getByText("Enabled by you")).toBeVisible();
});

test("an agent can schedule a one-off follow-up for itself in the same chat", async ({ page, workspace, hasTouch, request }) => {
  await openWorkspace(page, workspace, hasTouch);
  const args = JSON.stringify({ settings: {
    title: "Check the deployment", instruction: "Check the deployment logs",
    target: { kind: "self" }, schedule: "in 20 minutes",
  } });
  const response = await request.post(`/api/sessions/${workspace.sessionId}/messages`, { data: {
    content: `@codex [MOCK:MCP tool="job_create" args=${args}]`,
  } });
  await expect(response).toBeOK();
  if (hasTouch) {
    await clickWorkspaceAction(page, "Settings", hasTouch);
  } else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  await page.getByRole("button", { name: "Jobs", exact: true }).click();
  const job = page.getByRole("article").filter({ hasText: "Check the deployment" });
  await expect(job.getByText(/^Runs once · /)).toBeVisible({ timeout: 15_000 });
  await expect(job.getByText("Follow-up for @codex")).toBeVisible();
  await expect(job.getByRole("switch")).toBeChecked();
});

test("previews a recurring job and saves it from the easy editor", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) {
    await clickWorkspaceAction(page, "Settings", hasTouch);
  } else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  await page.getByRole("button", { name: "Jobs", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Scheduled jobs", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "New job" }).click();
  const editor = page.getByRole("dialog", { name: "New scheduled job" });
  await editor.getByRole("textbox", { name: "What should happen?" }).fill("Review fixture dependencies");
  await expect(editor.getByRole("textbox", { name: "Title" })).toHaveValue("Review fixture dependencies");
  await editor.getByRole("button", { name: "Weekdays", exact: true }).click();
  await expect(editor.getByText(/Every weekday at 9:00 AM/i)).toBeVisible();
  const nextRuns = editor.getByText(/^Next /);
  await expect(nextRuns).toBeVisible();
  await expect(editor.getByRole("textbox", { name: /Cron/ })).toHaveCount(0);
  const save = editor.getByRole("button", { name: "Create job" });
  const [previewBounds, saveBounds] = await Promise.all([nextRuns.boundingBox(), save.boundingBox()]);
  expect(previewBounds).not.toBeNull();
  expect(saveBounds).not.toBeNull();
  expect(previewBounds!.y + previewBounds!.height).toBeLessThanOrEqual(saveBounds!.y);
  await save.click();
  await expect(editor).toBeHidden();
  const job = page.getByRole("article").filter({ hasText: "Review fixture dependencies" });
  await expect(job.getByRole("switch")).toBeChecked();
  await expect(job.getByText(/Next run/)).toBeVisible();
});

test("lets the owner approve an agent's proposal from the chat", async ({ page, request, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const args = JSON.stringify({ settings: {
    title: "Review notes",
    instruction: "Summarize today's review notes",
    schedule: { frequency: "daily", time: "09:00", time_zone: "UTC" },
  } });
  const response = await request.post(`/api/sessions/${workspace.sessionId}/messages`, { data: {
    content: `@codex [MOCK:MCP tool="job_create" args=${args}]`,
  } });
  await expect(response).toBeOK();
  const card = page.getByRole("article", { name: /wants to create a scheduled job/ });
  await expect(card.getByText("Needs your OK")).toBeVisible({ timeout: 15_000 });
  await expect(card.getByText("Summarize today's review notes", { exact: true })).toBeVisible();
  await card.getByRole("button", { name: "Enable job" }).click();
  await expect(page.getByText(/Enabled by you/)).toBeVisible();
  await expect(card).toHaveCount(0);
});
