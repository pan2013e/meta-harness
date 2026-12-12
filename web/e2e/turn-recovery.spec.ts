import { expect } from "@playwright/test";
import { openWorkspace, sendChatMessage, test } from "./fixtures";

test("pauses, saves an expiring wait, and stops a rate-limited request", async ({ page, request, workspace, hasTouch }) => {
  await expect(await request.patch(`/api/sessions/${workspace.sessionId}/members/codex/config`, {
    data: { read_only: true },
  })).toBeOK();
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, "@codex [MOCK:429]", hasTouch);

  const card = page.getByRole("region", { name: "Turn recovery" });
  await expect(card.getByRole("heading", { name: "Task paused" })).toBeVisible();
  await expect(card.getByText("codex quota pool · Reset unknown")).toBeVisible();
  const inbox = await (await request.get("/api/inbox")).json();
  expect(inbox.chats.find((chat: { session_id: string }) => chat.session_id === workspace.sessionId).turn_recovery.id).toBeTruthy();

  await card.getByRole("button", { name: "Wait", exact: true }).click();
  const wait = page.getByRole("dialog", { name: "Wait for quota" });
  const automatic = wait.getByRole("switch", { name: "Resume when available" });
  await expect(automatic).not.toBeChecked();
  await automatic.click();
  await expect(wait.getByRole("spinbutton")).toHaveValue("24");
  await wait.getByRole("spinbutton").fill("2");
  await wait.getByRole("button", { name: "Save wait" }).click();
  await expect(wait).toBeHidden();
  await expect(card.getByText(/Wait ends/)).toBeVisible();

  await card.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(card.getByRole("heading", { name: "Task stopped" })).toBeVisible();
  const after = await (await request.get("/api/inbox")).json();
  expect(after.chats.filter((chat: { session_id: string; turn_recovery?: unknown }) =>
    chat.session_id === workspace.sessionId && chat.turn_recovery)).toHaveLength(0);
});
