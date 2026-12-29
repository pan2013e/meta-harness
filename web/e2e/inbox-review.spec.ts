import { expect } from "@playwright/test";
import type { InboxRecap } from "../src/api/client";
import type { GitCheckStatus, SessionDiffReport } from "../src/types/api";
import { clickWorkspaceAction, showDiffActions, openWorkspace, test } from "./fixtures";

test("binds a review to the checked revision and prioritizes failed checks in the recap", async ({
  page, request, workspace, hasTouch,
}) => {
  test.setTimeout(60_000);
  const id = workspace.sessionId;
  await expect(await request.patch(`/api/sessions/${id}`, {
    data: { check_command_override: 'node -e "process.exit(require(\'node:fs\').readFileSync(\'review.txt\',\'utf8\').includes(\'bad\') ? 9 : 0)"' },
  })).toBeOK();
  const send = async (text: string) => {
    const sent = await request.post(`/api/sessions/${id}/messages`, {
      data: { content: `@codex [MOCK:WRITE path="review.txt" content="${text}"] [MOCK:REPLY text="Agent reports success"]` },
    });
    await expect(sent).toBeOK();
    const chain: string = (await sent.json()).message.chain_id;
    expect(chain).toBeTruthy();
    return chain;
  };
  const diff = async () => (await (await request.get(`/api/sessions/${id}/diff`)).json()).diff as SessionDiffReport | null;
  const waitForCheck = async (chain: string, state: "ready" | "failed") => {
    // A full diff scans Git. Wait for this message's check before asking for
    // the review, and require both sources to identify the same commit.
    let checked: SessionDiffReport;
    await expect.poll(async () => {
      const snapshot = await request.get(`/api/sessions/${id}?view=chat`);
      const check: GitCheckStatus | null = (await snapshot.json()).session.last_check_status;
      if (!check || check.chain_id !== chain || check.status !== (state === "ready" ? "passed" : "failed")) return;
      const report = await diff();
      if (!report?.review?.revision || report.review.revision.head !== check.commit_sha) return;
      checked = report;
      return report.review.state;
    }, { timeout: 20_000 }).toBe(state);
    return checked!.review!;
  };
  const old = (await waitForCheck(await send("good"), "ready")).revision!;
  await expect(await request.put(`/api/inbox/${id}/review`, { data: old })).toBeOK();
  await expect.poll(async () => (await diff())?.review?.state).toBe("reviewed");
  const failed = await waitForCheck(await send("bad"), "failed");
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
  await expect(page.getByRole("separator", { name: "New messages" })).toBeVisible();

  const waitForReview = () => page.waitForResponse(response => {
    const url = new URL(response.url());
    return url.pathname.endsWith("/diff/file") && url.searchParams.get("review_head") === failed.revision?.head;
  });
  const originalFileDiff = waitForReview();
  await clickWorkspaceAction(page, "Review & Promote", hasTouch);
  const pinned = await originalFileDiff;
  expect(pinned.ok()).toBe(true);
  const pinnedDiff = (await pinned.json()).diff;
  expect(pinnedDiff.modified_content).toBe("bad");
  expect(pinnedDiff.original_content).toBeNull();
  const files = page.getByRole("region", { name: "File changes" });
  await expect(files.locator(".modified .view-lines:not(.line-delete)").getByText("bad", { exact: true }).first()).toBeVisible();
  await expect(files.locator(".bg-neg-soft")).toHaveCount(0);
  await expect(files.getByText("Loading changes…", { exact: true })).toHaveCount(0);
  await showDiffActions(page);
  await page.getByRole("button", { name: "Close diff review" }).click();

  await page.route("**/diff/file?**", route => route.fulfill({ status: 409, json: { error: "The review changed. Refresh to see the current diff." } }), { times: 1 });
  await clickWorkspaceAction(page, "Review & Promote", hasTouch);
  await expect(files.getByRole("alert")).toContainText("The review changed");
  const refreshed = waitForReview();
  await files.getByRole("button", { name: "Refresh review" }).click();
  const refreshedFile = await refreshed;
  expect(refreshedFile.status()).toBe(200);
  expect((await refreshedFile.json()).diff.modified_content).toBe("bad");
  await expect(files.locator(".modified .view-lines:not(.line-delete)").getByText("bad", { exact: true }).first()).toBeVisible();
  await showDiffActions(page);
  await page.getByRole("button", { name: "Close diff review" }).click();

  const updated = await waitForCheck(await send("good again"), "ready");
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

test("omits the divider in an empty chat", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await expect(page.getByRole("separator", { name: "New messages" })).toHaveCount(0);
});
