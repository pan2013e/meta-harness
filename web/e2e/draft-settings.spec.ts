import { expect } from "@playwright/test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fixtureGit, clickWorkspaceAction, openWorkspace, sendChatMessage, test } from "./fixtures";

test("keeps new chat preferences in the draft until first send", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const creates: unknown[] = [];
  page.on("request", request => {
    if (request.method() === "POST" && request.url().endsWith("/sessions")) creates.push(request.postDataJSON());
  });
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("button", { name: "New chat", exact: true }).click();
  if (hasTouch) await clickWorkspaceAction(page, "Settings", hasTouch);
  else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Session", exact: true }).click();
  await settings.getByRole("button", { name: /^Orchestrator @/ }).click();
  await page.getByRole("menuitem", { name: "@claude", exact: true }).click();
  await settings.getByRole("switch", { name: "Confirm agent dispatch" }).click();
  await page.keyboard.press("Escape");
  await expect(settings).toBeHidden();
  expect(creates).toHaveLength(0);
  await sendChatMessage(page, "@codex Check the draft", hasTouch);
  await expect.poll(() => creates).toEqual([expect.objectContaining({
    orchestrator_member: "claude", confirm_before_dispatch: true,
  })]);
});

test("shares the selected mode across the welcome screen and settings and saves directly to the project", async ({
  page, workspace, server, hasTouch,
}) => {
  const head = () => fixtureGit(server.projectPath, "rev-parse", "HEAD");
  const before = head();
  await openWorkspace(page, workspace, hasTouch);
  const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
  const openSidebar = async () => {
    if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  };
  await openSidebar();
  await sidebar.getByRole("button", { name: "New chat", exact: true }).click();
  const mode = page.getByRole("combobox", { name: "Workspace mode" });
  await expect(mode).toHaveText("Isolated worktrees");
  if (hasTouch) {
    const viewport = page.viewportSize()!;
    const project = page.getByRole("button", { name: /Browser test project/ }).first();
    for (const width of [320, 360, 390]) {
      await page.setViewportSize({ width, height: viewport.height });
      const left = (await project.boundingBox())!;
      const right = (await mode.boundingBox())!;
      expect(left.height).toBeGreaterThanOrEqual(44);
      expect(left.height).toBe(right.height);
      expect(left.y).toBeCloseTo(right.y, 0);
      expect(left.x + left.width).toBeLessThan(right.x);
      expect(right.x + right.width).toBeLessThanOrEqual(width);
    }
    await page.setViewportSize(viewport);
  }
  await mode.click();
  await page.getByRole("option", { name: "Shared folder" }).click();
  if (!hasTouch) await page.getByRole("button", { name: "Usage and settings" }).click();
  await clickWorkspaceAction(page, "Settings", hasTouch);
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Session", exact: true }).click();
  await expect(settings.getByRole("combobox", { name: "Workspace mode" })).toHaveText("Shared folder");
  await settings.getByRole("button", { name: "Close settings" }).click();
  const created = page.waitForResponse(response => response.request().method() === "POST" && response.url().endsWith("/sessions"));
  await sendChatMessage(page, '@codex [MOCK:REPLY text="Shared workspace ready"]', hasTouch);
  const { session } = await (await created).json();
  expect(session.isolation_mode).toBe("shared_cwd");
  expect(session.integration_branch).toBeNull();
  await expect(page.getByText("Shared workspace ready", { exact: true })).toBeVisible({ timeout: 15_000 });
  await openSidebar();
  await sidebar.getByRole("button", { name: "Files", exact: true }).click();
  await sidebar.getByRole("button", { name: /^README.md/ }).click();
  const save = page.getByRole("button", { name: "Save", exact: true });
  await expect(save).toBeVisible();
  if (!hasTouch) {
    await page.locator(".monaco-editor .view-lines").click();
    // Monaco uses the browser's platform. Desktop WebKit emulates a Mac even on Windows.
    const mac = await page.evaluate(() => navigator.userAgent.includes("Macintosh"));
    await page.keyboard.press(mac ? "Meta+a" : "Control+a");
    await page.keyboard.insertText("Direct edit in shared mode");
    await save.click();
    await expect(page.getByText("File saved.", { exact: true })).toBeVisible();
    expect(readFileSync(join(server.projectPath, "README.md"), "utf8")).toBe("Direct edit in shared mode");
    expect(head()).toBe(before);
  }
});

test("accepts an Other answer from a multi-choice harness question", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const args = JSON.stringify({ question: "Where should I save this?", options: ["Top level", "Reports"] });
  await sendChatMessage(page, `@codex [MOCK:MCP tool="user_ask_question" args=${args}]`, hasTouch);
  const choice = page.getByRole("combobox", { name: "Your answer" });
  await choice.click();
  await page.getByRole("option", { name: "Other…" }).click();
  const custom = page.getByPlaceholder("Type your own answer…");
  await expect(custom).toBeFocused();
  await custom.fill("In the release notes");
  const sent = page.waitForResponse(r => r.url().includes("/questions/") && r.request().method() === "POST");
  await page.getByRole("button", { name: "Send answer" }).click();
  const answer = await sent;
  expect(answer.request().postDataJSON()).toEqual({ action: "accept", content: { answer: "In the release notes" } });
  expect(answer.ok()).toBe(true);
  await expect(custom).toBeHidden();
});
