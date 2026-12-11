import { expect } from "@playwright/test";
import { openWorkspace, test } from "./fixtures";

test("imports a native history into a new project chat", { tag: "@platform" }, async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("button", { name: "New chat options", exact: true }).click();
  await expect(page.getByRole("menuitem", { name: "New chat", exact: true })).toHaveCount(0);
  await page.getByRole("menuitem", { name: "Import harness session…", exact: true }).click();
  const modal = page.getByRole("dialog", { name: "Import harness session" });
  await expect(modal.getByText("1 sessions found")).toBeVisible();
  await modal.getByRole("button", { name: /Review the native fixture/ }).click();
  await expect(modal.getByText("Native fixture history is ready.")).toBeVisible();
  await expect(modal.getByText("Native fork available")).toBeVisible();
  await modal.getByRole("textbox", { name: "Session title" }).fill("Imported browser fixture");
  await modal.getByRole("button", { name: "Import Session", exact: true }).click();
  // The fixture creates a checkout and forks the native transcript before closing.
  await expect(modal).toBeHidden({ timeout: 15_000 });
  await expect(page.getByRole("navigation", { name: "Open tabs" }).getByRole("button", { name: "Imported browser fixture", exact: true })).toBeVisible();
  await expect(page.getByText("Native fixture history is ready.")).toBeVisible();
});
