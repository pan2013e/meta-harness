import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, type APIRequestContext, type Page } from "@playwright/test";
import { fixtureGit, openWorkspace, sendChatMessage, test } from "./fixtures";

test.use({ backgroundWorkQuiet: 3 });

async function integrationPath(request: APIRequestContext, session: string) {
  const response = await request.get(`/api/sessions/${session}?view=chat`);
  await expect(response).toBeOK();
  return (await response.json()).session.integration_wt_path as string;
}

async function expectBackgroundIntegration(page: Page) {
  // The member becomes idle before the Git broker finishes. Check both
  // signals within the original completion window, then read the checkout.
  const completion = { timeout: 27_000 };
  await Promise.all([
    expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0, completion),
    expect(page.getByRole("button", { name: /Changes integrated/ })).toBeVisible(completion),
  ]);
}

test("keeps late chat and MCP work in the same turn and defers integration", async ({
  page, request, workspace, hasTouch,
}) => {
  test.setTimeout(50_000);
  const integration = await integrationPath(request, workspace.sessionId);
  const head = fixtureGit(integration, "rev-parse", "HEAD");
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '@claude [MOCK:BACKGROUND ms="1800"]', hasTouch);

  await expect(page.getByText("Background command started.", { exact: true })).toBeVisible();
  await expect(page.getByRole("region", { name: "Live agent activity" })
    .getByText(/Waiting for background work/)).toBeVisible();
  await expect(page.getByRole("button", { name: "Stop", exact: true })).toBeVisible();
  await expect(page.getByText("Background MCP posted this after the initial reply.", { exact: true })).toBeVisible();
  await expect(page.getByText("Background command finished and the MCP call succeeded.", { exact: true })).toBeVisible();
  expect(fixtureGit(integration, "rev-parse", "HEAD")).toBe(head);
  expect(existsSync(join(integration, "background.txt"))).toBe(false);
  expect(existsSync(join(integration, "background-start.txt"))).toBe(false);
  const snapshot = await (await request.get(`/api/sessions/${workspace.sessionId}?view=chat`)).json();
  const replies = snapshot.messages.filter((message: { content: string }) =>
    message.content.startsWith("Background command"));
  expect(replies).toHaveLength(2);
  expect(replies[0].turn_id).toBe(replies[1].turn_id);
  expect(replies[1].metadata.turn_complete).not.toBe(true);

  await expectBackgroundIntegration(page);
  expect(existsSync(join(integration, "background.txt"))).toBe(true);
  expect(readFileSync(join(integration, "background.txt"), "utf8")).toBe("background result");
  expect(readFileSync(join(integration, "background-start.txt"), "utf8")).toBe("initial work");
  expect(fixtureGit(integration, "rev-parse", "HEAD")).not.toBe(head);
});

test("Stop cancels background waiting and prevents late integration", async ({
  page, request, workspace, hasTouch,
}) => {
  const integration = await integrationPath(request, workspace.sessionId);
  const head = fixtureGit(integration, "rev-parse", "HEAD");
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '@claude [MOCK:BACKGROUND ms="60000"]', hasTouch);
  await expect(page.getByText(/Waiting for background work/).first()).toBeVisible();
  await page.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(page.getByText("Turn cancelled", { exact: true })).toBeVisible();
  expect(fixtureGit(integration, "rev-parse", "HEAD")).toBe(head);
  expect(existsSync(join(integration, "background.txt"))).toBe(false);
  expect(existsSync(join(integration, "background-start.txt"))).toBe(false);
});

test.describe("background work cap", () => {
  test.use({ backgroundWorkTimeout: 2 });
  test("reports the cap and leaves the integration revision intact", async ({
    page, request, workspace, hasTouch,
  }) => {
    const integration = await integrationPath(request, workspace.sessionId);
    const head = fixtureGit(integration, "rev-parse", "HEAD");
    await openWorkspace(page, workspace, hasTouch);
    await sendChatMessage(page, '@claude [MOCK:BACKGROUND ms="60000"]', hasTouch);
    await expect(page.getByText(/Waiting for background work/).first()).toBeVisible();
    await expect(page.locator("#workspace-main").getByText(/Background work reached its time limit/)).toBeVisible();
    await expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0);
    expect(fixtureGit(integration, "rev-parse", "HEAD")).toBe(head);
    expect(existsSync(join(integration, "background.txt"))).toBe(false);
    expect(existsSync(join(integration, "background-start.txt"))).toBe(false);
  });
});

test("sends one continuation when a legacy task has no completion update", async ({
  page, request, workspace, hasTouch,
}) => {
  test.setTimeout(85_000);
  const integration = await integrationPath(request, workspace.sessionId);
  const head = fixtureGit(integration, "rev-parse", "HEAD");
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '@claude [MOCK:BACKGROUND ms="1" legacy="true"]', hasTouch);
  await expect(page.getByText(/Waiting for background work/).first()).toBeVisible();
  await expect(page.getByText("The continuation confirmed the legacy task finished.", { exact: true }))
    .toBeVisible({ timeout: 52_000 });
  expect(fixtureGit(integration, "rev-parse", "HEAD")).toBe(head);
  await expectBackgroundIntegration(page);
  expect(existsSync(join(integration, "background-start.txt"))).toBe(true);
  const snapshot = await (await request.get(`/api/sessions/${workspace.sessionId}?view=chat`)).json();
  const result = snapshot.messages.filter((message: { content: string }) =>
    message.content === "The continuation confirmed the legacy task finished.");
  expect(result).toHaveLength(1);
  expect(result[0].turn_id).toBe(snapshot.messages.find((message: { content: string }) =>
    message.content === "Background command started.").turn_id);
});

test("opens a same-turn wait from a generic late tool call without a provider hint", async ({
  page, request, workspace, hasTouch,
}) => {
  const integration = await integrationPath(request, workspace.sessionId);
  const head = fixtureGit(integration, "rev-parse", "HEAD");
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '@codex [MOCK:BACKGROUND ms="4100" generic="true"]', hasTouch);

  const activity = page.getByRole("region", { name: "Live agent activity" });
  await expect(activity.getByText(/Waiting for background work.*@codex/)).toBeVisible();
  await expect(page.getByText("Background MCP posted this after the initial reply.", { exact: true })).toBeVisible();
  await expect(page.getByText("Background command finished and the MCP call succeeded.", { exact: true })).toBeVisible();
  expect(fixtureGit(integration, "rev-parse", "HEAD")).toBe(head);
  const snapshot = await (await request.get(`/api/sessions/${workspace.sessionId}?view=chat`)).json();
  const replies = snapshot.messages.filter((message: { content: string }) =>
    message.content.startsWith("Background command"));
  expect(replies).toHaveLength(2);
  expect(replies[0].turn_id).toBe(replies[1].turn_id);
  expect(replies[1].metadata.turn_complete).not.toBe(true);
  await expect(activity.getByText(/Waiting for background work/)).toHaveCount(0);
  // Git can write the checkout before advancing its branch. Keep both
  // conditions in the same existing observation window.
  await expect.poll(() => ({
    file: existsSync(join(integration, "background.txt")),
    headChanged: fixtureGit(integration, "rev-parse", "HEAD") !== head,
  })).toEqual({ file: true, headChanged: true });
  expect(fixtureGit(integration, "rev-parse", "HEAD")).not.toBe(head);
  expect(fixtureGit(integration, "show", "HEAD:background.txt")).toBe("background result");
});


test.describe("unhinted turn settling", () => {
  test.use({ backgroundWorkQuiet: 20 });
  test("finishes promptly when a foreground tool was left open before the reply", async ({
    page, request, workspace, hasTouch,
  }) => {
    const integration = await integrationPath(request, workspace.sessionId);
    await openWorkspace(page, workspace, hasTouch);
    await sendChatMessage(page, '@codex [MOCK:STALE_TOOL] [MOCK:WRITE path="foreground.txt" content="done"]', hasTouch);
    await expect.poll(() => existsSync(join(integration, "foreground.txt")), { timeout: 7000 }).toBe(true);
    await expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0);
    await expect(page.getByRole("region", { name: "Live agent activity" })
      .getByText(/Waiting for background work/)).toHaveCount(0);
  });
});

test("ends an unconfirmed legacy wait after its one continuation", async ({
  page, request, workspace, hasTouch,
}) => {
  test.setTimeout(70_000);
  const integration = await integrationPath(request, workspace.sessionId);
  const head = fixtureGit(integration, "rev-parse", "HEAD");
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '@claude [MOCK:BACKGROUND ms="1" legacy="running"]', hasTouch);
  await expect(page.getByText("The continuation found the legacy task still running.", { exact: true }))
    .toBeVisible({ timeout: 52_000 });
  await expect(page.locator("#workspace-main").getByText(/Background tasks may still be running/))
    .toBeVisible({ timeout: 8_000 });
  await expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0);
  expect(fixtureGit(integration, "rev-parse", "HEAD")).toBe(head);
  expect(existsSync(join(integration, "background-start.txt"))).toBe(false);
});

test("linked child updates keep the original turn open after the parent replies", async ({
  page, request, workspace, hasTouch,
}) => {
  const path = `/api/sessions/${workspace.sessionId}?view=chat`;
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, "@codex [MOCK:BACKGROUND_SUBAGENT]", hasTouch);

  await expect(page.getByText("Subagent command started.", { exact: true })).toBeVisible();
  const activity = page.getByRole("region", { name: "Live agent activity" });
  await expect(activity.getByText(/Waiting for background work.*@codex/)).toBeVisible();

  const { messages } = await (await request.get(path)).json();
  const parent = messages.find((message: { content: string }) => message.content === "Subagent command started.");
  expect(parent?.turn_id).toBeTruthy();
  await expect.poll(async () => {
    const response = await request.get(`/api/trajectories/${parent.turn_id}`);
    await expect(response).toBeOK();
    const { events } = await response.json();
    return events.flatMap((event: { payload?: { toolCallId?: string; subagent_update?: {
      session_id: string; payload: { text: string };
    } } }) => {
      const child = event.payload?.subagent_update;
      return event.payload?.toolCallId === "fixture-subagent-parent" && child?.session_id === "fixture-subagent-child"
        ? [child.payload.text] : [];
    });
  }, { timeout: 9_000 }).toEqual(["Child began working.", "Child is still working.", "Child finished after the reply."]);
  await expect(activity.getByText(/Waiting for background work/)).toHaveCount(0);
});
