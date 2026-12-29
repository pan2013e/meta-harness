import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect } from "@playwright/test";
import type { APIRequestContext, Page } from "@playwright/test";
import { showDiffActions, openWorkspace, selectEditorText, test } from "./fixtures";

async function writeFile(request: APIRequestContext, base: string, path: string, content: string) {
  const file = `${base}/files/${path}`;
  if (!(await request.get(`${file}?edit=true`)).ok()) {
    await expect(await request.post(`${base}/tree`, { data: { operation: "new_file", path } })).toBeOK();
  }
  const { etag } = await (await request.get(`${file}?edit=true`)).json();
  await expect(await request.put(file, { data: { content, expected_etag: etag } })).toBeOK();
}

async function openSidebarTab(page: Page, name: "Files" | "Git", touch: boolean | undefined) {
  if (touch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("button", { name: new RegExp(`^${name}`) }).click();
}

test("commits workspace edits, saves from the modified diff and discards a file with confirmation", async ({ page, request, workspace, hasTouch }) => {
  const base = `/api/sessions/${workspace.sessionId}`;
  await expect(await request.post(`${base}/tree`, { data: { operation: "new_file", path: "new.txt" } })).toBeOK();
  const file = `${base}/files/new.txt`;
  const read = async () => (await (await request.get(file + "?edit=true")).json()) as { content: string; etag: string };
  await expect(await request.put(file, { data: { content: "first", expected_etag: (await read()).etag } })).toBeOK();
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("button", { name: "Git", exact: true }).click();
  const git = page.getByRole("region", { name: "Source control" });
  await git.getByRole("textbox", { name: "Commit message" }).fill("Save new text");
  const commit = page.waitForResponse(response => response.url().endsWith("/diff/commit"));
  await git.getByRole("button", { name: "Commit", exact: true }).click();
  expect((await (await commit).json()).committed).toBe(true);
  await expect(git.getByRole("textbox", { name: "Commit message" })).toHaveCount(0);
  const review = page.waitForResponse(response => {
    const url = new URL(response.url());
    return url.pathname === `${base}/diff/file` && url.searchParams.get("path") === "new.txt";
  });
  await git.getByRole("button", { name: "Review new.txt" }).click();
  const controls = page.locator('header[aria-label="Diff controls"]');
  await expect(controls.getByRole("combobox", { name: "Changed file" })).toHaveAttribute("data-value", "new.txt");
  const reviewed = await review;
  expect(reviewed.status()).toBe(200);
  expect((await reviewed.json()).diff.modified_content).toBe("first");
  const editor = page.locator(".monaco-diff-editor .modified .view-lines:not(.line-delete)").first();
  await expect(editor).toContainText("first");
  if (!hasTouch) {
    await editor.click();
    await selectEditorText(page);
    await page.keyboard.insertText("updated text");
    await expect(controls.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
    await showDiffActions(page);
    await controls.getByRole("button", { name: "Close diff review" }).click();
    const unsaved = page.getByRole("dialog", { name: /Discard unsaved changes/ });
    await unsaved.getByRole("button", { name: "Cancel" }).click();
    await editor.click();
    await page.keyboard.press("ControlOrMeta+s");
    await expect.poll(async () => (await read()).content).toBe("updated text");
  }
  const discard = controls.getByRole("button", { name: "Discard file", exact: true });
  await showDiffActions(page);
  await discard.click();
  const dialog = page.getByRole("dialog", { name: "Discard file changes?" });
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await showDiffActions(page);
  await expect(discard).toBeEnabled();
  await discard.click();
  const revert = page.waitForResponse(response => response.url().endsWith("/diff/revert"));
  await dialog.getByRole("button", { name: "Discard file" }).click();
  expect((await (await revert).json()).reverted).toBe(true);
  await expect(page.getByRole("region", { name: "File changes" })).toContainText("No file changes.");
  expect((await request.get(file)).ok()).toBe(false);
});

test("discarding a renamed file brings the original back", async ({ page, request, workspace, hasTouch }) => {
  const base = `/api/sessions/${workspace.sessionId}`;
  const changed = async () => (await (await request.get(`${base}/diff`)).json()).diff.files as { path: string; old_path: string | null; status: string }[];
  const tracked = (await (await request.get(`${base}/tree`)).json()).entries
    .find((entry: { kind: string; path: string }) => entry.kind === "file").path as string;
  const original = await (await request.get(`${base}/files/${tracked}`)).text();
  await expect(await request.post(`${base}/tree`, { data: { operation: "rename", path: tracked, name: "renamed.txt" } })).toBeOK();
  await expect(await request.post(`${base}/diff/commit`, { data: { message: "Rename a file" } })).toBeOK();
  expect(await changed()).toMatchObject([{ path: "renamed.txt", old_path: tracked, status: "R" }]);

  await openWorkspace(page, workspace, hasTouch);
  await openSidebarTab(page, "Git", hasTouch);
  const git = page.getByRole("region", { name: "Source control" });
  await git.getByText("renamed.txt", { exact: true }).hover();
  await git.getByRole("button", { name: "Discard renamed.txt" }).click();
  const dialog = page.getByRole("dialog", { name: "Discard file changes?" });
  await expect(dialog).toContainText(`Restore ${tracked}`);
  const restored = page.waitForResponse(response => response.url().endsWith(`${base}/diff/revert`));
  await dialog.getByRole("button", { name: "Discard file" }).click();
  expect((await (await restored).json()).reverted).toBe(true);
  await expect(git).toContainText("No file changes.");
  expect(await (await request.get(`${base}/files/${tracked}`)).text()).toBe(original);
  expect((await request.get(`${base}/files/renamed.txt`)).ok()).toBe(false);
});

test("keeps an edit made outside the app while Discard waits for confirmation", async ({ page, request, workspace, hasTouch }) => {
  const base = `/api/sessions/${workspace.sessionId}`;
  const { session } = await (await request.get(base)).json() as { session: { integration_wt_path: string } };
  const tracked = (await (await request.get(`${base}/tree`)).json()).entries
    .find((entry: { kind: string }) => entry.kind === "file").path as string;
  await expect(await request.post(`${base}/tree`, { data: { operation: "rename", path: tracked, name: "renamed.txt" } })).toBeOK();
  await expect(await request.post(`${base}/diff/commit`, { data: { message: "Rename a file" } })).toBeOK();
  await openWorkspace(page, workspace, hasTouch);
  await openSidebarTab(page, "Git", hasTouch);
  const git = page.getByRole("region", { name: "Source control" });
  const discard = async () => {
    await git.getByText("renamed.txt", { exact: true }).hover();
    await git.getByRole("button", { name: "Discard renamed.txt" }).click();
    await expect(dialog).toBeVisible();
  };
  const dialog = page.getByRole("dialog", { name: "Discard file changes?" });
  await discard();
  const renamed = join(session.integration_wt_path, "renamed.txt");
  const edited = readFileSync(renamed, "utf8") + "written in another editor\n";
  writeFileSync(renamed, edited);
  await dialog.getByRole("button", { name: "Discard file" }).click();
  await expect(page.getByText(/renamed\.txt changed since you reviewed it/)).toBeVisible();
  expect(readFileSync(renamed, "utf8")).toBe(edited);
  expect(existsSync(join(session.integration_wt_path, tracked))).toBe(false);

  // The changes refresh, so a second, informed Discard goes through.
  await expect(git.getByRole("textbox", { name: "Commit message" })).toBeVisible();
  await discard();
  const reverted = page.waitForResponse(response => response.url().endsWith(`${base}/diff/revert`));
  await dialog.getByRole("button", { name: "Discard file" }).click();
  expect((await reverted).status()).toBe(200);
  await expect(git.getByText("renamed.txt", { exact: true })).toHaveCount(0);
  expect(existsSync(renamed)).toBe(false);
});

test("opening a file never edits it, and typing keeps its byte-order mark", async ({ page, request, workspace, hasTouch }) => {
  const base = `/api/sessions/${workspace.sessionId}`;
  const files = { "bom.txt": "\uFEFFalpha\nbeta\n", "mixed.txt": "alpha\r\nbeta\ngamma\n" };
  for (const [path, content] of Object.entries(files)) await writeFile(request, base, path, content);
  const read = async (path: string) => (await (await request.get(`${base}/files/${path}?edit=true`)).json()).content as string;
  await page.addInitScript(() => localStorage.setItem("mh_editor_auto_save", "true"));
  const saves: string[] = [];
  page.on("request", sent => { if (sent.method() === "PUT" && sent.url().includes("/files/")) saves.push(sent.url()); });
  await openWorkspace(page, workspace, hasTouch);
  const open = async (path: string) => {
    await openSidebarTab(page, "Files", hasTouch);
    const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
    await sidebar.getByText(path, { exact: true }).click();
  };
  for (const [path, content] of Object.entries(files)) {
    await open(path);
    await expect(page.locator(".monaco-editor .view-lines").filter({ visible: true })).toContainText("alpha");
    // Auto-save runs 1.2 seconds after an edit.
    await page.waitForTimeout(1_600);
    await expect(page.getByLabel("Unsaved")).toHaveCount(0);
    expect(await read(path)).toBe(content);
  }
  expect(saves).toEqual([]);

  await open("bom.txt");
  await page.locator(".monaco-editor .view-lines").filter({ visible: true }).click();
  // Monaco binds Start of File to Command+Up on the emulated Mac keyboard.
  const mac = await page.evaluate(() => navigator.userAgent.includes("Macintosh"));
  await page.keyboard.press(mac ? "Meta+ArrowUp" : "Control+Home");
  await page.keyboard.insertText("new ");
  await expect.poll(() => read("bom.txt")).toBe("\uFEFFnew alpha\nbeta\n");
});

test("shows a failed apply beside the file's own warning", async ({ page, request, workspace, hasTouch }) => {
  const base = `/api/sessions/${workspace.sessionId}`;
  await writeFile(request, base, "new.txt", "first\n");
  await expect(await request.post(`${base}/diff/commit`, { data: { message: "Add a file" } })).toBeOK();
  await page.route("**/promote", route => route.fulfill({ status: 409, json: { error: "Merge conflict in new.txt" } }));
  await page.route("**/files/new.txt?edit=true", route => route.fulfill({ status: 500, json: {} }));
  await openWorkspace(page, workspace, hasTouch);
  await openSidebarTab(page, "Git", hasTouch);
  const failedOpen = page.waitForResponse(response => response.url().endsWith(`${base}/files/new.txt?edit=true`));
  await page.getByRole("button", { name: "Review new.txt" }).click();
  expect((await failedOpen).status()).toBe(500);
  await expect(page.getByText("Could not open the live file for editing.")).toBeVisible();
  await showDiffActions(page);
  await page.locator('header[aria-label="Diff controls"]').getByRole("button", { name: /^Apply to/ }).click();
  await page.getByRole("menuitem", { name: "Merge" }).click();
  await expect(page.getByText("Merge conflict in new.txt")).toBeVisible();
  await expect(page.getByText("Could not open the live file for editing.")).toBeVisible();
});

test("clears the Files marker when a session's last change goes away", async ({ page, request, workspace, hasTouch }) => {
  const base = `/api/sessions/${workspace.sessionId}`;
  const tracked = (await (await request.get(`${base}/tree`)).json()).entries
    .find((entry: { kind: string }) => entry.kind === "file").path as string;
  await writeFile(request, base, tracked, "changed\n");
  await openWorkspace(page, workspace, hasTouch);
  await openSidebarTab(page, "Files", hasTouch);
  const marker = page.getByLabel("Git status M");
  await expect(marker).toBeVisible();
  const { diff } = await (await request.get(`${base}/diff`)).json();
  await expect(await request.post(`${base}/diff/revert`, {
    data: { path: tracked, fingerprint: diff.files[0].fingerprint },
  })).toBeOK();
  await expect(marker).toHaveCount(0);
});

test("follows a rename from another client that leaves the change totals alone", async ({ page, request, workspace, hasTouch }) => {
  const base = `/api/sessions/${workspace.sessionId}`;
  await writeFile(request, base, "test-a.txt", "draft\n");
  await openWorkspace(page, workspace, hasTouch);
  await openSidebarTab(page, "Files", hasTouch);
  await expect(page.getByText("test-a.txt", { exact: true })).toBeVisible();
  await expect(page.getByLabel("Git status U")).toBeVisible();
  await expect(await request.post(`${base}/tree`, { data: { operation: "rename", path: "test-a.txt", name: "test-b.txt" } })).toBeOK();
  await expect(page.getByText("test-b.txt", { exact: true })).toBeVisible();
  await expect(page.getByText("test-a.txt", { exact: true })).toHaveCount(0);
  await expect(page.getByLabel("Git status U")).toBeVisible();
});

test("offers to open the recovery file after a successful discard with a warning", async ({ page, request, workspace, hasTouch }) => {
  const base = `/api/sessions/${workspace.sessionId}`;
  const { session } = await (await request.get(base)).json();
  const recovery = ".mh-discard-0123456789abcdef0123456789abcdef";
  writeFileSync(join(session.integration_wt_path, "README.md"), "edit to discard");
  await page.route(`**${base}/diff/revert`, async route => {
    const response = await route.fetch();
    expect(response.ok()).toBe(true);
    writeFileSync(join(session.integration_wt_path, recovery), "recovered editor text");
    await route.fulfill({ response, json: {
      ...await response.json(),
      warning: { message: `An editor saved README.md during discard. Recover that edit from ${recovery}.`, path: recovery },
    } });
  });
  await openWorkspace(page, workspace, hasTouch);
  await openSidebarTab(page, "Git", hasTouch);
  const git = page.getByRole("region", { name: "Source control" });
  await git.getByText("README.md", { exact: true }).hover();
  await git.getByRole("button", { name: "Discard README.md" }).click();
  const result = page.waitForResponse(response => response.url().endsWith(`${base}/diff/revert`));
  await page.getByRole("dialog", { name: "Discard file changes?" }).getByRole("button", { name: "Discard file" }).click();
  expect((await (await result).json()).warning.path).toBe(recovery);
  const notifications = page.getByLabel("In-app notifications");
  await expect(notifications).toContainText(recovery);
  await expect(notifications).not.toContainText("Discarded changes");
  const opened = page.waitForResponse(response => response.url().includes(`/files/${recovery}`));
  await notifications.getByRole("button", { name: "Open file" }).click();
  expect((await opened).ok()).toBe(true);
  await expect(page.getByRole("button", { name: "Close sidebar" })).toHaveCount(0);
  await expect(page.locator(".monaco-editor .view-lines").filter({ visible: true })).toContainText("recovered editor text");
});
