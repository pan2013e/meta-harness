import { expect } from "@playwright/test";
import { openWorkspace, sendChatMessage, test } from "./fixtures";

test("opens a workspace file from chat in a sandboxed preview tab", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '[MOCK:REPLY text="[Open project preview](./preview.html)"]', hasTouch);
  const reply = page.getByRole("article").filter({
    has: page.getByRole("button", { name: "Copy message as Markdown" }),
  });
  const previewLink = reply.getByRole("link", { name: "Open project preview", exact: true });
  await previewLink.click();
  const tabs = page.getByRole("navigation", { name: "Open tabs" });
  await expect(tabs.getByRole("button", { name: "preview.html", exact: true })).toHaveAttribute("aria-current", "page");
  const iframe = page.locator('iframe[title="preview.html webpage"]');
  await expect(iframe).toHaveAttribute("sandbox", "allow-scripts");
  await expect(iframe.contentFrame().getByRole("heading", { name: "Browser test preview" })).toBeVisible();
  await tabs.getByRole("button", { name: workspace.title, exact: true }).click();
  await expect(previewLink).toBeVisible();
});

test("pins a Project Memory fact and finds it after reopening", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const memoryButton = page.getByRole("button", { name: "Memory", exact: true });
  await memoryButton.click();
  const memory = page.getByRole("dialog", { name: "Project Memory", exact: true });
  const summary = "Keep the bibliography manifest under docs/references.json.";
  await memory.getByRole("textbox", { name: "New project fact" }).fill(summary);
  await memory.getByRole("button", { name: "Pin", exact: true }).click();
  await expect(memory.getByText(summary, { exact: true })).toBeVisible();
  await memory.getByRole("button", { name: "Close memory" }).click();
  await page.reload();
  await memoryButton.click();
  const search = memory.getByPlaceholder("Search jobs and project facts");
  await search.fill("zznomatchingtermzz");
  await expect(memory.getByText(summary, { exact: true })).toHaveCount(0);
  await search.fill("bibliography");
  await expect(memory.getByText(summary, { exact: true })).toBeVisible();
});

test("keeps side chat replies separate and reopens the read-only chat", async ({ page, request, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const sideChats = page.getByRole("button", { name: "Side chats", exact: true });
  await sideChats.click();
  const menu = page.getByRole("region", { name: "Side chats", exact: true });
  await menu.getByRole("button", { name: "New side chat" }).click();
  const side = page.getByRole("region", { name: "Side chat", exact: true });
  await expect(side.getByText("Read-only workspace", { exact: true })).toBeVisible();
  await sendChatMessage(side, '[MOCK:REPLY text="The reply belongs to this side chat"]', hasTouch);
  const reply = page.getByText("The reply belongs to this side chat", { exact: true });
  await expect(reply).toBeVisible();
  await page.getByRole("button", { name: "Return to chat" }).click();
  await expect(reply).not.toBeVisible();
  const response = await request.get(`/api/sessions/${workspace.sessionId}/side-chats`);
  await expect(response).toBeOK();
  const { sessions }: { sessions: { title: string }[] } = await response.json();
  expect(sessions).toHaveLength(1);
  await sideChats.click();
  await menu.getByRole("button", { name: sessions[0].title, exact: true }).click();
  await expect(side.getByText("The reply belongs to this side chat", { exact: true })).toBeVisible();
});
