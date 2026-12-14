import { mkdir } from "node:fs/promises";
import { dirname, join } from "node:path";
import { expect } from "@playwright/test";
import type { InboxSnapshot } from "../src/api/client";
import { test } from "./fixtures";

test("finds an exact blocker across projects and refreshes after a second device answers", async ({
  page, request, workspace, server,
}) => {
  test.setTimeout(60_000);
  const { session: initial } = await (await request.get(`/api/sessions/${workspace.sessionId}`)).json();
  const projects = [initial.project_id as string];
  for (const name of ["Other fixtures", "Hidden fixtures"]) {
    const path = join(dirname(server.projectPath), name);
    await mkdir(path);
    const created = await request.post("/api/projects", { data: { root_path: path, name } });
    await expect(created).toBeOK();
    projects.push((await created.json()).project.id);
  }
  let blocked = "";
  for (let i = 0; i < 9; i++) {
    const created = await request.post(`/api/projects/${projects[i % 3]}/sessions`, {
      data: { title: i === 8 ? "Buried blocker" : `Background chat ${i + 1}`, orchestrator_member: "codex" },
    });
    await expect(created).toBeOK();
    if (i === 8) blocked = (await created.json()).session.id;
  }
  await expect(await request.delete(`/api/projects/${projects[2]}/recent`)).toBeOK();
  const snapshot = async () => await (await request.get("/api/inbox")).json() as InboxSnapshot;
  const initialInbox = page.waitForResponse(response => new URL(response.url()).pathname === "/api/inbox" && response.ok());
  await page.goto("/");
  await initialInbox;
  await expect(await request.post(`/api/sessions/${blocked}/messages`, {
    data: { content: "@codex [MOCK:ASK_USER]" },
  })).toBeOK();
  const toggle = page.getByRole("button", { name: "Toggle sidebar" });
  if (await toggle.isVisible()) await toggle.click();
  const filter = page.getByRole("button", { name: "Attention · 1" });
  await filter.click({ timeout: 15000 });
  await expect(filter).toHaveAttribute("aria-pressed", "true");
  const question = (await snapshot()).chats.find(chat => chat.session_id === blocked)!.requests[0];
  await page.getByRole("button", { name: /^Buried blocker/ }).click();
  await expect(page.locator("#workspace-main").getByText("Which strategy should I use?")).toBeVisible();
  const opened = (await snapshot()).chats.find(chat => chat.session_id === blocked)?.requests[0];
  expect(opened?.read).toBe(true);
  await expect(await request.post(`/api/sessions/${blocked}/questions/${question.id}`, {
    data: { action: "accept", content: { strategy: "Balanced" } },
  })).toBeOK();
  if (await toggle.isVisible()) await toggle.click();
  await expect(filter).toHaveCount(0, { timeout: 15000 });
});

test("snoozes a waiting request and dismisses a failed check from Attention", async ({ page, request, workspace, hasTouch }) => {
  test.setTimeout(60_000);
  const id = workspace.sessionId;
  const chats = async () => (await (await request.get("/api/inbox")).json() as InboxSnapshot).chats;
  await expect(await request.patch(`/api/sessions/${id}`, { data: { check_command_override: 'node -e "process.exit(9)"' } })).toBeOK();
  await expect(await request.post(`/api/sessions/${id}/messages`, {
    data: { content: '@codex [MOCK:WRITE path="review.txt" content="bad"]' },
  })).toBeOK();
  await expect.poll(async () => (await chats())[0]?.follow_up, { timeout: 20_000 }).toMatch(/^check:/);
  await expect(await request.post(`/api/sessions/${id}/messages`, { data: { content: "@codex [MOCK:ASK_USER]" } })).toBeOK();
  await expect.poll(async () => (await chats())[0]?.requests.length, { timeout: 20_000 }).toBe(1);

  await page.goto("/");
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  const filter = page.getByRole("button", { name: "Attention · 1" });
  await filter.click({ timeout: 15_000 });
  await page.getByRole("button", { name: `Snooze ${workspace.title} for 1 hour` }).click();
  await page.getByRole("button", { name: `Dismiss ${workspace.title}` }).click();
  await expect(filter).toHaveCount(0);
  expect((await chats())[0].failed_check).toBe(false);
  expect((await chats())[0].requests[0].snoozed_until).toBeGreaterThan(Date.now());
});

test("a paused task offers no Dismiss for the failed check behind it", async ({ page, request, workspace, hasTouch }) => {
  test.setTimeout(60_000);
  const id = workspace.sessionId;
  const chat = async () => ((await (await request.get("/api/inbox")).json()) as InboxSnapshot).chats[0];
  await expect(await request.patch(`/api/sessions/${id}`, { data: { check_command_override: 'node -e "process.exit(9)"' } })).toBeOK();
  await expect(await request.post(`/api/sessions/${id}/messages`, {
    data: { content: '@codex [MOCK:WRITE path="review.txt" content="bad"]' },
  })).toBeOK();
  await expect.poll(async () => (await chat())?.follow_up, { timeout: 20_000 }).toMatch(/^check:/);
  await expect(await request.post(`/api/sessions/${id}/messages`, { data: { content: "@codex [MOCK:429_AFTER_EXECUTE]" } })).toBeOK();
  await expect.poll(async () => !!(await chat())?.turn_recovery, { timeout: 20_000 }).toBe(true);

  await page.goto("/");
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("button", { name: "Attention · 1" }).click({ timeout: 15_000 });
  await expect(page.getByRole("button", { name: new RegExp(`^${workspace.title}.*Paused task`) })).toBeVisible();
  await expect(page.getByRole("button", { name: `Dismiss ${workspace.title}` })).toHaveCount(0);
  expect((await chat()).failed_check).toBe(true);
});
