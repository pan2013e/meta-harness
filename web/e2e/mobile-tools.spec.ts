import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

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
});
