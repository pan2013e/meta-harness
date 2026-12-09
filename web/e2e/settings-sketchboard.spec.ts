import { expect, type Locator } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

async function visibleBounds(control: Locator) {
  await expect(control).toBeVisible();
  const bounds = await control.boundingBox();
  expect(bounds).not.toBeNull();
  return bounds!;
}

test("keeps mobile Settings section buttons from overlapping", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  if (!hasTouch) await page.setViewportSize({ width: 390, height: 844 });
  await clickWorkspaceAction(page, "Settings", hasTouch);
  const nav = page.getByRole("navigation", { name: "Settings sections" });
  await expect(nav).toBeVisible();
  const buttons = nav.getByRole("button");
  expect(await buttons.count()).toBeGreaterThan(2);

  let bottom = -Infinity;
  for (const button of await buttons.all()) {
    const { y, height } = await visibleBounds(button);
    expect(y).toBeGreaterThanOrEqual(bottom - 1);
    expect(height).toBeGreaterThanOrEqual(44);
    bottom = y + height;
  }
  await nav.getByRole("button", { name: "Appearance", exact: true }).click();
  await expect(nav).toBeHidden();
  await page.getByRole("button", { name: "Back to Settings sections" }).click();
  await expect(nav).toBeVisible();
});

test("opts in to a Sketchboard plan, previews the group, and runs it", async ({
  page, request, workspace, hasTouch,
}) => {
  test.setTimeout(60_000);
  const sessionDetail = await request.get(`/api/sessions/${workspace.sessionId}?view=chat`);
  await expect(sessionDetail).toBeOK();
  const { session }: { session: { project_id: string } } = await sessionDetail.json();
  const boards = await request.get(`/api/projects/${session.project_id}/whiteboards`);
  await expect(boards).toBeOK();
  const { whiteboards }: { whiteboards: { id: string; revision: number }[] } = await boards.json();
  const board = whiteboards[0];
  await expect(await request.post(`/api/whiteboards/${board.id}/mutate`, {
    data: {
      expected_revision: board.revision,
      ops: [
        { op: "add_node", id: "phase", kind: "group", title: "Review phase" },
        {
          op: "add_node", id: "task", kind: "note", group_id: "phase", title: "Write the review",
          body: "[MOCK:WRITE path=review.txt content=ready]", assignee: "codex",
        },
      ],
    },
  })).toBeOK();

  await openWorkspace(page, workspace, hasTouch);
  await clickWorkspaceAction(page, "Sketchboard", hasTouch);
  await expect(page.getByRole("region", { name: /Sketchboard canvas/i })).toBeVisible();
  const preview = page.getByRole("button", { name: "Run as plan", exact: true });
  await expect(preview).toHaveCount(0);
  await page.getByRole("button", { name: "Return to chat" }).click();

  if (hasTouch) {
    await clickWorkspaceAction(page, "Settings", hasTouch);
  } else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Experimental", exact: true }).click();
  const toggle = settings.getByRole("switch", { name: "Run Sketchboard cards as a plan" });
  await expect(toggle).not.toBeChecked();
  await toggle.check();
  await settings.getByRole("button", { name: "Close settings" }).click();

  await clickWorkspaceAction(page, "Sketchboard", hasTouch);
  if (hasTouch) {
    await page.getByRole("button", { name: "More Sketchboard actions" }).click();
    await page.getByRole("menuitem", { name: "Run as plan" }).click();
  } else {
    await preview.click();
  }
  const dialog = page.getByRole("dialog", { name: "Sketchboard plan preview" });
  await expect(dialog.getByRole("heading", { name: "Plan preview" })).toHaveCSS("font-size", "18px");
  const { x, width } = await visibleBounds(dialog);
  const viewport = page.viewportSize()!;
  if (hasTouch) {
    expect(Math.abs(x + width / 2 - viewport.width / 2)).toBeLessThan(2);
    expect(x).toBeLessThanOrEqual(2);
  } else {
    expect(Math.abs(viewport.width - x - width - 16)).toBeLessThan(3);
  }
  await expect(dialog.getByRole("combobox", { name: "Group" })).toHaveText("Review phase");
  const assignee = dialog.getByRole("combobox", { name: "Assignee for Write the review" });
  const run = dialog.getByRole("button", { name: "Run 1 task" });
  const controlRadius = await assignee.evaluate(element => getComputedStyle(element).borderTopLeftRadius);
  await expect(run).toHaveCSS("border-top-left-radius", controlRadius);
  await assignee.click();
  await page.getByRole("option", { name: "@codex", exact: true }).click();
  await run.click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText("Plan completed", { exact: true })).toBeVisible({ timeout: 30_000 });
  await page.getByRole("button", { name: "View", exact: true }).click();
  await expect(page.getByRole("listitem").filter({ hasText: "Write the review" })).toContainText("done");
});
