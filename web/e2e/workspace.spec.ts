import AxeBuilder from "@axe-core/playwright";
import { expect, type Locator, type Page } from "@playwright/test";
import { openMemorySettings, clickWorkspaceAction, openWorkspace, sendChatMessage, test } from "./fixtures";

async function chooseOption(page: Page, combobox: Locator, optionName: string) {
  if ((await combobox.getAttribute("aria-expanded")) !== "true") await combobox.click();
  await page.getByRole("option", { name: optionName, exact: true }).click();
}

async function expectNoHorizontalOverflow(region: Locator) {
  await expect.poll(() => region.evaluate((element) => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(1);
}

async function expectAccessible(page: Page, selector?: string) {
  const scan = new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag21a", "wcag2aa", "wcag21aa", "wcag22aa"])
    .disableRules(["meta-viewport"]);
  if (selector) scan.include(selector);
  const result = await scan.analyze();
  expect(result.violations.map(({ id, nodes }) => ({
    id, nodes: nodes.map(({ target, failureSummary }) => ({ target, failureSummary })),
  }))).toEqual([]);
}

test("meets accessibility checks across chat, Sketchboard and project memory", { tag: "@platform" }, async ({ page, workspace, hasTouch, browserName }) => {
  test.skip(browserName === "firefox" && process.platform === "win32", "Firefox 159 crashed inside axe on Windows.");
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '[MOCK:REPLY text="Accessibility review complete"]', hasTouch);
  await expect(page.getByText("Accessibility review complete", { exact: true })).toBeVisible();
  await expectAccessible(page);

  await clickWorkspaceAction(page, "Sketchboard", hasTouch);
  const canvas = page.getByRole("region", { name: /Sketchboard canvas/i });
  await expect(canvas).toBeVisible();
  await canvas.getByRole("button", { name: "Add checklist", exact: true }).first().click();
  const remove = canvas.getByRole("button", { name: "Remove First step" });
  await remove.focus();
  await expect(remove).toHaveCSS("opacity", "1");
  const size = await remove.boundingBox();
  expect(size?.width).toBeGreaterThanOrEqual(24);
  expect(size?.height).toBeGreaterThanOrEqual(24);
  await expectAccessible(page);

  await openMemorySettings(page, hasTouch);
  await expect(page.getByRole("region", { name: "Project memory" })).toBeVisible();
  await expectAccessible(page, 'section[aria-label="Project memory"]');
});

test("saves and restores workspace settings with readable, labeled controls", async ({ page, request, workspace, hasTouch, browserName }) => {
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("button", { name: "Usage and settings" }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Session", exact: true }).click();
  const advanced = settings.getByRole("button", { name: /^Advanced\b/ });
  await advanced.nth(0).click();
  await advanced.nth(1).click();
  const session = settings.getByRole("form", { name: "This session" });
  const project = settings.getByRole("form", { name: "Project defaults" });
  await expect(session).toContainText("Inherited command npm test");
  await expect(session).toContainText("Native Git worktree");
  await expect(project).toContainText("web/node_modules");
  await expectNoHorizontalOverflow(session);
  await expectNoHorizontalOverflow(project);

  const confirmDispatch = settings.getByRole("switch", { name: "Confirm agent dispatch" });
  await expect(confirmDispatch).not.toBeChecked();
  await confirmDispatch.click();
  await expect(confirmDispatch).toBeChecked();
  await expect.poll(async () => {
    const response = await request.get(`/api/sessions/${workspace.sessionId}?view=chat`);
    await expect(response).toBeOK();
    return (await response.json()).session.confirm_before_dispatch;
  }).toBe(true);

  const mode = session.getByRole("combobox", { name: "Post-merge check" });
  const save = session.getByRole("button", { name: "Save session settings" });
  await expect(mode).toHaveAccessibleName("Post-merge check");
  await expect(save).toHaveAccessibleName("Save session settings");
  // Firefox 159 crashed inside axe on Windows. Playwright checks roles, names and layout in all engines.
  if (browserName !== "firefox" || process.platform !== "win32") {
    await expectAccessible(page, 'dialog[aria-label="Settings"]');
  }
  await chooseOption(page, mode, "Run a custom check");
  await expect(save).toBeDisabled();
  await session.getByRole("textbox", { name: "Session check command" }).fill("echo draft");
  await session.getByRole("button", { name: "Discard changes" }).click();
  await expect(mode).toHaveAttribute("data-value", "project");
  await chooseOption(page, mode, "Disable checks for this session");
  await save.click();
  await expect(session.getByRole("status")).toHaveText("Session worktree settings saved.");
  const detail = async () => {
    const response = await request.get(`/api/sessions/${workspace.sessionId}?view=chat`);
    await expect(response).toBeOK();
    return response.json() as Promise<{ session: { check_command_override?: string | null } }>;
  };
  expect((await detail()).session.check_command_override).toBe("");
  await chooseOption(page, mode, "Use project check");
  await save.click();
  await expect(session.getByRole("status")).toHaveText("Session worktree settings saved.");
  expect((await detail()).session.check_command_override ?? null).toBeNull();

  await project.getByRole("textbox", { name: "Project check command" }).fill("echo project-check");
  await project.getByRole("button", { name: "Save project defaults" }).click();
  await expect(session).toContainText("Inherited command echo project-check");
});

test("sends chat from the keyboard or touch and renders a reply from the mock agent", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '[MOCK:REPLY text="Browser check complete"]', hasTouch);
  await expect(page.getByText("Browser check complete", { exact: true })).toBeVisible();
  const mermaid = ["```mermaid", "flowchart LR", "  A[Draft] --> B[Review]", "```"].join("\n");
  await sendChatMessage(page, mermaid, hasTouch);
  // Wait for the reply so the activity indicator and transcript layout settle
  // before clicking the diagram controls.
  await expect(page.getByText(/^Completed on mock-fast:/)).toBeVisible({ timeout: 15_000 });
  const message = page.getByRole("article", { name: "Your message" }).filter({ hasText: "mermaid" });
  const diagram = message.getByRole("img", { name: "Mermaid diagram" });
  await expect(diagram).toBeVisible();
  await expect(diagram).toHaveAttribute("src", /^blob:/);
  await message.getByRole("button", { name: "Source", exact: true }).click();
  await expect(message.getByText("A[Draft] --> B[Review]", { exact: false })).toBeVisible();
  await message.getByRole("button", { name: "Diagram", exact: true }).click();
  await expect(diagram).toBeVisible();
});

test("keeps Sketchboard navigation usable in desktop tabs and after mobile rotation", async ({ page, workspace, hasTouch, viewport }) => {
  await openWorkspace(page, workspace, hasTouch);
  await clickWorkspaceAction(page, "Sketchboard", hasTouch);
  const canvas = page.getByRole("region", { name: /Sketchboard canvas/i });
  await expect(canvas).toBeVisible();
  const addNote = page.getByRole("button", { name: "Add Markdown note" });
  await addNote.click();
  await expect(canvas.getByText("New Note", { exact: true })).toBeVisible();
  const back = page.getByRole("button", { name: "Return to chat" });

  if (hasTouch && viewport) {
    await page.setViewportSize({ width: viewport.height, height: viewport.width });
    await page.evaluate(() => window.dispatchEvent(new Event("orientationchange")));
    await back.tap();
    const board = page.getByRole("button", { name: "Sketchboard 1", exact: true });
    await expect(board).toBeVisible();
    await page.setViewportSize(viewport);
    await page.evaluate(() => window.dispatchEvent(new Event("orientationchange")));
    await clickWorkspaceAction(page, "Sketchboard 1", hasTouch);
    await expect(page.getByRole("separator", { name: "Resize split pane" })).toHaveCount(0);
  } else {
    const board = page.getByRole("button", { name: "Sketchboard 1", exact: true });
    await back.focus();
    await page.keyboard.press("Enter");
    await board.focus();
    await page.keyboard.press("Enter");
  }
  await expect(canvas.getByText("New Note", { exact: true })).toBeVisible();
});
