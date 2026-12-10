import AxeBuilder from "@axe-core/playwright";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { expect, type Page } from "@playwright/test";
import { openWorkspace, sendChatMessage, test } from "./fixtures";

async function openRecovery(page: Page, title: string, hasTouch: boolean) {
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  else await page.getByRole("button", { name: title, exact: true }).first().hover();
  await page.getByRole("button", { name: "Session options for " + title }).click();
  await page.getByRole("menuitem", { name: "Interrupted Git work" }).click();
  const dialog = page.getByRole("dialog", { name: "Interrupted Git work" });
  await expect(dialog).toBeVisible();
  if (hasTouch) await expect(page.getByRole("complementary", { name: "Workspace navigation", includeHidden: true })).toHaveCount(0);
  return dialog;
}

for (const theme of ["obsidian", "tokyo-night", "catppuccin", "daylight"]) {
  test(`reviews interrupted Git work during an active turn and confirms saving it in ${theme}`, async ({ page, workspace, server, hasTouch }) => {
    const { sessionId, title } = workspace;
    const url = "**/api/sessions/" + sessionId + "/interrupted-git";
    const branch = "mh-recovered/" + sessionId + "/turn_retained";
    await page.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
    await page.route(url, route => route.fulfill({ json: [{
      turn_id: "turn_retained",
      recovery_branch: branch,
      base: "a".repeat(40),
      head: "b".repeat(40),
      member: "codex",
      index_changed: true,
      can_apply: false,
      commits: "bbbbbbb Keep the private change",
    }] }));
    let saves = 0;
    await page.route(url + "/turn_retained", async route => {
      expect(route.request().postDataJSON()).toBe("save_branch");
      saves += 1;
      await route.fulfill({ json: { branch } });
    });
    await openWorkspace(page, workspace, hasTouch);
    const gate = join(server.projectPath, "continue-test-turn");
    await sendChatMessage(page, `@codex [MOCK:PROGRESS text="Agent is working"] [MOCK:SLEEP ms="60000" until="${gate}"] [MOCK:REPLY text="Agent finished"]`, hasTouch);
    await expect(page.getByText("Agent is working", { exact: true })).toBeVisible();

    const dialog = await openRecovery(page, title, hasTouch);
    const save = dialog.getByRole("button", { name: "Save as branch" });
    await expect(dialog.getByText("Waiting for @codex to finish.")).toBeVisible();
    await expect(save).toBeDisabled();
    await expect(dialog.getByRole("button", { name: "Discard" })).toBeDisabled();
    await dialog.getByRole("button", { name: "View commits" }).click();
    await expect(dialog.getByText("bbbbbbb Keep the private change")).toBeVisible();
    await expect(dialog.getByRole("button", { name: "Apply to session" })).toHaveCount(0);

    const scan = async (label: string) => {
      const result = await new AxeBuilder({ page })
        .include(`dialog[aria-label="${label}"]`)
        .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
        .analyze();
      expect(result.violations.map(({ id, nodes }) => ({ id, targets: nodes.map(node => node.target) }))).toEqual([]);
    };
    await scan("Interrupted Git work");

    await writeFile(gate, "");
    await expect(save).toBeEnabled();
    await save.click();
    const confirm = page.getByRole("dialog", { name: "Save interrupted Git work as a branch?" });
    await expect(confirm).toContainText(branch);
    await scan("Save interrupted Git work as a branch?");
    await confirm.getByRole("button", { name: "Cancel" }).click();
    expect(saves).toBe(0);
    await save.click();
    await confirm.getByRole("button", { name: "Save as branch" }).click();
    await expect(page.getByText("Saved as " + branch + ".")).toBeVisible();
    expect(saves).toBe(1);
  });
}


for (const initialError of [false, true]) {
  test(`updates recovery inventory when a turn ends after an ${initialError ? "error" : "empty result"}`, async ({ page, workspace, server, hasTouch }) => {
    const url = "**/api/sessions/" + workspace.sessionId + "/interrupted-git";
    let busy = true;
    await page.route(url, route => busy && initialError
      ? route.fulfill({ status: 409, json: { error: "Workspace is temporarily busy." } })
      : route.fulfill({ json: [] }));
    await openWorkspace(page, workspace, hasTouch);
    const gate = join(server.projectPath, "finish-inventory-test");
    await sendChatMessage(page, `@codex [MOCK:PROGRESS text="Agent is working"] [MOCK:SLEEP ms="60000" until="${gate}"]`, hasTouch);
    await expect(page.getByText("Agent is working", { exact: true })).toBeVisible();

    const dialog = await openRecovery(page, workspace.title, hasTouch);
    const empty = dialog.getByText("No interrupted Git work in this chat.");
    const error = dialog.getByRole("alert");
    await expect(initialError ? error : empty).toBeVisible();
    await expect(dialog.getByText("Waiting for @codex to finish.")).toHaveCount(0);

    busy = false;
    const refreshed = page.waitForResponse(response => response.url().endsWith("/interrupted-git") && response.ok());
    await writeFile(gate, "");
    await refreshed;
    await expect(empty).toBeVisible();
    await expect(error).toHaveCount(0);
  });
}
