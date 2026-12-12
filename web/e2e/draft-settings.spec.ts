import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, sendChatMessage, test } from "./fixtures";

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
