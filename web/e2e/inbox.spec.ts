import { mkdir, rename } from "node:fs/promises";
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
  await expect(await request.post(`/api/sessions/${blocked}/messages`, {
    data: { content: "@codex [MOCK:ASK_USER]" },
  })).toBeOK();
  await expect(await request.delete(`/api/projects/${projects[2]}/recent`)).toBeOK();
  const snapshot = async () => await (await request.get("/api/inbox")).json() as InboxSnapshot;
  await expect.poll(async () => (await snapshot()).chats.find(chat => chat.session_id === blocked)?.requests.length).toBe(1);
  const question = (await snapshot()).chats.find(chat => chat.session_id === blocked)!.requests[0];
  let disconnect: (() => void) | undefined;
  await page.routeWebSocket("**/api/ws**", socket => {
    const upstream = socket.connectToServer();
    disconnect = () => {
      upstream.close();
      socket.close();
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Inbox, 1 waiting" }).click();
  const dialog = page.getByRole("dialog", { name: "Inbox" });
  await expect(dialog.getByText("Buried blocker")).toBeVisible({ timeout: 10_000 });
  const other = join(dirname(server.projectPath), "Other fixtures");
  await rename(other, other + " offline");
  await expect(dialog.getByText("1 waiting · 1 project unavailable")).toBeVisible();
  await dialog.getByRole("button", { name: "Snooze 1h" }).click();
  await expect(dialog.getByRole("button", { name: "End snooze" })).toBeVisible();
  expect((await snapshot()).chats.find(chat => chat.session_id === blocked)?.requests[0].snoozed_until).toBeGreaterThan(Date.now());
  await dialog.getByRole("button", { name: "Open request" }).click();
  await expect(page.getByText("Which strategy should I use?")).toBeVisible();
  const opened = (await snapshot()).chats.find(chat => chat.session_id === blocked)?.requests[0];
  expect(opened?.read).toBe(true);
  await page.getByRole("button", { name: "Inbox, 1 waiting" }).click();
  await page.context().setOffline(true);
  disconnect?.();
  await expect(dialog.getByText("Reconnecting…")).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Open request" })).toBeDisabled();
  await expect(await request.post(`/api/sessions/${blocked}/questions/${question.id}`, {
    data: { action: "accept", content: { strategy: "Balanced" } },
  })).toBeOK();
  await page.context().setOffline(false);
  await expect(dialog.getByText("0 waiting · 1 project unavailable", { exact: true })).toBeVisible({ timeout: 15000 });
  await expect(dialog.getByRole("button", { name: "Open request" })).toHaveCount(0);
});
