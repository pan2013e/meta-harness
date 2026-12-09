import { expect, type Locator, type Page } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, sendChatMessage, test } from "./fixtures";

async function expectCentered(page: Page, dialog: Locator) {
  const viewport = page.viewportSize()!;
  await expect.poll(async () => {
    const bounds = await dialog.boundingBox();
    if (!bounds) return Number.POSITIVE_INFINITY;
    return Math.max(Math.abs(bounds.x + bounds.width / 2 - viewport.width / 2),
      Math.abs(bounds.y + bounds.height / 2 - viewport.height / 2), 16 - bounds.x, 16 - bounds.y);
  }).toBeLessThan(3);
  const { x, y } = (await dialog.boundingBox())!;
  expect(x).toBeGreaterThanOrEqual(15);
  expect(y).toBeGreaterThanOrEqual(15);
}

async function expectConversationPosition(page: Page, dialog: Locator, mobile: boolean) {
  if (!mobile) return expectCentered(page, dialog);
  await expect.poll(async () => {
    const bounds = await dialog.boundingBox();
    if (!bounds) return Number.POSITIVE_INFINITY;
    const viewport = page.viewportSize()!;
    return Math.max(Math.abs(bounds.x), Math.abs(bounds.width - viewport.width),
      Math.abs(bounds.y + bounds.height - viewport.height));
  }).toBeLessThan(3);
}

test("deletes two explicitly selected orphan conversations and keeps outside history protected", async ({ page, request, workspace, hasTouch }, testInfo) => {
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.setViewportSize({ width: 390, height: 844 });
  if (hasTouch) await clickWorkspaceAction(page, "Settings", hasTouch);
  else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  await page.getByRole("button", { name: "Storage & Data", exact: true }).click();
  await page.getByRole("button", { name: /^Advanced ·/ }).click();
  await page.getByRole("button", { name: "Manage Claude conversations" }).click();
  const list = page.getByRole("dialog", { name: "Claude conversations and storage" });
  await expectConversationPosition(page, list, hasTouch);
  await expect(list.getByRole("button", { name: "Close", exact: true })).toHaveText("");
  const mobileRadii = testInfo.project.name === "ios-webkit" ? { sheet: "24px", popup: "14px" }
    : testInfo.project.name === "android-chromium" ? { sheet: "28px", popup: "28px" } : null;
  if (mobileRadii) {
    await expect(list).toHaveCSS("border-top-left-radius", mobileRadii.sheet);
    await expect(list).toHaveCSS("border-bottom-left-radius", "0px");
  }
  await list.getByRole("switch", { name: "Show conversations from outside Meta-Harness" }).check();
  await expect(list.getByText("Outside fixture conversation")).toBeVisible();
  await expectConversationPosition(page, list, hasTouch);
  const footer = list.locator("footer");
  const cleanup = footer.getByRole("button", { name: /Clean up orphaned and one-off/ });
  await expect(cleanup).toBeVisible();
  if (mobileRadii) {
    const controlRadius = await list.evaluate(element => getComputedStyle(element).getPropertyValue("--corner-control").trim());
    await expect(cleanup).toHaveCSS("border-top-left-radius", controlRadius);
    await expect(list.getByRole("button", { name: "Close", exact: true })).toHaveCSS("border-top-left-radius", controlRadius);
  }
  const footerBounds = (await footer.boundingBox())!;
  const buttonBounds = (await cleanup.boundingBox())!;
  const rightPadding = await footer.evaluate(element => parseFloat(getComputedStyle(element).paddingRight));
  expect(Math.abs(footerBounds.x + footerBounds.width - rightPadding - buttonBounds.x - buttonBounds.width)).toBeLessThan(2);
  await expect(list.getByRole("checkbox", { name: "Select Outside fixture conversation" })).toHaveCount(0);
  const orphans = list.getByRole("checkbox", { name: "Select Orphaned harness conversation" });
  await expect(orphans).toHaveCount(2);
  await orphans.first().check();
  await orphans.last().check();
  await list.getByRole("button", { name: "Delete", exact: true }).click();
  const confirmation = page.getByRole("dialog", { name: "Delete 2 conversations?" });
  await expectCentered(page, confirmation);
  const popupRadius = await confirmation.evaluate(dialog => getComputedStyle(dialog).borderTopLeftRadius);
  await expect(confirmation.getByRole("button", { name: "Cancel", exact: true })).toHaveCSS("border-top-left-radius", popupRadius);
  await expect(confirmation.getByRole("button", { name: "Delete conversations" })).toHaveCSS("border-top-left-radius", popupRadius);
  if (mobileRadii) {
    await expect(confirmation).toHaveCSS("border-top-left-radius", mobileRadii.popup);
  }
  await confirmation.getByRole("button", { name: "Delete conversations" }).click();
  await expect(orphans).toHaveCount(0);
  const protectedAttempt = await request.post("/api/adapters/claude/conversations/actions", { data: { action: "delete", ids: ["fixture-external"] } });
  await expect(protectedAttempt).toBeOK();
  expect(await protectedAttempt.json()).toEqual({ results: [{ id: "fixture-external", status: "protected" }] });
});

test("keeps the Settings dialog inside the visible viewport when the keyboard shrinks it", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await page.setViewportSize({ width: 390, height: 844 });
  await clickWorkspaceAction(page, "Settings", hasTouch);
  const dialog = page.getByRole("dialog", { name: "Settings", exact: true });
  await expectCentered(page, dialog);
  await page.setViewportSize({ width: 390, height: 510 });
  await expectCentered(page, dialog);
  const bounds = (await dialog.boundingBox())!;
  expect(bounds.y + bounds.height).toBeLessThanOrEqual(495);
});

test("uses the desktop platform's radius for controls, cards, menus, and dialogs", async ({ page, workspace, hasTouch }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "platform", { get: () => "Win32" });
    Object.defineProperty(navigator, "userAgentData", { get: () => undefined });
    Object.defineProperty(navigator, "userAgent", { get: () => "Mozilla/5.0 (Windows NT 10.0; Win64; x64)" });
  });
  await openWorkspace(page, workspace, hasTouch);
  const root = page.locator("html");
  await expect(root).toHaveAttribute("data-platform", "windows");
  const expected = {
    windows: ["4px", "8px", "8px", "8px", "8px"],
    macos: ["6px", "10px", "12px", "16px", "16px"],
    linux: ["6px", "12px", "12px", "18px", "18px"],
  };
  for (const [platform, radii] of Object.entries(expected)) {
    const applied = await root.evaluate((element, platform) => {
      element.setAttribute("data-platform", platform);
      const buttons = ["rounded-md", "rounded-lg", "rounded-xl", "rounded-2xl"].map(className => {
        const control = document.createElement("button");
        control.className = className;
        element.ownerDocument.body.append(control);
        const radius = getComputedStyle(control).borderTopLeftRadius;
        control.remove();
        return radius;
      });
      return [...buttons, getComputedStyle(element).getPropertyValue("--corner-sheet").trim()];
    }, platform);
    expect(applied).toEqual(radii);
    const composer = page.locator(".composer-field");
    await expect(composer).toHaveCSS("border-top-left-radius", radii[1]);
    await expect(composer.getByRole("button", { name: "Send", exact: true })).toHaveCSS("border-top-left-radius", radii[1]);
    await expect(composer.getByRole("button", { name: "Attach images or files" })).toHaveCSS("border-top-left-radius", radii[1]);
  }
});

test("chat surfaces and menu overlays use the platform scale", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, 'Check this formatting.\n\n```js\nconst radius = 8;\n```', hasTouch);
  const bubble = page.getByRole("article", { name: "Your message" }).locator(".rounded-message");
  const code = bubble.locator(".rounded-code").filter({ hasText: "const radius = 8;" });
  await expect(code).toBeVisible({ timeout: 15_000 });
  const radius = await page.locator("html").evaluate(root => getComputedStyle(root).getPropertyValue("--corner-card").trim());
  await expect(bubble).toHaveCSS("border-top-left-radius", radius);
  await expect(code).toHaveCSS("border-top-left-radius", radius);
  const composer = page.locator(".composer-field");
  await expect(composer).toHaveCSS("border-top-left-radius", radius);
  await expect(composer.getByRole("button", { name: "Send", exact: true })).toHaveCSS("border-top-left-radius", radius);
  const models = page.getByRole("button", { name: "Model and reasoning effort" });
  await expect(models).toBeEnabled({ timeout: 15_000 });
  await models.click();
  const menuRadius = await page.locator("html").evaluate(root => getComputedStyle(root).getPropertyValue("--corner-menu").trim());
  await expect(composer.locator(".rounded-menu").filter({ visible: true }).first()).toHaveCSS("border-top-left-radius", menuRadius);
});
