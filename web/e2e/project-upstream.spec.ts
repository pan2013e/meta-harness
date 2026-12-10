import { dirname, join } from "node:path";
import { expect } from "@playwright/test";
import { fixtureGit, openWorkspace, test } from "./fixtures";

test("refreshes the Git menu from the remote without moving the checkout", async ({ page, workspace, hasTouch, server }) => {
  const root = server.projectPath;
  const base = fixtureGit(root, "rev-parse", "HEAD").trim();
  const branch = fixtureGit(root, "branch", "--show-current").trim();
  const remote = join(dirname(root), "upstream.git");
  const peer = join(dirname(root), "peer");
  fixtureGit(root, "clone", "--bare", ".", remote);
  fixtureGit(root, "remote", "add", "upstream", remote);
  fixtureGit(root, "fetch", "upstream");
  fixtureGit(root, "branch", "--set-upstream-to", `upstream/${branch}`);
  fixtureGit(root, "clone", remote, peer);
  fixtureGit(peer, "commit", "--allow-empty", "-m", "Advance the remote");
  fixtureGit(peer, "push", "origin", branch);

  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  const refreshed = page.waitForResponse(r => r.url().endsWith("/git-upstream") && r.request().method() === "POST");
  await page.getByRole("button", { name: "Files", exact: true }).click();
  expect((await (await refreshed).json()).upstream).toEqual({ ahead: 0, behind: 1 });
  await page.getByRole("button", { name: "Git", exact: true }).click();
  await expect(page.getByRole("menuitem", { name: "Pull from upstream · 1 behind" })).toBeVisible();
  expect(fixtureGit(root, "rev-parse", "HEAD").trim()).toBe(base);

  await page.keyboard.press("Escape");
  fixtureGit(root, "commit", "--allow-empty", "-m", "Advance the local branch");
  const focused = page.waitForResponse(r => r.url().endsWith("/git-upstream") && r.request().method() === "POST");
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  expect((await (await focused).json()).upstream).toEqual({ ahead: 1, behind: 1 });
  await page.getByRole("button", { name: "Git", exact: true }).click();
  await expect(page.getByRole("menuitem", { name: "Push to upstream · 1 ahead" })).toBeVisible();
});
