import { expect } from "@playwright/test";
import { openWorkspace, sendChatMessage, test } from "./fixtures";

test("Quiet folds peer coordination while a question remains actionable", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const args = JSON.stringify({ to: ["claude"], content: "Inspect the fixture independently" });
  await sendChatMessage(page, `@codex [MOCK:MCP tool="chat_send_message" args=${args}]`, hasTouch);
  const progress = page.getByRole("region", { name: "Request progress" });
  await expect(progress).toHaveCount(1);
  await expect(progress.getByText("2 agents")).toBeVisible();

  const toggleQuiet = async (enabled: boolean) => {
    if (hasTouch) {
      await page.getByRole("button", { name: "Workspace actions", exact: true }).click();
      await page.getByRole("button", { name: enabled ? "Quiet Off" : "Quiet On", exact: true }).click();
    } else {
      const quiet = page.getByRole("button", { name: "Quiet", exact: true });
      await expect(quiet).toHaveAttribute("aria-pressed", String(!enabled));
      await quiet.click();
    }
  };
  await toggleQuiet(true);
  const folded = page.getByRole("button", { name: /routine update/ });
  await expect(folded).toBeVisible();
  await progress.getByText("Parallel work", { exact: true }).click();
  await progress.getByRole("button", { name: "@codex hands off to @claude" }).click();
  await expect(folded).toHaveAttribute("aria-expanded", "true");
  await expect(page.getByText("Inspect the fixture independently", { exact: true })).toBeVisible();
  await folded.click();

  await sendChatMessage(page, "@codex [MOCK:ASK_USER]", hasTouch);
  await expect(page.getByText("Which strategy should I use?", { exact: true })).toBeVisible();
  await page.getByRole("combobox", { name: /strategy/i }).click();
  await page.getByRole("option", { name: "Balanced" }).click();
  await page.getByRole("button", { name: "Send answer" }).click();
  await expect(page.getByText(/Received user choice/)).toContainText("Balanced");

  await page.reload();
  await expect(page.getByRole("button", { name: /routine update/ })).toBeVisible();
  await toggleQuiet(false);
  await expect(page.getByText("Inspect the fixture independently", { exact: true })).toBeVisible();
});
