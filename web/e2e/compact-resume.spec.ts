import AxeBuilder from "@axe-core/playwright";
import { expect } from "@playwright/test";
import type { ChatSnapshot } from "../src/api/client";
import { openWorkspace, test } from "./fixtures";

for (const compact of [false, true]) {
  test(compact ? "compacts before starting the next turn on request" : "keeps normal send available with an expired cache",
    async ({ page, workspace, hasTouch }) => {
      await page.route(`**/api/sessions/${workspace.sessionId}?view=chat`, async route => {
        const response = await route.fetch();
        const snapshot: ChatSnapshot = await response.json();
        snapshot.context = {
          session_id: workspace.sessionId,
          members: [{
            handle: "codex", adapter_id: "codex", model: null, used_tokens: 343_000,
            context_window: 475_000, prompt_cache_resume: { last_prompt_at: Date.now() - 5_700_000, ttl_secs: 1800 },
            is_exact: true, system_and_persona_tokens: 0, memory_and_telemetry_tokens: 0,
            chat_history_tokens: 0, agent_and_tool_tokens: 0,
          }],
        };
        await route.fulfill({ response, json: snapshot });
      });
      await openWorkspace(page, workspace, hasTouch);
      const composer = page.getByRole("textbox", { name: "Message group chat" });
      await composer.fill('@codex [MOCK:REPLY text="Sent from the cache banner fixture"]');
      const banner = page.getByRole("region", { name: "Compact before resuming" });
      await expect(banner).toBeVisible();
      const audit = await new AxeBuilder({ page }).include('[aria-label="Compact before resuming"]')
        .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"]).analyze();
      expect(audit.violations.map(item => item.id)).toEqual([]);
      const sent = page.waitForRequest(request => request.method() === "POST" && request.url().endsWith("/messages"));
      await page.getByRole("button", { name: compact ? "Compact and send" : "Send", exact: true }).click();
      const request = await sent;
      expect(request.postDataJSON().content.startsWith(compact ? "/compact @codex" : "@codex")).toBe(true);
      await expect(page.getByText("Sent from the cache banner fixture", { exact: true })).toBeVisible();
      await expect(banner).toHaveCount(0);
    });
}
