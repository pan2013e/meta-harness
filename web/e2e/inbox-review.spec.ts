import { expect } from "@playwright/test";
import type { InboxRecap } from "../src/api/client";
import type { SessionDiffReport } from "../src/types/api";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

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
  expect((await request.get(`/api/sessions/${id}/diff/file?${new URLSearchParams({
    path: "review.txt", review_base: old.base, review_head: old.head,
  })}`)).status()).toBe(409);

  const response = await request.get(`/api/inbox/${id}/recap`);
  await expect(response).toBeOK();
  const recap: InboxRecap = await response.json();
  expect(recap.entries[0].kind).toBe("failure");
  expect(recap.entries.some(entry => entry.kind === "result" && entry.excerpt.includes("Agent reports success"))).toBe(true);
  await openWorkspace(page, workspace, hasTouch);
  await page.getByRole("button", { name: /updates? since you were away/ }).click();
  const dialog = page.getByRole("dialog", { name: "Since you were away" });
  await expect(dialog.getByText("Recorded failure", { exact: true })).toBeVisible();
  await dialog.getByRole("button", { name: "Summarize with agent…" }).click();
  await expect(dialog.getByText("Summarize this chat’s recorded changes in a read-only side chat.")).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await dialog.getByRole("button", { name: "Close recap" }).click();

  const originalFileDiff = page.waitForResponse(response => {
    const url = new URL(response.url());
    return url.pathname.endsWith("/diff/file") && url.searchParams.get("review_head") === failed.revision?.head;
  });
  await clickWorkspaceAction(page, "Review & Promote", hasTouch);
  const pinned = await originalFileDiff;
  expect(pinned.ok()).toBe(true);
  const pinnedDiff = (await pinned.json()).diff;
  expect(pinnedDiff.modified_content).toBe("bad");
  expect(pinnedDiff.original_content).toBeNull();
  const files = page.getByRole("region", { name: "File changes" });
  await expect(files.getByText("+bad", { exact: true })).toBeVisible();
  await expect(files.locator(".bg-neg-soft")).toHaveCount(0);
  await expect(files.getByText("Loading changes…", { exact: true })).toHaveCount(0);
  await page.getByRole("button", { name: "Close diff review" }).click();

  await page.route("**/diff/file?**", route => route.fulfill({ status: 409, json: { error: "The review changed. Refresh to see the current diff." } }), { times: 1 });
  await clickWorkspaceAction(page, "Review & Promote", hasTouch);
  await expect(files.getByRole("alert")).toContainText("The review changed");
  await files.getByRole("button", { name: "Refresh review" }).click();
  await expect(files.getByText("+bad", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Close diff review" }).click();

  await send("good again");
  await expect.poll(async () => (await diff())?.review?.state, { timeout: 20_000 }).toBe("ready");
  const updated = (await diff())!.review!;
  expect(updated.changed_since_review).toBe(true);
  expect(updated.revision?.head).not.toBe(old.head);
  const inboxReview = async () => (await (await request.get("/api/inbox?details=true")).json()).chats.find((chat: { session_id: string }) => chat.session_id === id)?.review?.state;
  await expect.poll(inboxReview, { timeout: 15_000 }).toBe("ready");
  await expect(await request.post(`/api/inbox/${id}/dismiss`, { data: { key: `review:${updated.revision!.head}` } })).toBeOK();
  await expect.poll(inboxReview).toBeUndefined();
  const target = (await diff())!.project_checkout!.head_sha!;
  await expect(await request.post(`/api/sessions/${id}/promote`, {
    data: { mode: "patch", expected_target_sha: target },
  })).toBeOK();
  await expect.poll(async () => (await diff())?.review?.state).toBe("applied");
});

test("keeps an empty recap in chat actions", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await expect(page.getByRole("button", { name: /updates? since you were away/ })).toHaveCount(0);
  if ((page.viewportSize()?.width ?? 1280) < 640) {
    await clickWorkspaceAction(page, "Since you were away", hasTouch);
  } else {
    await page.getByRole("button", { name: "Chat actions", exact: true }).click();
    await page.getByRole("menuitem", { name: "Since you were away", exact: true }).click();
  }
  await expect(page.getByRole("dialog", { name: "Since you were away" }).getByText("No new results in this visit.")).toBeVisible();
});
