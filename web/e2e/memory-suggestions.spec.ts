import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

test("reviews and accepts an agent's suggested fact", async ({ page, request, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const args = JSON.stringify({ category: "convention", summary: "Run fixture checks before promotion" });
  const response = await request.post(`/api/sessions/${workspace.sessionId}/messages`, { data: {
    content: `@codex [MOCK:MCP tool="memory_record_fact" args=${args}]`,
  } });
  await expect(response).toBeOK();
  const detail = await request.get(`/api/sessions/${workspace.sessionId}?view=chat`);
  await expect(detail).toBeOK();
  const { session }: { session: { project_id: string } } = await detail.json();
  await expect.poll(async () => {
    const response = await request.get(`/api/projects/${session.project_id}/memory/suggestions`);
    return response.ok() ? (await response.json()).length : 0;
  }, { timeout: 15_000 }).toBe(1);
  await clickWorkspaceAction(page, "Memory", hasTouch);
  const dialog = page.getByRole("dialog", { name: "Project Memory" });
  await dialog.getByRole("button", { name: "Suggested (1)" }).click();
  await expect(dialog.getByText("Run fixture checks before promotion")).toBeVisible();
  await dialog.getByRole("button", { name: "Edit", exact: true }).click();
  await dialog.getByRole("textbox", { name: "Edit suggested fact" }).fill("Run the project checks before promotion");
  await dialog.getByRole("button", { name: "Accept edit" }).click();
  await expect(dialog.getByText("No suggested facts")).toBeVisible();
  await dialog.getByRole("button", { name: "Facts", exact: true }).click();
  await expect(dialog.getByText("Run the project checks before promotion")).toBeVisible();
});
