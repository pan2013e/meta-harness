import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect as baseExpect, type APIRequestContext } from "@playwright/test";
import { clickWorkspaceAction, fixtureGit, openWorkspace, sendChatMessage, test } from "./fixtures";
import type { SavedVersion } from "../src/types/api";

// Git on Windows runners checks files out with CRLF line endings.
const readText = (path: string) => readFileSync(path, "utf8").replace(/\r\n/g, "\n");
// Each test runs several integrations and reversals; slow macOS runners exceed 30 s.
test.describe.configure({ timeout: 90_000 });
// Checks and integrations can take longer than 5 s on Windows and macOS runners.
const expect = baseExpect.configure({ timeout: 30_000 });

async function trackedSave(request: APIRequestContext, id: string, name: string, content: string) {
  const path = `/api/sessions/${id}/files/${name}`;
  const opened = await request.get(`${path}?edit=true`);
  await expect(opened).toBeOK();
  const { etag } = await opened.json();
  const saved = await request.put(path, { data: { content, expected_etag: etag } });
  await expect(saved).toBeOK();
  const { commit } = await saved.json();
  expect(commit).toMatch(/^[0-9a-f]{40,64}$/);
  return String(commit);
}

async function versionList(request: APIRequestContext, id: string) {
  const response = await request.get(`/api/sessions/${id}/versions`);
  await expect(response).toBeOK();
  const { versions }: { versions: SavedVersion[] } = await response.json();
  return versions;
}

test("previews a tracked edit, reverses it without losing a later integration, and undoes the reversal", async ({
  page, request, workspace, server, hasTouch,
}) => {
  const id = workspace.sessionId;
  const checks = await request.patch(`/api/sessions/${id}`, { data: { check_command_override: "exit 0" } });
  await expect(checks).toBeOK();
  const primaryHead = fixtureGit(server.projectPath, "rev-parse", "HEAD").trim();
  const original = readText(join(server.projectPath, "README.md"));
  const first = await trackedSave(request, id, "README.md", "Sidebar redesign\n");
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '@codex [MOCK:WRITE path="login.ts" content="independent login fix"]', hasTouch);
  await expect.poll(async () => (await versionList(request, id)).some((entry) => entry.task?.includes("login.ts"))).toBe(true);
  const snapshot = async () => (await (await request.get(`/api/sessions/${id}?view=chat`)).json()).session;
  await expect.poll(async () => (await snapshot()).last_check_status?.status).toBe("passed");
  const checkout: string = (await snapshot()).integration_wt_path;

  await clickWorkspaceAction(page, "Saved versions", hasTouch);
  const history = page.getByRole("dialog", { name: "Saved versions" });
  await history.getByRole("button", { name: new RegExp(first.slice(0, 12)) }).click();
  await history.getByRole("button", { name: "Name version", exact: true }).click();
  await history.getByRole("textbox", { name: "Version name" }).fill("Sidebar redesign");
  await history.getByRole("button", { name: "Save name" }).click();
  await expect(history.getByRole("button", { name: /Sidebar redesign/ })).toBeVisible();
  await history.getByRole("button", { name: "Undo this change" }).click();
  const preview = page.getByRole("dialog", { name: "Preview reversal" });
  await expect(preview.getByRole("button", { name: /README.md/ })).toBeVisible();
  await expect(preview.getByText("Sidebar redesign").last()).toBeVisible();
  expect(readText(join(checkout, "README.md"))).toBe("Sidebar redesign\n");
  await preview.getByRole("button", { name: "Confirm reversal" }).click();
  await expect(history.getByRole("button", { name: "Undo reversal" })).toBeVisible();
  expect(readText(join(checkout, "README.md"))).toBe(original);
  expect(readText(join(checkout, "login.ts"))).toBe("independent login fix");

  const reversal = fixtureGit(checkout, "rev-parse", "HEAD").trim();
  await expect.poll(async () => {
    const check = (await snapshot()).last_check_status;
    return [check?.status, check?.commit_sha];
  }).toEqual(["passed", reversal]);
  // The check result can arrive before the broker releases the member checkout.
  const undoReversal = `/api/sessions/${id}/versions/${reversal}/undo`;
  await expect.poll(async () => (await request.get(undoReversal)).status()).toBe(200);
  await history.getByRole("button", { name: "Undo reversal" }).click();
  await preview.getByRole("button", { name: "Confirm reversal" }).click();
  await expect(history).toBeVisible();
  expect(readText(join(checkout, "README.md"))).toBe("Sidebar redesign\n");
  expect(fixtureGit(server.projectPath, "rev-parse", "HEAD").trim()).toBe(primaryHead);
  expect(readText(join(server.projectPath, "README.md"))).toBe(original);

  await history.getByRole("button", { name: /Sidebar redesign/ }).click();
  const created = page.waitForResponse((response) => response.url().endsWith(`/versions/${first}/copy`));
  await history.getByRole("button", { name: "Try this version" }).click();
  const response = await created;
  expect(response.ok()).toBe(true);
  const { session: copy } = await response.json();
  await expect(page.getByRole("navigation", { name: "Open tabs" })
    .getByRole("button", { name: copy.title, exact: true })).toBeVisible();
  await expect(page.getByText(/Started from Sidebar redesign/)).toBeVisible();
  expect(fixtureGit(copy.integration_wt_path, "rev-parse", "HEAD").trim()).toBe(first);
  expect(existsSync(join(copy.integration_wt_path, "login.ts"))).toBe(false);
});

test("rejects stale and overlapping reversals and preserves a named Quick Session copy", async ({ request }) => {
  const created = await request.post("/api/sessions", { data: { title: "Quick source", orchestrator_member: "codex" } });
  await expect(created).toBeOK();
  const { session: { id, integration_wt_path: checkout } } = await created.json();
  writeFileSync(join(checkout, "Example.txt"), "First version\n");
  fixtureGit(checkout, "add", "Example.txt");
  fixtureGit(checkout, "commit", "-m", "Add example");
  const first = fixtureGit(checkout, "rev-parse", "HEAD").trim();
  const undo = `/api/sessions/${id}/versions/${first}/undo`;
  const preview = await request.get(undo);
  await expect(preview).toBeOK();
  const { expected_head } = await preview.json();
  expect(expected_head).toBe(first);

  await trackedSave(request, id, "Example.txt", "Later overlapping change\n");
  const stale = await request.post(undo, { data: { expected_head } });
  expect(stale.status()).toBe(409);
  expect(await stale.text()).toContain("Open a new undo preview");
  const overlap = await request.get(undo);
  expect(overlap.status()).toBe(409);
  expect(await overlap.text()).toContain("A later change touched the same files");
  expect(readText(join(checkout, "Example.txt"))).toBe("Later overlapping change\n");

  await expect(await request.put(`/api/sessions/${id}/versions/${first}/name`, { data: { name: "Known good" } })).toBeOK();
  await expect(await request.patch(`/api/sessions/${id}`, { data: { archived: true } })).toBeOK();
  expect((await versionList(request, id)).find((entry) => entry.sha === first)?.name).toBe("Known good");
  const copied = await request.post(`/api/sessions/${id}/versions/${first}/copy`);
  await expect(copied).toBeOK();
  const { session: copy } = await copied.json();
  await expect(await request.delete(`/api/sessions/${id}`)).toBeOK();
  expect(existsSync(checkout)).toBe(false);
  expect(fixtureGit(copy.integration_wt_path, "rev-parse", "HEAD").trim()).toBe(first);
  expect(readText(join(copy.integration_wt_path, "Example.txt"))).toBe("First version\n");
  const fresh = await (await request.get(`/api/sessions/${copy.id}?view=chat`)).json();
  expect(fresh.messages).toHaveLength(1);
  expect(fresh.messages[0].metadata).toMatchObject({ historical_source_session: id, historical_revision: first });
  expect(fresh.members.every((member: { acp_session_id?: string }) => !member.acp_session_id)).toBe(true);
});

test("can reverse a fast-forwarded change without editing the promoted checkout", async ({ request, workspace, server }) => {
  const id = workspace.sessionId;
  await expect(await request.patch(`/api/sessions/${id}`, { data: { check_command_override: "exit 0" } })).toBeOK();
  const original = readText(join(server.projectPath, "README.md"));
  const commit = await trackedSave(request, id, "README.md", "Promoted contents\n");
  const getSession = async () => (await (await request.get(`/api/sessions/${id}?view=chat`)).json()).session;
  await expect.poll(async () => (await getSession()).last_check_status?.status).toBe("passed");
  const promoted = await request.post(`/api/sessions/${id}/promote`, { data: { mode: "merge" } });
  await expect(promoted).toBeOK();
  const promotedHead = fixtureGit(server.projectPath, "rev-parse", "HEAD").trim();
  expect(promotedHead).toBe(commit);
  await expect(await request.patch(`/api/sessions/${id}`, { data: { check_command_override: "exit 1" } })).toBeOK();

  const undo = `/api/sessions/${id}/versions/${commit}/undo`;
  const preview = await request.get(undo);
  await expect(preview).toBeOK();
  const { expected_head } = await preview.json();
  const applied = await request.post(undo, { data: { expected_head } });
  await expect(applied).toBeOK();
  const { commit: reversal } = await applied.json();
  await expect.poll(async () => {
    const check = (await getSession()).last_check_status;
    return [check?.status, check?.commit_sha];
  }).toEqual(["failed", reversal]);
  const { integration_wt_path: checkout } = await getSession();
  expect(readText(join(checkout, "README.md"))).toBe(original);
  expect(readText(join(server.projectPath, "README.md"))).toBe("Promoted contents\n");
  expect(fixtureGit(server.projectPath, "rev-parse", "HEAD").trim()).toBe(promotedHead);
  expect((await versionList(request, id)).find((entry) => entry.sha === reversal)?.can_undo).toBe(true);
});

test("reverses all commits in one fast-forward and preserves the actual preceding checkout", async ({
  page, request, workspace, hasTouch,
}) => {
  const id = workspace.sessionId;
  const route = `/api/sessions/${id}`;
  await expect(await request.patch(route, {
    data: { permission_policy: "full_access", check_command_override: "exit 0" },
  })).toBeOK();
  const snapshot = async () => (await (await request.get(`${route}?view=chat`)).json()).session;
  const checkout: string = (await snapshot()).integration_wt_path;
  writeFileSync(join(checkout, "manual.txt"), "Earlier independent manual work\n");
  fixtureGit(checkout, "add", "--", "manual.txt");
  fixtureGit(checkout, "commit", "-m", "Keep manual notes");
  const before = fixtureGit(checkout, "rev-parse", "HEAD").trim();

  const git = "git -c user.name=Fixture -c user.email=fixture@local";
  const command = [
    "echo sidebar>sidebar.txt",
    "git add -- sidebar.txt",
    `${git} commit -m sidebar-change`,
    "echo navigation>navigation.txt",
    "git add -- navigation.txt",
    `${git} commit -m navigation-change`,
  ].join(" && ");
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, `@codex Update the sidebar in two commits. [MOCK:SH cmd="${command}"]`, hasTouch);
  await expect.poll(async () => {
    const check = (await snapshot()).last_check_status;
    return check?.status;
  }).toBe("passed");

  const task = (await versionList(request, id)).find((entry) => entry.task?.includes("Update the sidebar in two commits"));
  expect(task?.current).toBe(true);
  const revision = task!.sha;
  expect(fixtureGit(checkout, "rev-parse", `${revision}~2`).trim()).toBe(before);
  expect(fixtureGit(checkout, "rev-list", "--parents", "-n", "1", revision).trim().split(" ")).toHaveLength(2);
  const intermediate = fixtureGit(checkout, "rev-parse", `${revision}^1`).trim();
  expect((await versionList(request, id)).some((entry) => entry.sha === intermediate)).toBe(false);
  const independent = await trackedSave(request, id, "README.md", "Later independent login notes\n");
  await expect.poll(async () => {
    const check = (await snapshot()).last_check_status;
    return [check?.status, check?.commit_sha];
  }).toEqual(["passed", independent]);

  await clickWorkspaceAction(page, "Saved versions", hasTouch);
  const history = page.getByRole("dialog", { name: "Saved versions" });
  await expect(history.getByRole("button", { name: /Current/ })).toContainText(independent.slice(0, 12));
  await history.getByRole("button", { name: new RegExp(revision.slice(0, 12)) }).click();
  await history.getByRole("button", { name: "Undo this change" }).click();
  const preview = page.getByRole("dialog", { name: "Preview reversal" });
  await expect(preview.getByRole("button", { name: /sidebar.txt/ })).toBeVisible();
  await expect(preview.getByRole("button", { name: /navigation.txt/ })).toBeVisible();
  await expect(preview.getByRole("button", { name: /manual.txt|README.md/ })).toHaveCount(0);
  await preview.getByRole("button", { name: "Confirm reversal" }).click();
  await expect(history.getByRole("button", { name: "Undo reversal" })).toBeVisible();
  expect(existsSync(join(checkout, "sidebar.txt"))).toBe(false);
  expect(existsSync(join(checkout, "navigation.txt"))).toBe(false);
  expect(readText(join(checkout, "manual.txt"))).toBe("Earlier independent manual work\n");
  expect(readText(join(checkout, "README.md"))).toBe("Later independent login notes\n");
});
