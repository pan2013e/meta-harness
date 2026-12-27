import { expect, type Locator } from "@playwright/test";
import { openMemorySettings, clickWorkspaceAction, openWorkspace, test } from "./fixtures";

test("opens file actions on hold and keeps the Sketchboard header on one row", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole("button", { name: "Toggle sidebar" }).click();
  await page.getByRole("button", { name: "Files", exact: true }).click();
  const file = page.getByRole("button", { name: /^README.md/ });
  const bounds = (await file.boundingBox())!;
  await file.dispatchEvent("pointerdown", {
    pointerType: "touch", isPrimary: true, pointerId: 1, clientX: bounds.x + 8, clientY: bounds.y + 8, bubbles: true,
  });
  const menu = page.getByRole("menu", { name: "Workspace files" });
  await expect(menu.getByRole("menuitem", { name: "Copy relative path" })).toBeVisible();
  await file.dispatchEvent("pointerup", { pointerType: "touch", isPrimary: true, pointerId: 1, bubbles: true });
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  const closeSidebar = page.getByRole("button", { name: "Close sidebar", exact: true });
  if (await closeSidebar.isVisible()) await closeSidebar.click();
  await clickWorkspaceAction(page, "Sketchboard", hasTouch);
  const header = page.getByRole("toolbar", { name: "Sketchboard tools" });
  await expect(header.getByRole("button", { name: "More Sketchboard actions" })).toBeVisible();
  await expect(header.getByRole("button", { name: "Focus", exact: true })).toHaveCount(1);
  expect((await header.boundingBox())?.height).toBeLessThanOrEqual(56);
  await header.getByRole("button", { name: "More Sketchboard actions" }).click();
  await page.getByRole("menuitem", { name: "Filter cards" }).click();
  const search = page.getByRole("dialog", { name: "Filter cards" });
  await search.getByRole("searchbox").fill("example");
  await search.getByRole("button", { name: "Done" }).click();
  await header.getByRole("button", { name: "Clear filter" }).click();
  await expect(header.getByRole("button", { name: "Focus", exact: true })).toBeVisible();
});

test("switches and closes tabs from the compact header", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await page.setViewportSize({ width: 390, height: 844 });
  await clickWorkspaceAction(page, "Sketchboard", hasTouch);
  const header = page.getByRole("banner");
  const trigger = header.getByRole("button", { name: "Workspace actions" });
  await expect(header.getByRole("button", { name: "Show all tabs" })).toHaveCount(0);
  await trigger.click();
  const shell = header.getByRole("button", { name: "Open shell" });
  await expect(shell).toBeVisible();
  expect(await shell.evaluate(element => {
    const rect = element.getBoundingClientRect();
    return element.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
  })).toBe(true);
  await trigger.click();
  const switcher = header.getByRole("button", { name: /^Open tabs,/ });
  await expect(switcher).toContainText("Project Sketchboard");
  await expect(header.locator(".workspace-tab-strip")).toHaveCount(0);
  await switcher.click();
  const list = header.getByRole("region", { name: "Open tabs" });
  await expect(list.getByRole("button", { name: "Project Sketchboard", exact: true })).toHaveAttribute("aria-current", "page");
  if (hasTouch) await expectTouchTarget(trigger);
  await page.keyboard.press("Escape");
  await expect(switcher).toBeFocused();
  await switcher.click();
  const chat = list.getByRole("button", { name: workspace.title, exact: true });
  if (hasTouch) await expectTouchTarget(chat);
  await chat.click();
  await expect(list).toBeHidden();
  await expect(switcher).toContainText(workspace.title);
  await switcher.click();
  await list.getByRole("button", { name: "Close Project Sketchboard tab" }).click();
  await expect(switcher).toHaveCount(0);
  await expect(header.getByRole("heading", { name: workspace.title })).toBeVisible();
  await expect(page.getByRole("textbox", { name: "Message group chat" })).toBeVisible();
});

test("keeps text selectable and hides response actions on agent progress", async ({ page, request, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const progress = "Checking the release notes now.";
  const reply = "The release notes are ready for review.";
  const content = `@codex [MOCK:PROGRESS text="${progress}"] [MOCK:SLEEP ms="1500"] [MOCK:REPLY text="${reply}"]`;
  await expect(await request.post(`/api/sessions/${workspace.sessionId}/messages`, { data: { content } })).toBeOK();
  const text = page.getByText(progress, { exact: true });
  await expect(text).toBeVisible();
  const progressRow = page.getByRole("article", { name: "Message from @codex" }).filter({ has: text });
  await expect(progressRow.getByRole("group", { name: "Response actions" })).toHaveCount(0);
  if (hasTouch) {
    await page.clock.install();
    await text.dispatchEvent("pointerdown", { pointerType: "touch", isPrimary: true, pointerId: 1, bubbles: true });
    await page.clock.fastForward(600);
    await text.dispatchEvent("pointerup", { pointerType: "touch", isPrimary: true, pointerId: 1, bubbles: true });
    await expect(page.getByRole("menu", { name: "Message actions" })).toBeHidden();
  }
  const finalText = page.getByText(reply, { exact: true });
  await expect(finalText).toBeVisible();
  await expect(page.locator(".chat-prose").filter({ has: finalText })).toHaveCSS("user-select", "text");
  if (hasTouch) {
    const selection = await finalText.evaluate(element => {
      const range = document.createRange();
      range.selectNodeContents(element);
      document.getSelection()?.removeAllRanges();
      document.getSelection()?.addRange(range);
      const allowed = element.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
      return { allowed, text: document.getSelection()?.toString() };
    });
    expect(selection).toEqual({ allowed: true, text: reply });
    await expect(page.getByRole("menu", { name: "Message actions" })).toBeHidden();
    const options = page.getByRole("article", { name: "Message from @codex" }).filter({ has: finalText })
      .getByRole("button", { name: "Message options" });
    await expectTouchTarget(options);
    await options.tap();
    await expect(page.getByRole("menu", { name: "Message actions" }).getByRole("menuitem", { name: "Quote in composer" })).toBeVisible();
  }
});

test("keeps keyboard reference scroll and project memory filters reachable", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await page.keyboard.press("?");
  const shortcuts = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  const reference = shortcuts.getByRole("region", { name: "Shortcut reference" });
  await reference.focus();
  await expect(reference).toBeFocused();
  await shortcuts.getByRole("button", { name: "Close keyboard shortcuts" }).click();
  await openMemorySettings(page, hasTouch);
  const memory = page.getByRole("region", { name: "Project memory" });
  const jobs = memory.getByRole("button", { name: "Jobs", exact: true });
  if (hasTouch) await expectTouchTarget(jobs);
  await jobs.click();
  if (hasTouch) {
    await expectTouchTarget(memory.getByRole("combobox", { name: "Filter jobs by date" }));
  }
  await memory.getByRole("button", { name: "Facts", exact: true }).click();
  await expect(memory.getByRole("button", { name: "Facts", exact: true })).toHaveAttribute("aria-pressed", "true");
  await memory.getByRole("button", { name: "Add fact" }).click();
  const category = memory.getByRole("button", { name: "Owner", exact: true });
  if (hasTouch) await expectTouchTarget(category);
  await category.click();
  await expect(category).toHaveAttribute("aria-pressed", "true");
});

async function expectTouchTarget(locator: Locator) {
  await expect(locator).toBeVisible();
  const size = (await locator.boundingBox())!;
  expect(size.width).toBeGreaterThanOrEqual(44);
  expect(size.height).toBeGreaterThanOrEqual(44);
}

test("activates composer controls once while editing a draft", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const editor = page.getByRole("textbox", { name: "Message group chat" });
  const composer = page.locator(".chat-composer").filter({ has: editor });
  const model = composer.locator(".composer-model-trigger");
  const attach = composer.getByRole("button", { name: "Attach images or files" });
  const send = composer.getByRole("button", { name: "Send", exact: true });
  const draft = "Verify one tap";
  await editor.fill(draft);
  const activate = async (control: Locator) => {
    await editor.focus();
    if (hasTouch) {
      await expect(editor).toBeFocused();
      await control.tap();
    } else await control.press("Enter");
  };
  await activate(model);
  await expect(model).toHaveAttribute("aria-expanded", "true");
  if (hasTouch) await expect(editor).toBeFocused();
  await page.keyboard.press("Escape");
  if (await model.getAttribute("aria-expanded") === "true") await activate(model);
  await expect(editor).toHaveText(draft);
  const chooser = page.waitForEvent("filechooser");
  await activate(attach);
  await (await chooser).setFiles([]);
  await expect(editor).toHaveText(draft);
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  let sends = 0;
  page.on("request", req => {
    if (req.method() === "POST" && req.postData()?.includes(draft)) sends++;
  });
  await activate(send);
  await expect(editor).toHaveText("");
  await expect.poll(() => sends).toBe(1);
  await expect(page.getByText(draft, { exact: true })).toHaveCount(1);
});

test("dismisses touch help without releasing the control and keeps hover help accessible", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const model = page.locator(".chat-composer .composer-model-trigger");
  const help = page.getByRole("tooltip");
  if (hasTouch) {
    await model.dispatchEvent("pointerdown", { pointerType: "touch", pointerId: 7, isPrimary: true });
    await expect(help).toBeVisible();
    await expect(help).toBeHidden({ timeout: 4500 });
    await model.dispatchEvent("pointercancel", { pointerType: "touch", pointerId: 7, isPrimary: true });
  } else {
    await model.hover();
    await expect(help).toBeVisible();
    await model.press("Escape");
    await expect(help).toBeHidden();
  }
});

test("keeps the header and composer usable after resizing back to portrait", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const size = page.viewportSize()!;
  await page.setViewportSize({ width: 844, height: 390 });
  await expect(page.getByRole("banner")).toBeVisible();
  await expect(page.getByRole("banner").getByRole("button", { name: "Session actions" })).toBeInViewport();
  await page.setViewportSize({ width: 390, height: 844 });
  const menu = page.getByRole("button", { name: "Workspace actions", exact: true });
  if (hasTouch) await menu.tap(); else await menu.click();
  await expect(page.getByRole("region", { name: "Workspace actions menu" })).toBeVisible();
  await menu.click();
  await page.getByRole("button", { name: /permission policy/ }).click();
  await expect(page.getByText("Approval mode", { exact: true })).toBeVisible();
  await page.mouse.click(12, 100);
  await page.getByRole("button", { name: /Context usage for/ }).click();
  const usage = page.getByRole("region", { name: "Context usage" });
  await expect(usage.getByText("@codex")).toBeVisible();
  await expect(usage.getByText("@claude")).toBeVisible();
  await expect(usage.getByRole("button")).toHaveCount(0);
  await page.setViewportSize(size);
});

test("switches orchestrator from the workspace header", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const header = page.getByRole("banner");
  await header.getByRole("button", { name: hasTouch ? "Workspace actions" : "Session actions", exact: true }).click();
  const picker = header.getByRole("button", { name: "Orchestrator @codex", exact: true });
  const menu = page.getByRole("menu", { name: "Choose orchestrator" });
  const toggle = () => hasTouch ? picker.tap() : picker.click();
  await toggle();
  await expect(menu).toBeVisible();
  await toggle();
  await expect(menu).toBeHidden();
  await expect(picker).toHaveAttribute("aria-expanded", "false");
  await toggle();
  await page.getByRole("menuitem", { name: "@claude", exact: true }).click();
  await expect(header.getByRole("button", { name: "Orchestrator @claude", exact: true })).toBeVisible();
});
