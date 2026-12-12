import { expect } from "@playwright/test";
import { openWorkspace, test } from "./fixtures";

test("uploads a trajectory as a Quick Session transcript copy", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("button", { name: "Import harness session" }).click();
  const modal = page.getByRole("dialog", { name: "Import harness session" });
  const data = [
    { type: "user", sessionId: "uploaded-claude", message: { content: "Review uploaded history" } },
    { type: "assistant", sessionId: "uploaded-claude", message: { content: "Uploaded review finished." } },
  ];
  await modal.locator('input[type="file"]').setInputFiles({
    name: "claude-session.jsonl",
    mimeType: "application/x-ndjson",
    buffer: Buffer.from(data.map(row => JSON.stringify(row)).join("\n")),
  });
  await expect(modal.getByText("claude-session.jsonl")).toBeVisible();
  await modal.getByRole("button", { name: "Import session", exact: true }).click();
  await expect(modal).toBeHidden({ timeout: 15_000 });
  await expect(page.getByText("Uploaded review finished.")).toBeVisible();
  await expect(page.getByText(/fresh conversation with the uploaded transcript/)).toBeVisible();
});

test("imports a native history into a new project chat", { tag: "@platform" }, async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("button", { name: "Import harness session" }).click();
  const modal = page.getByRole("dialog", { name: "Import harness session" });
  await expect(modal.getByText("1 sessions found")).toBeVisible();
  await modal.getByRole("button", { name: /Review the native fixture/ }).click();
  await expect(modal.getByText("Native fixture history is ready.")).toBeVisible();
  await expect(modal.getByText("Native fork available")).toBeVisible();
  await modal.getByRole("textbox", { name: "Session title" }).fill("Imported browser fixture");
  await modal.getByRole("button", { name: "Import session", exact: true }).click();
  // The fixture creates a checkout and forks the native transcript before closing.
  await expect(modal).toBeHidden({ timeout: 15_000 });
  await expect(page.getByRole("navigation", { name: "Open tabs" }).getByRole("button", { name: "Imported browser fixture", exact: true })).toBeVisible();
  await expect(page.getByText("Native fixture history is ready.")).toBeVisible();
});
