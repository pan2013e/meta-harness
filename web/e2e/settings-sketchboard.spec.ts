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
  await page.getByRole("button", { name: "Toggle sidebar" }).click();
  await page.getByRole("button", { name: "Usage and settings" }).click();
  await page.getByRole("dialog", { name: "Usage and settings menu" }).getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  const frame = await visibleBounds(settings);
  expect(frame.y).toBeLessThanOrEqual(1);
  expect(frame.height).toBeGreaterThanOrEqual(page.viewportSize()!.height - 1);
  await expect(page.locator(".workspace-sidebar")).toHaveCount(0);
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
  const fontSample = settings.locator("pre[tabindex='0']");
  await expect(fontSample).toHaveAccessibleName(/.+/);
  await fontSample.focus();
  await expect(fontSample).toBeFocused();
  await page.getByRole("button", { name: "Back to Settings sections" }).click();
  await expect(nav).toBeVisible();
});

test("keeps Sketchboard titles and arrows attached at overview zoom", async ({ page, request, workspace, hasTouch }) => {
  const { session }: { session: { project_id: string } } = await (await request.get(`/api/sessions/${workspace.sessionId}?view=chat`)).json();
  const { whiteboards: [board] }: { whiteboards: { id: string; revision: number }[] } = await (
    await request.get(`/api/projects/${session.project_id}/whiteboards`)
  ).json();
  const title = "Validate each release artifact before publishing";
  await expect(await request.post(`/api/whiteboards/${board.id}/mutate`, { data: {
    expected_revision: board.revision,
    ops: [
      { op: "add_node", id: "release", kind: "checklist", title, status: "agreed", x: 0, y: 0, w: 340, h: 340,
        checklist: [{ id: "checks", text: "Run the browser suite", done: true }] },
      { op: "add_node", id: "notes", kind: "note", title: "Publish installation notes", x: 75, y: 450, w: 320, h: 270 },
      { op: "add_edge", id: "connection", from_node_id: "release", to_node_id: "notes", direction: "directed", label: "Ready to publish" },
    ],
  } })).toBeOK();
  await openWorkspace(page, workspace, hasTouch);
  await clickWorkspaceAction(page, "Sketchboard 2", hasTouch);
  const canvas = page.getByRole("region", { name: /Sketchboard canvas/ });
  const card = canvas.locator('[data-wb-node-id="release"]');
  const note = canvas.locator('[data-wb-node-id="notes"]');
  const zoomOut = page.getByRole("button", { name: "Zoom out" });
  for (let i = 0; i < 8; i++) await zoomOut.click();
  await expect(card).toHaveAttribute("data-wb-overview", "true");
  const resizeHandle = card.locator("[data-wb-resize-handle]");
  await expect(resizeHandle).toHaveCount(0);
  await expect(card.getByRole("heading", { name: title })).toHaveCSS("-webkit-line-clamp", "1");
  await expect(card.getByText("Agreed", { exact: true })).toBeVisible();
  await expect(card.getByRole("progressbar", { name: "Checklist progress" })).toHaveJSProperty("value", 1);
  const label = canvas.getByRole("button", { name: "Ready to publish" });
  await expect(label).toHaveCSS("opacity", "0");
  await label.focus();
  await expect(label).toHaveCSS("opacity", "1");

  const arrow = canvas.locator('g[data-wb-edge-id="connection"] path').first();
  const { start, end } = await arrow.evaluate((path: SVGPathElement) => {
    const transform = path.getScreenCTM()!;
    return {
      start: path.getPointAtLength(0).matrixTransform(transform).y,
      end: path.getPointAtLength(path.getTotalLength()).matrixTransform(transform).y,
    };
  });
  const source = await visibleBounds(card);
  const target = await visibleBounds(note);
  expect(Math.abs(source.width / source.height - 1)).toBeLessThan(0.01);
  expect(Math.abs(target.width / target.height - 320 / 270)).toBeLessThan(0.01);
  expect(Math.abs(start - (source.y + source.height))).toBeLessThan(1);
  expect(Math.abs(end - target.y)).toBeLessThan(1);

  const zoomIn = page.getByRole("button", { name: "Zoom in" });
  for (let i = 0; i < 10 && await card.getAttribute("data-wb-overview"); i++) await zoomIn.click();
  await expect(card).not.toHaveAttribute("data-wb-overview", "true");
  await expect(resizeHandle).toHaveCount(1);
  for (const name of ["Add checklist item", "Add note"]) {
    const control = await visibleBounds(card.getByRole("button", { name, exact: true }));
    const minimum = hasTouch ? 44 : 24;
    expect(control.width).toBeGreaterThanOrEqual(minimum - 0.5);
    expect(control.height).toBeGreaterThanOrEqual(minimum - 0.5);
  }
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
  await clickWorkspaceAction(page, /^Sketchboard 2$/, hasTouch);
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

  await clickWorkspaceAction(page, /^Sketchboard 2$/, hasTouch);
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
