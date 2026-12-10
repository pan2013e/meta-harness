import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

test("accounts for and cleans only ignored outputs in the selected worktree", async ({ page, request, server, workspace, hasTouch }) => {
  const endpoint = "/api/sessions/" + workspace.sessionId;
  const { session } = await (await request.get(endpoint)).json() as { session: { integration_wt_path: string } };
  const checkout = session.integration_wt_path;
  writeFileSync(join(checkout, ".gitignore"), "/target/\n");
  execFileSync("git", ["-c", "core.autocrlf=false", "add", ".gitignore"], { cwd: checkout });
  mkdirSync(join(checkout, "target"));
  writeFileSync(join(checkout, "target", "artifact.bin"), "fixture");
  writeFileSync(join(checkout, "draft.txt"), "keep draft");
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await clickWorkspaceAction(page, "Settings", hasTouch);
  else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Storage & data" }).click();
  const output = settings.getByRole("region", { name: "Build outputs" });
  await expect(output.getByText("Build outputs · 7 B in 1 worktree")).toBeVisible();
  await output.getByRole("button", { name: "Build outputs by worktree" }).click();
  await expect(output.getByText("target · 7 B")).toBeVisible();
  await output.getByRole("button", { name: "Clean worktree" }).click();
  await page.getByRole("dialog", { name: "Clean build outputs?" })
    .getByRole("button", { name: "Clean build outputs" }).click();
  await expect(output.getByText("Build outputs · 0 B in 0 worktrees")).toBeVisible();
  expect(existsSync(join(checkout, "target", "artifact.bin"))).toBe(false);
  expect(existsSync(join(checkout, "draft.txt"))).toBe(true);
  expect(existsSync(join(server.projectPath, ".git"))).toBe(true);
});
