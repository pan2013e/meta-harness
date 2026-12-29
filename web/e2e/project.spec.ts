import { expect, type Page } from "@playwright/test";
import { openMemorySettings, clickWorkspaceAction, showDiffActions, openWorkspace, selectEditorText, sendChatMessage, test } from "./fixtures";

async function expectProjectPreview(page: Page) {
  await page.getByRole("button", { name: "Preview", exact: true }).click();
  const iframe = page.locator('iframe[title="preview.html webpage"]');
  await expect(iframe).toHaveAttribute("sandbox", "allow-scripts");
  // Firefox can expose the initial about:blank frame before the signed preview navigates.
  await expect.poll(() => page.frame({ url: "**/preview/**/preview.html" }), { timeout: 15_000 }).not.toBeNull();
  await expect(iframe.contentFrame().getByRole("heading", { name: "Browser test preview" })).toBeVisible();
}

test("opens a workspace file from chat in a sandboxed preview tab", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '[MOCK:REPLY text="[Open project preview](./preview.html)"]', hasTouch);
  const reply = page.getByRole("article").filter({
    has: page.getByRole("button", { name: "Copy message as Markdown" }),
  });
  const previewLink = reply.getByRole("link", { name: "Open project preview", exact: true });
  await previewLink.click();
  const tabs = page.getByRole("navigation", { name: "Open tabs" });
  await expect(tabs.getByText("preview.html", { exact: true })).toBeVisible();
  await expectProjectPreview(page);
  if (hasTouch) await tabs.getByRole("button", { name: "Open tabs" }).click();
  await tabs.getByRole("button", { name: workspace.title, exact: true }).click();
  await expect(previewLink).toBeVisible();
});

test("keeps Preview disabled until the editable file toolbar is ready", async ({ page, workspace, hasTouch }) => {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const editing = page.waitForRequest(request => request.url().endsWith("/files/preview.html?edit=true"));
  await page.route("**/files/preview.html?edit=true", async route => {
    await gate;
    await route.continue();
  });
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("button", { name: /^Files$/i }).click();
  await page.getByRole("button", { name: /^preview.html/ }).click();
  await editing;
  const preview = page.getByRole("button", { name: "Preview", exact: true });
  try {
    await expect(preview).toBeVisible();
    expect(await preview.isDisabled()).toBe(true);
  } finally {
    release();
  }
  await expect(preview).toBeEnabled();
  await expectProjectPreview(page);
});

test("pins a Project memory fact and finds it after reopening", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await openMemorySettings(page, hasTouch);
  const memory = page.getByRole("region", { name: "Project memory", exact: true });
  const summary = "Keep the bibliography manifest under docs/references.json.";
  await expect(memory.getByRole("textbox", { name: "New project fact" })).toHaveCount(0);
  await memory.getByRole("button", { name: "Add fact" }).click();
  await memory.getByRole("textbox", { name: "New project fact" }).fill(summary);
  await memory.getByRole("button", { name: "Pin", exact: true }).click();
  await expect(memory.getByText(summary, { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Close settings" }).click();
  await page.reload();
  await expect(page.getByRole("textbox", { name: "Message group chat" })).toBeVisible();
  await openMemorySettings(page, hasTouch);
  const search = memory.getByPlaceholder("Search jobs and project facts");
  await search.fill("zznomatchingtermzz");
  await expect(memory.getByText(summary, { exact: true })).toHaveCount(0);
  await search.fill("bibliography");
  await expect(memory.getByText(summary, { exact: true })).toBeVisible();
});

test("keeps side chat replies separate and reopens the read-only chat", async ({ page, request, workspace, hasTouch }) => {
  test.setTimeout(60_000);
  await openWorkspace(page, workspace, hasTouch);
  await clickWorkspaceAction(page, "Side chats", hasTouch);
  const menu = page.getByRole("region", { name: "Side chats", exact: true });
  await menu.getByRole("button", { name: "New side chat" }).click();
  const side = page.getByRole("region", { name: "Side chat", exact: true });
  await expect(side.getByText("Read-only", { exact: true })).toBeVisible();
  await sendChatMessage(side, 'Review the release guide [MOCK:REPLY text="The reply belongs to this side chat"]', hasTouch);
  const tabs = page.getByRole("navigation", { name: "Open tabs" });
  await expect(tabs).toContainText("Review the release guide", { timeout: 15_000 });
  const reply = page.getByText("The reply belongs to this side chat", { exact: true });
  await expect(reply).toBeVisible({ timeout: 15_000 });
  const modelButton = side.getByRole("button", { name: /, model and reasoning effort$/ });
  await expect(modelButton).toHaveAttribute("data-agent", "codex");
  // The server can briefly reject a switch while the completed reply's turn
  // releases its session reservation.
  await expect(async () => {
    await expect(modelButton).toBeEnabled();
    if ((await modelButton.getAttribute("aria-expanded")) !== "true") await modelButton.click();
    const [response] = await Promise.all([
      page.waitForResponse(
        (response) => response.request().method() === "PATCH" && response.url().endsWith("/member"),
        { timeout: 5_000 },
      ),
      side.getByRole("group", { name: "Side chat agent" }).getByRole("button", { name: "@claude", exact: true }).click(),
    ]);
    expect(response.status(), await response.text()).toBe(200);
  }).toPass({ timeout: 20_000 });
  await expect(modelButton).toHaveAttribute("data-agent", "claude");
  await expect(modelButton).toBeEnabled();
  await page.keyboard.press("Escape");
  await expect(reply).toBeVisible();
  await sendChatMessage(side, '[MOCK:REPLY text="A second agent joined the side chat"]', hasTouch);
  await expect(side.getByText("A second agent joined the side chat", { exact: true })).toBeVisible({ timeout: 15_000 });
  await page.getByRole("button", { name: "Return to chat" }).click();
  await expect(reply).not.toBeVisible();
  const response = await request.get(`/api/sessions/${workspace.sessionId}/side-chats`);
  await expect(response).toBeOK();
  const { sessions }: { sessions: { title: string }[] } = await response.json();
  expect(sessions).toHaveLength(1);
  if (!hasTouch) await expect(page.getByRole("button", { name: "Side chats", exact: true })).toHaveText("1");
  await clickWorkspaceAction(page, "Side chats", hasTouch);
  const curated = menu.getByRole("button", { name: sessions[0].title, exact: true });
  await expect(curated).toContainText("@claude");
  await curated.click();
  await expect(side.getByText("The reply belongs to this side chat", { exact: true })).toBeVisible();
  await expect(modelButton).toHaveAttribute("data-agent", "claude");
});

test("searches the transcript and downloads a file attachment from its chat", async ({ page, request, workspace, hasTouch }) => {
  const messages = `/api/sessions/${workspace.sessionId}/messages`;
  const sent = await request.post(messages, { data: {
    content: "Index the orchid evidence.",
    attachments: [{ filename: "orchid-note.txt", mime_type: "text/plain", data: Buffer.from("Orchid attachment").toString("base64") }],
  } });
  await expect(sent).toBeOK();
  const { message }: { message: { id: string; metadata: { attachments: { id: string }[] } } } = await sent.json();
  const id = message.metadata.attachments[0].id;
  const results = await request.get(`/api/search?q=orchid&session_id=${workspace.sessionId}`);
  await expect(results).toBeOK();
  expect((await results.json()).results).toContainEqual(expect.objectContaining({ message_id: message.id }));
  const attachment = await request.get(`${messages}/${message.id}/attachments/${id}`);
  await expect(attachment).toBeOK();
  expect(attachment.headers()["content-disposition"]).toContain("attachment");
  expect(attachment.headers()["x-content-type-options"]).toBe("nosniff");
  expect(await attachment.text()).toBe("Orchid attachment");
  await openWorkspace(page, workspace, hasTouch);
  await expect(page.getByRole("link", { name: "orchid-note.txt" })).toBeVisible();
  if (!hasTouch) {
    await page.getByRole("textbox", { name: "Message group chat" }).focus();
    await page.keyboard.press("Control+f");
    const find = page.getByRole("searchbox", { name: "Find in chat" });
    await find.fill("orchid");
    await expect(page.getByRole("button", { name: "Next match" })).toBeEnabled();
    await find.press("Enter");
    await expect(page.getByRole("search", { name: "Find in chat" }).getByText(/1 of/)).toBeVisible();
    await find.press("Escape");
    await page.keyboard.press("Control+Shift+n");
    await page.keyboard.press("Control+k");
    const palette = page.getByRole("dialog", { name: "Command palette" });
    await palette.getByRole("searchbox").fill("orchid");
    await palette.getByRole("button", { name: /Index the orchid evidence/i }).first().click();
    await expect(page.getByRole("link", { name: "orchid-note.txt" })).toBeVisible();
  }

  const editor = page.getByRole("textbox", { name: "Message group chat" });
  const accepted = await editor.evaluate((element) => {
    const transfer = new DataTransfer();
    for (let index = 1; index <= 12; index++) {
      transfer.items.add(new File(["File only request"], `drop-only-${index}.txt`, { type: "text/plain" }));
    }
    const accepted = !element.dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: transfer }));
    element.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: transfer }));
    return accepted;
  });
  expect(accepted).toBe(true);
  const submitted = page.waitForResponse((response) => response.url().endsWith(messages) && response.request().method() === "POST");
  await page.getByRole("button", { name: "Send", exact: true }).click();
  const response = await submitted;
  expect(response.ok()).toBe(true);
  expect(response.request().postDataJSON()).toMatchObject({
    content: "",
    attachments: Array.from({ length: 12 }, (_, index) => ({ filename: `drop-only-${index + 1}.txt` })),
  });
  await expect(page.getByRole("link", { name: "drop-only-12.txt", exact: true })).toBeVisible();
});

test("checkpoints a workspace edit and reviews the selected file", async ({ page, request, workspace, hasTouch }) => {
  const base = `/api/sessions/${workspace.sessionId}`;
  const opened = await request.get(`${base}/files/preview.html?edit=true`);
  await expect(opened).toBeOK();
  const { etag, content }: { etag: string; content: string } = await opened.json();
  const edited = content.replace("Browser test preview", "Browser edit checkpoint");
  expect(edited).not.toBe(content);
  const saved = await request.put(`${base}/files/preview.html`, { data: { content: edited, expected_etag: etag } });
  await expect(saved).toBeOK();
  expect((await saved.json()).commit).toMatch(/^[a-f0-9]{40}$/);
  const stale = await request.put(`${base}/files/preview.html`, { data: { content, expected_etag: etag } });
  expect(stale.status()).toBe(409);
  const file = await request.get(`${base}/diff/file?path=preview.html`);
  await expect(file).toBeOK();
  expect((await file.json()).diff.modified_content).toContain("Browser edit checkpoint");
  await openWorkspace(page, workspace, hasTouch);
  await clickWorkspaceAction(page, "Review & Promote", hasTouch);
  await expect(page.getByRole("region", { name: "File changes" })).toBeVisible();
  const changedFile = page.getByRole("combobox", { name: "Changed file" });
  await expect(changedFile).toHaveAttribute("data-value", "preview.html");
  const oldMode = hasTouch ? "Side by side" : "Inline";
  const nextMode = hasTouch ? "Inline" : "Side by side";
  await page.getByRole("button", { name: oldMode, exact: true }).click();
  await expect(page.getByRole("button", { name: nextMode, exact: true })).toBeVisible();
  const marker = page.getByRole("region", { name: "File changes" }).locator(".insert-sign.codicon").first();
  await expect(marker).toBeVisible();
  // Monaco replaces the gutter when changing layout. A computed style kept
  // across the font load can belong to a marker that has left the document.
  expect(await page.evaluate(async () => {
    const fonts = await document.fonts.load("16px codicon");
    return fonts.some((font) => font.status === "loaded");
  })).toBe(true);
  await expect(marker).toHaveCSS("font-family", /codicon/, { pseudo: "before" });
  await showDiffActions(page);
  if (hasTouch) {
    const menu = page.locator(".editor-actions:popover-open");
    const apply = menu.getByRole("button", { name: /Apply to / });
    await expect(apply.locator(".apply-branch-icon")).toBeVisible();
    const rows = await menu.locator(":scope > :is(button, label)").evaluateAll(items => items.map(el => {
      const css = getComputedStyle(el);
      return [css.color, css.paddingLeft, css.height, css.fontWeight, css.backgroundColor];
    }));
    expect(rows.length).toBeGreaterThanOrEqual(6);
    for (const row of rows) expect(row).toEqual(rows[0]);
  }
  await page.getByRole("checkbox", { name: "Ignore whitespace" }).check();
  const tabs = page.getByRole("navigation", { name: "Open tabs" });
  await page.getByRole("button", { name: "Open file", exact: true }).click();
  if (hasTouch) await tabs.getByRole("button", { name: "Open tabs" }).click();
  await expect(tabs.getByRole("button", { name: "preview.html", exact: true })).toHaveAttribute("aria-current", "page");
  const diff = tabs.getByRole("button", { name: "Review changes", exact: true });
  await diff.click();
  await showDiffActions(page);
  await expect(page.getByRole("checkbox", { name: "Ignore whitespace" })).toBeChecked();
  await expect(page.getByRole("button", { name: nextMode, exact: true })).toBeVisible();
  if (!hasTouch) {
    await page.getByRole("button", { name: "Split beside chat" }).click();
    await expect(page.getByRole("textbox", { name: "Message group chat" })).toBeVisible();
    await expect(changedFile).toHaveAttribute("data-value", "preview.html");
  }
});


test("opens workspace files from the tree and checkpoints an edit from Quick open", async ({ page, request, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
  await sidebar.getByRole("button", { name: /^files$/i }).click();
  await sidebar.getByRole("button", { name: /^preview.html/ }).click();
  const tabs = page.getByRole("navigation", { name: "Open tabs" });
  await expect(tabs.getByText("preview.html", { exact: true })).toBeVisible();
  await expectProjectPreview(page);

  if (!hasTouch) {
    await tabs.getByRole("button", { name: workspace.title, exact: true }).click();
    await page.keyboard.press("Control+p");
    const quickOpen = page.getByRole("dialog", { name: "Quick open" });
    await quickOpen.getByRole("searchbox", { name: "Find workspace files" }).fill("preview.html");
    await quickOpen.getByRole("button", { name: "preview.html", exact: true }).click();
    await page.getByRole("button", { name: "View source" }).click();
    await page.locator(".monaco-editor .view-lines").click();
    await selectEditorText(page);
    const replacement = "<!DOCTYPE html><h1>Edited from the keyboard</h1>";
    await page.keyboard.insertText(replacement);
    await expect(page.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
    const saved = page.waitForResponse((response) => response.request().method() === "PUT" && response.url().endsWith("/files/preview.html"));
    await page.keyboard.press("ControlOrMeta+s");
    const response = await saved;
    expect(response.ok()).toBe(true);
    const { content }: { content: string } = response.request().postDataJSON();
    expect(content).toContain(replacement);
    const reviewed = await request.get(`/api/sessions/${workspace.sessionId}/diff/file?path=preview.html`);
    await expect(reviewed).toBeOK();
    expect((await reviewed.json()).diff.modified_content).toBe(content);
  }
});
