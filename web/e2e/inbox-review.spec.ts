import { expect } from "@playwright/test";
import type { InboxRecap } from "../src/api/client";
import type { SessionDiffReport } from "../src/types/api";
import { openWorkspace, test } from "./fixtures";

test("binds a review to the checked revision and prioritizes failed checks in the recap", async ({
  page, request, workspace, hasTouch,
}) => {
  test.setTimeout(60_000);
  const id = workspace.sessionId;
  await expect(await request.patch(`/api/sessions/${id}`, {
    data: { check_command_override: 'node -e "process.exit(require(\'node:fs\').readFileSync(\'review.txt\',\'utf8\').includes(\'bad\') ? 9 : 0)"' },
  })).toBeOK();
  const send = async (text: string) => {
    await expect(await request.post(`/api/sessions/${id}/messages`, {
      data: { content: `@codex [MOCK:WRITE path="review.txt" content="${text}"] [MOCK:REPLY text="Agent reports success"]` },
    })).toBeOK();
  };
  const diff = async () => (await (await request.get(`/api/sessions/${id}/diff`)).json()).diff as SessionDiffReport | null;
  await send("good");
  await expect.poll(async () => (await diff())?.review?.state, { timeout: 20_000 }).toBe("ready");
  const old = (await diff())!.review!.revision!;
  await expect(await request.put(`/api/inbox/${id}/review`, { data: old })).toBeOK();
  await expect.poll(async () => (await diff())?.review?.state).toBe("reviewed");
  await send("bad");
  await expect.poll(async () => (await diff())?.review?.state, { timeout: 20_000 }).toBe("failed");
  const failed = (await diff())!.review!;
  expect(failed.changed_since_review).toBe(true);
  expect(failed.revision?.head).not.toBe(old.head);
  expect((await request.put(`/api/inbox/${id}/review`, { data: old })).status()).toBe(409);

  const response = await request.get(`/api/inbox/${id}/recap`);
  await expect(response).toBeOK();
  const recap: InboxRecap = await response.json();
  expect(recap.entries[0].kind).toBe("failure");
  expect(recap.entries.some(entry => entry.kind === "result" && entry.excerpt.includes("Agent reports success"))).toBe(true);
  await openWorkspace(page, workspace, hasTouch);
  await page.getByRole("button", { name: "Since you were away" }).click();
  const dialog = page.getByRole("dialog", { name: "Since you were away" });
  await expect(dialog.getByText("Recorded failure", { exact: true })).toBeVisible();
  await dialog.getByRole("button", { name: "Summarize with agent…" }).click();
  await expect(dialog.getByText("Summarize this chat’s recorded changes in a read-only side chat.")).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await dialog.getByRole("button", { name: "Close recap" }).click();

  await send("good again");
  await expect.poll(async () => (await diff())?.review?.state, { timeout: 20_000 }).toBe("ready");
  const updated = (await diff())!.review!;
  expect(updated.changed_since_review).toBe(true);
  expect(updated.revision?.head).not.toBe(old.head);
  const target = (await diff())!.project_checkout!.head_sha!;
  await expect(await request.post(`/api/sessions/${id}/promote`, {
    data: { mode: "patch", expected_target_sha: target },
  })).toBeOK();
  await expect.poll(async () => (await diff())?.review?.state).toBe("applied");
});
