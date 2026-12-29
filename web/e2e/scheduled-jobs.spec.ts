import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";
import type { ScheduledJob } from "../src/types/api";

test.use({ timezoneId: "America/Los_Angeles" });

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
    client_time_zone: "America/Los_Angeles",
  } });
  await expect(response).toBeOK();
  const card = page.getByRole("article", { name: /wants to create a scheduled job/ });
  await expect(card.getByText("Needs your OK")).toBeVisible({ timeout: 15_000 });
  await expect(card.getByText("Runs once · America/Los_Angeles")).toBeVisible();
  await card.getByRole("button", { name: "Enable job" }).click();
  await expect(page.getByText("Enabled by you")).toBeVisible();
});

test("a peer reply cannot move a job approval between press and release", async ({ page, workspace, hasTouch, request }) => {
  await openWorkspace(page, workspace, hasTouch);
  const send = async (content: string) => {
    const response = await request.post(`/api/sessions/${workspace.sessionId}/messages`, {
      data: { content, client_time_zone: "America/Los_Angeles" },
    });
    await expect(response).toBeOK();
  };
  const args = JSON.stringify({ settings: {
    title: "Review notes", instruction: "Review the changes",
    schedule: "in 20 minutes", target: { kind: "adapter", adapter_id: "codex" },
  } });
  await send(`@codex [MOCK:MCP tool="job_create" args=${args}]`);
  const enable = page.getByRole("button", { name: "Enable job" });
  await expect(enable).toBeVisible();
  await expect(page.getByRole("button", { name: "Stop @codex", exact: true })).toHaveCount(0);
  await enable.hover();
  await page.mouse.down();
  await send(`@claude ${"Another update.\n".repeat(6)}[MOCK:REPLY text="Peer replied"]`);
  await expect(page.getByText("Peer replied", { exact: true })).toBeVisible();
  await expect(page.getByText("Needs your OK", { exact: true })).toBeVisible();
  await page.mouse.up();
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
    client_time_zone: "Invalid/Time_Zone",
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
  const runTime = job.locator("time");
  const localTime = await runTime.evaluate((time: HTMLTimeElement) => new Date(time.dateTime).toLocaleString([], {
    timeZone: "America/Los_Angeles", month: "short", day: "numeric", hour: "numeric", minute: "2-digit",
  }));
  await expect(runTime).toHaveText(localTime);
  await expect(job.getByText("Follow-up for @codex")).toBeVisible();
  await expect(job.getByRole("switch")).toBeChecked();
});

test("rejects a past one-off edit while allowing a title change", async ({ page, workspace, hasTouch, request }) => {
  await openWorkspace(page, workspace, hasTouch);
  const session = await request.get(`/api/sessions/${workspace.sessionId}`);
  await expect(session).toBeOK();
  const { project_id: projectId } = (await session.json()).session as { project_id: string };
  const jobsPath = `/api/projects/${projectId}/jobs`;
  const response = await request.post(jobsPath, { data: {
    title: "Check the release", instruction: "Review the release notes", enabled: false,
    target: { kind: "orchestrator" },
    schedule: { descriptor: { frequency: "once", run_at: "2020-01-01T12:00:00Z", time_zone: "UTC" } },
  } });
  await expect(response).toBeOK();
  const job: ScheduledJob = await response.json();
  const messages = `/api/sessions/${workspace.sessionId}/messages`;
  const update = (patch: Record<string, unknown>) => {
    const args = JSON.stringify({ job_id: job.id, expected_updated_at: job.updated_at, patch });
    return request.post(messages, { data: { content: `@codex [MOCK:MCP tool="job_update" args=${args}]` } });
  };

  await expect(await update({ instruction: "Check the release artifacts" })).toBeOK();
  await expect(page.getByText(/Choose a future date and time for a one-off job/)).toBeVisible();
  await expect(page.getByRole("button", { name: "Stop @codex", exact: true })).toHaveCount(0);
  await expect(page.getByRole("article", { name: /wants to change a scheduled job/ })).toHaveCount(0);
  await expect(await update({ title: "Renamed release check" })).toBeOK();
  // Posting a chat message only queues the turn. Check the tool response and
  // then require the persisted settings to match on the first read.
  await expect(page.getByText(/^MCP job_update ok:.*Renamed release check/s)).toBeVisible();
  const saved = await request.get(jobsPath);
  await expect(saved).toBeOK();
  const jobs: ScheduledJob[] = await saved.json();
  expect(jobs.find(({ id }) => id === job.id)?.settings).toMatchObject({
    title: "Renamed release check", instruction: "Review the release notes", enabled: false,
  });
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
