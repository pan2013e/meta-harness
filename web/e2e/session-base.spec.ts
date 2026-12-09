import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect } from "@playwright/test";
import { openWorkspace, test } from "./fixtures";

test("previews new base commits before updating the session", async ({ page, server, workspace, hasTouch }) => {
  const git = (...args: string[]) => execFileSync("git", ["-c", "user.name=Fixture", "-c", "user.email=fixture@local", "-c", "core.autocrlf=false", ...args], {
    cwd: server.projectPath, windowsHide: true,
  });
  writeFileSync(join(server.projectPath, "new-base.txt"), "New contents for the base branch\n");
  git("add", "new-base.txt");
  git("commit", "-m", "Add the base update fixture");
  await openWorkspace(page, workspace, hasTouch);
  const banner = page.getByRole("region", { name: "Base branch update" });
  await expect(banner.getByText(/has 1 new commit/)).toBeVisible();
  await banner.getByRole("button", { name: "View commits" }).click();
  await expect(banner.getByText("Add the base update fixture")).toBeVisible();
  await banner.getByRole("button", { name: "Update session" }).click();
  const confirmation = page.getByRole("dialog", { name: /Update this session from/ });
  await expect(confirmation.getByText(/fast-forward/)).toBeVisible();
  const update = page.waitForResponse(response => response.url().endsWith("/update-from-base"), { timeout: 20_000 });
  await confirmation.getByRole("button", { name: "Update session", exact: true }).click();
  expect((await update).ok()).toBe(true);
  await expect(page.getByText(/Session updated from/)).toBeVisible();
  await expect(banner).toHaveCount(0);
});
