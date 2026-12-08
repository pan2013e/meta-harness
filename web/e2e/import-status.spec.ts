import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

test("imports a native history into a new project chat", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("button", { name: "Import harness session", exact: true }).click();
  const modal = page.getByRole("dialog", { name: "Import harness session" });
  await expect(modal.getByText("1 sessions found")).toBeVisible();
  await modal.getByRole("button", { name: /Review the native fixture/ }).click();
  await expect(modal.getByText("Native fixture history is ready.")).toBeVisible();
  await expect(modal.getByText("Native fork available")).toBeVisible();
  await modal.getByRole("textbox", { name: "Session title" }).fill("Imported browser fixture");
  await modal.getByRole("button", { name: "Import Session", exact: true }).click();
  await expect(modal).toBeHidden();
  await expect(page.getByRole("navigation", { name: "Open tabs" }).getByRole("button", { name: "Imported browser fixture", exact: true })).toBeVisible();
  await expect(page.getByText("Native fixture history is ready.")).toBeVisible();
});

test("enables a silent monitor and renders a signed static revision", async ({ page, workspace, hasTouch, request }) => {
  await openWorkspace(page, workspace, hasTouch);
  await clickWorkspaceAction(page, "Status Page", hasTouch);
  await expect(page.getByRole("heading", { name: "Background Progress Monitor" })).toBeVisible();
  const publish = {
    summary: "Browser status fixture",
    files: [
      { path: "index.html", content: '<!doctype html><link rel="stylesheet" href="style.css"><h1>Browser status fixture</h1><p id="script">Script pending</p><script src="main.js"></script>' },
      { path: "style.css", content: "h1{display:inline-block}" },
      { path: "main.js", content: 'document.querySelector("#script").textContent = "Local script loaded";' },
    ],
  };
  await page.getByRole("textbox", { name: "Focus instructions (optional)" }).fill(
    `[MOCK:MCP tool=status_page_publish args=${JSON.stringify(publish)}]`,
  );
  await page.getByRole("button", { name: "Enable Monitor" }).click();
  const frame = page.locator('iframe[title="Status Page preview"]:not([aria-hidden])');
  await expect(frame).toHaveAttribute("sandbox", "allow-scripts");
  const view = frame.contentFrame();
  await expect(view.getByRole("heading", { name: "Browser status fixture" })).toHaveCSS("display", "inline-block");
  await expect(view.getByText("Local script loaded")).toBeVisible();
  await expect(page.getByRole("combobox", { name: "Status page revision" })).toContainText("Rev 1 (Latest)");
  const chat = await request.get(`/api/sessions/${workspace.sessionId}?view=chat`);
  await expect(chat).toBeOK();
  const snapshot = await chat.json();
  expect(snapshot.messages).toEqual([]);
});
