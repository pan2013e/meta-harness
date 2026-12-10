import { expect } from "@playwright/test";
import { openWorkspace, test } from "./fixtures";

test("reviews and saves retained Git work without a resumable chat turn", async ({ page, workspace, hasTouch }) => {
  const { sessionId, title } = workspace;
  const url = "**/api/sessions/" + sessionId + "/interrupted-git";
  await page.route(url, route => route.fulfill({ json: [{
    turn_id: "turn_retained",
    base: "a".repeat(40),
    head: "b".repeat(40),
    member: "codex",
    index_changed: true,
    can_apply: false,
    commits: "bbbbbbb Keep the private change",
  }] }));
  const branch = "mh-recovered/" + sessionId + "/turn_retained";
  await page.route(url + "/turn_retained", async route => {
    expect(route.request().postDataJSON()).toBe("save_branch");
    await route.fulfill({ json: { branch } });
  });
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  const options = page.getByRole("button", { name: "Session options for " + title });
  if (!hasTouch) await page.getByRole("button", { name: title, exact: true }).first().hover();
  await options.click();
  await page.getByRole("menuitem", { name: "Interrupted Git work" }).click();
  const dialog = page.getByRole("dialog", { name: "Interrupted Git work" });
  await expect(dialog.getByText("@codex")).toBeVisible();
  await dialog.getByRole("button", { name: "View commits" }).click();
  await expect(dialog.getByText("bbbbbbb Keep the private change")).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Apply to session" })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Save as branch" }).click();
  await expect(page.getByText("Saved as " + branch + ".")).toBeVisible();
});
