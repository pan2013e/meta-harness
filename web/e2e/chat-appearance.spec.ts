import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, sendChatMessage, test } from "./fixtures";

test("keeps chat tools in the actions menu and uses the original offline fonts", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const header = page.getByRole("banner");
  await expect(header.getByRole("heading", { name: workspace.title })).toBeVisible();
  await expect(header.getByRole("button", { name: /Close .* tab/ })).toHaveCount(0);
  await expect(header.getByRole("button", { name: /^Orchestrator @/ })).toHaveCount(0);
  await clickWorkspaceAction(page, "Search chat", hasTouch);
  await expect(page.getByRole("searchbox", { name: "Find in chat" })).toBeFocused();
  await page.getByRole("button", { name: "Close search" }).click();
  await sendChatMessage(page, '[MOCK:REPLY text="A readable response with `code`."]', hasTouch);
  const prose = page.locator(".agent-reply .chat-prose").first();
  await expect(prose).toHaveCSS("font-family", /Plus Jakarta Sans Variable/);
  await expect(prose.locator("code")).toHaveCSS("font-family", /JetBrains Mono Variable/);
  await expect(page.getByRole("article", { name: "Your message" }).locator(".chat-prose")).toHaveCSS("font-family", /Plus Jakarta Sans Variable/);
  for (const family of ["Plus Jakarta Sans Variable", "JetBrains Mono Variable"]) {
    expect(await page.evaluate(async name => (await document.fonts.load(`16px "${name}"`)).length, family)).toBeGreaterThan(0);
  }
  if (!hasTouch) await page.getByRole("button", { name: "Usage and settings" }).click();
  await clickWorkspaceAction(page, "Settings", hasTouch);
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Appearance", exact: true }).click();
  await expect(settings.getByRole("combobox", { name: "Chat font" })).toHaveCount(0);
});

test("aligns action labels and gives the Quiet updates switch the same row as other commands", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await page.getByRole("button", { name: hasTouch ? "Workspace actions" : "Session actions", exact: true }).click();
  const menu = page.getByRole("region", { name: /^(Workspace|Session) actions menu$/ });
  await expect(menu.getByRole("switch", { name: "Quiet updates" })).toBeVisible();
  const rows = await menu.locator(".workspace-action").evaluateAll(items => items.map(item => ({
    height: item.getBoundingClientRect().height,
    color: getComputedStyle(item).color,
    iconLeft: item.querySelector("svg")!.getBoundingClientRect().left,
  })));
  expect(rows.length).toBeGreaterThanOrEqual(4);
  for (const row of rows) {
    expect(row.height).toBeGreaterThanOrEqual(hasTouch ? 44 : 32);
    expect(row).toEqual(rows[0]);
  }
});
