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
  await expect(await request.delete(`/api/projects/${projects[2]}/recent`)).toBeOK();
  const snapshot = async () => await (await request.get("/api/inbox")).json() as InboxSnapshot;
  let disconnect: (() => void) | undefined;
  await page.routeWebSocket("**/api/ws**", socket => {
    const upstream = socket.connectToServer();
    disconnect = () => {
      upstream.close();
      socket.close();
    };
  });
  const initialInbox = page.waitForResponse(response => new URL(response.url()).pathname === "/api/inbox" && response.ok());
  await page.goto("/");
  await initialInbox;
  const trigger = page.getByRole("button", {
    name: page.viewportSize()!.width < 640 ? "Workspace actions" : "Usage and settings",
    exact: true,
  });
  const openInbox = async (name: string) => {
    await trigger.click();
    await page.getByRole("button", { name, exact: true }).click({ timeout: 10_000 });
  };
  await expect(page.getByRole("banner").getByRole("button", { name: "Inbox", exact: true })).toHaveCount(0);
  await trigger.click();
  await expect(page.getByRole("button", { name: "Inbox", exact: true })).toBeVisible();
  await trigger.click();
  await expect(await request.post(`/api/sessions/${blocked}/messages`, {
    data: { content: "@codex [MOCK:ASK_USER]" },
  })).toBeOK();
  await expect(trigger).toHaveAccessibleDescription("1 unread in Inbox", { timeout: 10_000 });
  if (page.viewportSize()!.width >= 1024) {
    await page.getByRole("button", { name: "Collapse sidebar", exact: true }).click();
    const sidebar = page.getByRole("button", { name: "Toggle sidebar", exact: true });
    await expect(sidebar).toHaveAccessibleDescription("1 unread in Inbox");
    await sidebar.click();
  }
  await openInbox("Inbox, 1 unread");
  const question = (await snapshot()).chats.find(chat => chat.session_id === blocked)!.requests[0];
  const dialog = page.getByRole("dialog", { name: "Inbox" });
  await expect(dialog.getByText("Buried blocker")).toBeVisible({ timeout: 10_000 });
  const other = join(dirname(server.projectPath), "Other fixtures");
  await rename(other, other + " offline");
  await dialog.getByRole("button", { name: "Close Inbox" }).click();
  await openInbox("Inbox, 1 unread");
  await expect(dialog.getByText("1 waiting · 1 project unavailable")).toBeVisible();
  await dialog.getByRole("button", { name: "Snooze 1h" }).click();
  await expect(dialog.getByRole("button", { name: "End snooze" })).toBeVisible();
  await expect(dialog.getByRole("heading", { name: "Snoozed" })).toBeVisible();
  await expect(dialog.getByText("0 waiting · 1 project unavailable", { exact: true })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Next request" })).toHaveCount(0);
  expect((await snapshot()).chats.find(chat => chat.session_id === blocked)?.requests[0].snoozed_until).toBeGreaterThan(Date.now());
  await dialog.getByRole("button", { name: "Close Inbox" }).click();
  await expect(trigger).not.toHaveAttribute("aria-description");
  await expect(await request.patch(`/api/inbox/${blocked}/${question.id}`, {
    data: { kind: "clear_snooze" },
  })).toBeOK();
  await expect(trigger).toHaveAccessibleDescription("1 unread in Inbox", { timeout: 10_000 });
  await openInbox("Inbox, 1 unread");
  await dialog.getByRole("button", { name: "Next request" }).click({ timeout: 10_000 });
  // The Inbox dialog may still be closing, so check the opened chat itself.
  await expect(page.locator("#workspace-main").getByText("Which strategy should I use?")).toBeVisible();
  const opened = (await snapshot()).chats.find(chat => chat.session_id === blocked)?.requests[0];
  expect(opened?.read).toBe(true);
  await expect(trigger).not.toHaveAttribute("aria-description");
  await openInbox("Inbox");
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
