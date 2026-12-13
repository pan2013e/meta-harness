import { expect, type Page } from "@playwright/test";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { clickWorkspaceAction, openWorkspace, sendChatMessage, test } from "./fixtures";

async function chooseTaskMode(page: Page, name: string) {
  await page.getByRole("combobox", { name: "Task mode" }).click();
  await page.getByRole("option", { name, exact: true }).click();
}

async function openWorkflowPreview(page: Page) {
  await page.getByRole("button", { name: "More composer actions" }).click();
  await page.getByRole("menuitem", { name: "Workflow", exact: true }).click();
}

test("Ask keeps a handed-off request read only and Remember this saves editable guidance", async ({ page, request, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await chooseTaskMode(page, "Ask · Read only");
  const mode = page.getByRole("combobox", { name: "Task mode" });
  await expect(mode).toHaveText("Ask · Read only");
  if (hasTouch) {
    const modeBox = await mode.boundingBox();
    const sendBox = await page.getByRole("button", { name: "Send", exact: true }).boundingBox();
    expect(modeBox).not.toBeNull();
    expect(sendBox).not.toBeNull();
    expect(Math.abs(modeBox!.y - sendBox!.y)).toBeLessThanOrEqual(4);
  }
  const handoff = JSON.stringify({
    to: ["claude"],
    content: '[MOCK:WRITE path="blocked.txt" content="should never write"] [MOCK:REPLY text="Read-only inspection finished."]',
  }).replaceAll("[MOCK:", "\\u005bMOCK:");
  await sendChatMessage(page, `@codex [MOCK:MCP tool="chat_send_message" args=${handoff}]`, hasTouch);
  await expect(page.getByText("Read-only inspection finished.", { exact: true })).toBeVisible();
  const snapshot = await (await request.get(`/api/sessions/${workspace.sessionId}?view=chat`)).json();
  const peer = snapshot.messages.find((message: { sender_id: string; content: string }) =>
    message.sender_id === "claude" && message.content === "Read-only inspection finished.");
  expect(peer.metadata.resume_access.read_only).toBe(true);
  expect(peer.metadata.task_mode).toBe("ask");
  expect(existsSync(join(snapshot.session.integration_wt_path, "blocked.txt"))).toBe(false);

  await expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0);
  const options = page.getByRole("article", { name: "Message from @claude" }).getByRole("button", { name: "Message options" });
  await options.scrollIntoViewIfNeeded();
  await options.click();
  await page.getByRole("menuitem", { name: "Remember this" }).click();
  const remember = page.getByRole("dialog", { name: "Task guidance" });
  await expect(remember.getByRole("textbox", { name: "Guidance" })).toHaveValue("Read-only inspection finished.");
  await remember.getByRole("textbox", { name: "Topic" }).fill("Verification");
  await remember.getByRole("textbox", { name: "Guidance" }).fill("Record the check result.");
  await remember.getByRole("button", { name: "Save guidance" }).click();
  await expect(remember.getByText("Record the check result.", { exact: true })).toBeVisible();
  await expect(remember.getByText("Project · Applies", { exact: true })).toBeVisible();
  await remember.getByRole("button", { name: "Add guidance" }).click();
  await remember.getByRole("combobox", { name: "Scope" }).click();
  await page.getByRole("option", { name: "This chat" }).click();
  await remember.getByRole("textbox", { name: "Topic" }).fill("Verification");
  await remember.getByRole("textbox", { name: "Guidance" }).fill("Use this chat's check format.");
  await remember.getByRole("button", { name: "Save guidance" }).click();
  await expect(remember.getByText("Project · Chat advice takes precedence", { exact: true })).toBeVisible();
  await expect(remember.getByText("Chat · Applies", { exact: true })).toBeVisible();
  await remember.getByRole("button", { name: "Close", exact: true }).click();

  await chooseTaskMode(page, "Build");
  await sendChatMessage(page, '@codex [MOCK:PROGRESS text="Ready for permission change"] [MOCK:SLEEP ms="30000"]', hasTouch);
  await expect(page.getByText("Ready for permission change", { exact: true })).toBeVisible();
  const loaded = await (await request.get(`/api/sessions/${workspace.sessionId}/messages`)).json();
  const current = loaded.messages.findLast((message: { sender_kind: string }) => message.sender_kind === "user");
  expect(current.metadata.task_guidance).toEqual([expect.objectContaining({
    scope: "chat", topic: "Verification", text: "Use this chat's check format.",
  })]);
  await expect(await request.patch(`/api/sessions/${workspace.sessionId}/members/codex/config`, {
    data: { read_only: true },
  })).toBeOK();
  await expect(page.getByText("Turn cancelled", { exact: true })).toBeVisible();

});

test("runs an editable workflow with a separate reviewer and a revision-bound check", async ({ page, request, workspace, hasTouch }) => {
  test.setTimeout(90_000);
  await expect(await request.patch(`/api/sessions/${workspace.sessionId}`, { data: { check_command_override: "exit 0" } })).toBeOK();
  await openWorkspace(page, workspace, hasTouch);
  await openWorkflowPreview(page);
  const preview = page.getByRole("dialog", { name: "Workflow preview" });
  await preview.getByRole("textbox", { name: "Task", exact: true }).fill("Document the migration check.");
  await preview.getByRole("textbox", { name: "Implement instructions" }).fill('[MOCK:WRITE path="migration-note.txt" content="ready"]');
  await preview.getByRole("textbox", { name: "Review instructions" }).fill('[MOCK:REPLY text="**Verdict: APPROVE**"]');
  await preview.getByRole("textbox", { name: "Check command" }).fill("exit 0");
  await preview.getByRole("combobox", { name: "Review assignee" }).click();
  await preview.getByRole("option", { name: "Unassigned · wait for a member" }).click();
  await preview.getByRole("button", { name: "Run workflow" }).click();
  const progress = page.getByRole("region", { name: "Workflow progress" });
  await progress.getByText("Implement → Review → Test", { exact: true }).click();
  await expect(progress.getByText(/The assignee is unavailable/)).toBeVisible({ timeout: 20_000 });
  const waiting = await (await request.get(`/api/sessions/${workspace.sessionId}/sketchboard-plan`)).json();
  const replacement = waiting.tasks[0].assignee === "codex" ? "@claude" : "@codex";
  await progress.getByRole("combobox", { name: "Replacement member" }).click();
  await page.getByRole("option", { name: replacement, exact: true }).click();
  await progress.getByRole("button", { name: "Assign", exact: true }).click();
  await progress.getByRole("button", { name: "Resume workflow" }).click();
  await expect(progress.getByText("3 of 3 settled")).toBeVisible({ timeout: 20_000 });

  const readPromotion = async () => (await (await request.get(`/api/sessions/${workspace.sessionId}/workflow-promotion`)).json()) as { issues: string[] };
  const plan = await (await request.get(`/api/sessions/${workspace.sessionId}/sketchboard-plan`)).json();
  expect(plan.tasks[0].assignee).not.toEqual(plan.tasks[1].assignee);
  expect(plan.workflow.reviewed_head).toEqual(plan.workflow.checked_head);
  expect(plan.tasks[2].outcome).toContain("Reused a passing check");
  expect(plan.workflow.reviewed_head).toMatch(/^[0-9a-f]{40,64}$/);
  expect((await readPromotion()).issues).toEqual([]);

  await sendChatMessage(page, '@codex [MOCK:WRITE path="late.txt" content="late edit"]', hasTouch);
  await expect.poll(async () => (await readPromotion()).issues, { timeout: 30_000 })
    .toContain("The current integration revision needs an approved review.");
  const blocked = await request.post(`/api/sessions/${workspace.sessionId}/promote`, { data: { mode: "merge" } });
  expect(blocked.status()).toBe(409);
  expect(await blocked.text()).toContain("unfinished workflow steps");
  await clickWorkspaceAction(page, "Review & Promote", hasTouch);
  await expect(page.getByText("Unfinished workflow steps", { exact: true })).toBeVisible();
  await expect(page.getByRole("checkbox", { name: "Promote independently of this workflow" })).not.toBeChecked();
});

test("requested changes pause the check and Fix starts a distinct review attempt", async ({ page, request, workspace, hasTouch }) => {
  // Allow both workflow attempts their polling window as well as fixture setup.
  test.setTimeout(90_000);
  await openWorkspace(page, workspace, hasTouch);
  await expect(await request.post(`/api/sessions/${workspace.sessionId}/workflow`, {
    data: {
      template: "implement_review_test", task: "Add a fixture note.", check_command: "exit 0",
      steps: [
        { role: "implement", instruction: '[MOCK:WRITE path="fixture.txt" content="draft"]', assignee: "codex" },
        { role: "review", instruction: '[MOCK:REPLY text="Verdict: REQUEST_CHANGES"]', assignee: "claude" },
        { role: "test", instruction: "", assignee: null },
      ],
    },
  })).toBeOK();
  const latest = async () => (await (await request.get(`/api/sessions/${workspace.sessionId}/sketchboard-plan`)).json());
  // Two agent turns and an integration run first; slow WebKit runners need more than 5 s.
  await expect.poll(async () => (await latest())?.workflow.requested_fixes, { timeout: 30_000 })
    .toContain("REQUEST_CHANGES");
  const first = await latest();
  expect(first.tasks[2].status).toBe("blocked");
  expect(first.workflow.checked_head).toBeNull();
  const progress = page.getByRole("region", { name: "Workflow progress" });
  await progress.getByText("Implement → Review → Test", { exact: true }).click();
  await progress.getByRole("button", { name: "Fix and re-review" }).click();
  await expect.poll(async () => {
    const current = await latest();
    return current?.status === "paused" && current.workflow.requested_fixes?.includes("REQUEST_CHANGES")
      && !!current.tasks[1].turn_id && current.tasks[1].turn_id !== first.tasks[1].turn_id;
  }, { timeout: 30_000 }).toBe(true);
  expect((await latest()).workflow.checked_head).toBeNull();
});

test("Investigate and Explain run in read-only mode and keep their dependency", async ({ page, request, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await openWorkflowPreview(page);
  const preview = page.getByRole("dialog", { name: "Workflow preview" });
  await preview.getByRole("combobox", { name: "Workflow template" }).click();
  await page.getByRole("option", { name: "Investigate → Explain", exact: true }).click();
  await expect(preview.getByText("After Investigate · Read only")).toBeVisible();
  await preview.getByRole("textbox", { name: "Task", exact: true }).fill("Explain the fixture.");
  await preview.getByRole("button", { name: "Run workflow" }).click();
  const progress = page.getByRole("region", { name: "Workflow progress" });
  await expect(progress.getByText("2 of 2 settled")).toBeVisible({ timeout: 20_000 });
  const response = await (await request.get(`/api/sessions/${workspace.sessionId}/messages`)).json();
  const replies = response.messages.filter((message: { metadata: Record<string, unknown> }) =>
    message.metadata.workflow_step === true && message.metadata.turn_complete === true);
  expect(replies).toHaveLength(2);
  expect(replies.every((message: { metadata: { task_mode: string; resume_access: { read_only: boolean } } }) =>
    message.metadata.task_mode === "ask" && message.metadata.resume_access.read_only)).toBe(true);
});

test("Plan can update the Sketchboard and its mode stays with its chat", async ({ page, request, workspace, hasTouch }) => {
  const { session }: { session: { project_id: string } } = await (
    await request.get(`/api/sessions/${workspace.sessionId}?view=chat`)
  ).json();
  const other = "Independent chat";
  await expect(await request.post(`/api/projects/${session.project_id}/sessions`, {
    data: { title: other, orchestrator_member: "codex" },
  })).toBeOK();
  const { whiteboards: [board] }: { whiteboards: { id: string; revision: number }[] } = await (
    await request.get(`/api/projects/${session.project_id}/whiteboards`)
  ).json();
  await openWorkspace(page, workspace, hasTouch);
  await chooseTaskMode(page, "Plan · Read only");
  const args = JSON.stringify({
    board_id: board.id,
    expected_revision: board.revision,
    ops: [{ op: "add_node", kind: "checklist", title: "Plan output", checklist: [{ text: "Review fixture" }] }],
  });
  await sendChatMessage(page, `@codex [MOCK:MCP tool="whiteboard_mutate" args=${args}]`, hasTouch);
  await expect.poll(async () => {
    const { whiteboard } = await (await request.get(`/api/whiteboards/${board.id}`)).json();
    return whiteboard.document.nodes.map((node: { title: string }) => node.title);
  }).toContain("Plan output");

  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).click();
  await page.getByRole("complementary", { name: "Workspace navigation" }).getByRole("button", { name: other, exact: true }).click();
  const mode = page.getByRole("combobox", { name: "Task mode" });
  await expect(mode).toHaveText("Build");
  await page.getByRole("navigation", { name: "Open tabs" }).getByRole("button", { name: workspace.title, exact: true }).click();
  await expect(mode).toHaveText("Plan · Read only");
});
