import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, selectEditorText, test } from "./fixtures";

test("isolates tabs, retains the shell and restores the last file in each group chat", async ({ page, request, workspace, hasTouch }) => {
  const detail = await (await request.get(`/api/sessions/${workspace.sessionId}`)).json();
  const other = "Independent workspace";
  await expect(await request.post(`/api/projects/${detail.session.project_id}/sessions`, {
    data: { title: other, orchestrator_member: "codex" },
  })).toBeOK();
  await openWorkspace(page, workspace, hasTouch);
  const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
  const tabs = page.getByRole("navigation", { name: "Open tabs" });
  const drawer = async () => {
    if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  };
  const choose = async (title: string) => {
    await drawer();
    await sidebar.getByRole("button", { name: "Chats", exact: true }).click();
    await sidebar.getByRole("button", { name: title, exact: true }).click();
  };
  await clickWorkspaceAction(page, "Open shell", hasTouch);
  const terminal = page.getByRole("region", { name: "In-web session shell" });
  await expect(terminal).toBeVisible();
  const original = await terminal.elementHandle();
  await choose(other);
  await expect(tabs.getByRole("heading", { name: other })).toBeVisible();
  await expect(tabs).not.toContainText("Shell");
  await drawer();
  await sidebar.getByRole("button", { name: "Files", exact: true }).click();
  await sidebar.getByRole("button", { name: /^README.md/ }).click();
  await expect(tabs).toContainText("README.md");
  await choose(workspace.title);
  await expect(terminal).toBeVisible();
  expect(await terminal.evaluate((node, previous) => node === previous, original)).toBe(true);
  await expect(tabs).not.toContainText("README.md");
  await choose(other);
  await expect(tabs).toContainText("README.md");
  await choose(other);
  await expect(page.getByRole("textbox", { name: "Message group chat" })).toBeVisible();
  await expect(tabs).toContainText(other);
});

test("keeps an unsaved editor and an unsaved diff in separate chats", async ({ page, request, workspace, hasTouch }) => {
  const first = `/api/sessions/${workspace.sessionId}`;
  const { session } = await (await request.get(first)).json();
  const secondTitle = "Review documentation";
  const created = await request.post(`/api/projects/${session.project_id}/sessions`, {
    data: { title: secondTitle, orchestrator_member: "codex" },
  });
  const second = `/api/sessions/${(await created.json()).session.id}`;
  const url = `${second}/files/README.md`;
  const { etag } = await (await request.get(url + "?edit=true")).json();
  await expect(await request.put(url, { data: { content: "Review this change", expected_etag: etag } })).toBeOK();
  await openWorkspace(page, workspace, hasTouch);
  const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
  const select = async (name: string) => {
    if (hasTouch && !await sidebar.isVisible()) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
    await sidebar.getByRole("button", { name, exact: true }).click();
  };
  await select("Files");
  await sidebar.getByRole("button", { name: /^README.md/ }).click();
  const editor = page.locator(".monaco-editor:visible .view-lines").first();
  const edit = async (text: string) => {
    await editor.click();
    await selectEditorText(page);
    await page.keyboard.insertText(text);
    await expect(editor).toContainText(text);
  };
  await edit("Unsaved in first");
  await select("Chats");
  await select(secondTitle);
  const review = page.waitForResponse(response => {
    const url = new URL(response.url());
    return url.pathname === `${second}/diff/file` && url.searchParams.get("path") === "README.md";
  });
  await clickWorkspaceAction(page, "Review & Promote", hasTouch);
  expect((await review).status()).toBe(200);
  const modified = page.locator(".monaco-diff-editor .modified .view-lines:not(.line-delete)").first();
  await expect(modified).toContainText("Review this change");
  await modified.click();
  await selectEditorText(page);
  await page.keyboard.insertText("Unsaved in second");
  await expect(modified).toContainText("Unsaved in second");
  await select(workspace.title);
  await expect(editor).toContainText("Unsaved in first");
  await select(secondTitle);
  await expect(modified).toContainText("Unsaved in second");
});
