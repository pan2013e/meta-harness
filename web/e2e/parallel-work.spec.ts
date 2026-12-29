import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { expect } from "@playwright/test";
import { openWorkspace, sendChatMessage, test } from "./fixtures";

test("Quiet folds a single handoff by default and keeps an actionable question visible", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const args = JSON.stringify({ to: ["claude"], content: "Inspect the fixture independently" });
  await sendChatMessage(page, `@codex [MOCK:MCP tool="chat_send_message" args=${args}]`, hasTouch);
  const progress = page.getByRole("region", { name: "Request progress" });
  await expect(progress).toHaveCount(1);
  await expect(progress.getByText("2 agents")).toBeVisible();

  const toggleQuiet = async (enabled: boolean) => {
    const trigger = page.getByRole("button", { name: hasTouch ? "Workspace actions" : "Session actions", exact: true });
    await trigger.click();
    const quiet = page.getByRole("switch", { name: "Quiet updates", exact: true });
    await expect(quiet).toBeChecked({ checked: !enabled });
    await quiet.click();
    await trigger.click();
  };
  await expect(page.getByText("Inspect the fixture independently", { exact: true })).toHaveCount(0);
  await progress.getByRole("button", { name: /2 agents/ }).click();
  const handoff = progress.getByRole("button", { name: "@codex hands off to @claude" });
  if (hasTouch) expect((await handoff.boundingBox())?.height).toBeGreaterThanOrEqual(44);
  await handoff.click();
  await expect(page.getByText("Inspect the fixture independently", { exact: true })).toBeVisible();
  await expect(progress.getByRole("button", { name: "@codex reply", exact: true })).toBeVisible();
  await expect(page.locator('button[aria-label="Stop @codex"]')).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Stop @codex", exact: true })).toHaveCount(0);

  await sendChatMessage(page, "@codex [MOCK:ASK_USER]", hasTouch);
  await expect(page.getByText("Which strategy should I use?", { exact: true })).toBeVisible();
  await page.getByRole("combobox", { name: /strategy/i }).click();
  await page.getByRole("option", { name: "Balanced" }).click();
  await page.getByRole("button", { name: "Send answer" }).click();
  await expect(page.getByText(/Received user choice/)).toContainText("Balanced");

  await page.reload();
  await expect(progress).toHaveCount(1);
  await expect(page.getByText("Inspect the fixture independently", { exact: true })).toHaveCount(0);
  await toggleQuiet(false);
  await expect(page.getByText("Inspect the fixture independently", { exact: true })).toBeVisible();
  await page.reload();
  await expect(page.getByText("Inspect the fixture independently", { exact: true })).toBeVisible();
});

for (const target of ["trigger", "option"] as const) {
  test(`keeps the question ${target} under the pointer when a peer replies`, async ({ page, workspace, hasTouch, server }) => {
    await openWorkspace(page, workspace, hasTouch);
    // Fill the viewport so a new reply has to scroll the transcript.
    const context = "Review this line.\n".repeat(24);
    const gate = join(server.projectPath, "finish-peer");
    await sendChatMessage(page, `@claude ${context}[MOCK:SLEEP ms="60000" until="${gate}"] [MOCK:REPLY text="Peer finished"]`, hasTouch);
    await sendChatMessage(page, "@codex [MOCK:ASK_USER]", hasTouch);
    const strategy = page.getByRole("combobox", { name: /strategy/i });
    const balanced = page.getByRole("option", { name: "Balanced" });
    if (target === "option") {
      if (hasTouch) await strategy.tap();
      else await strategy.click();
    }
    const control = target === "trigger" ? strategy : balanced;
    await control.hover();
    await page.mouse.down();
    await writeFile(gate, "");
    await expect(page.getByText("Peer finished", { exact: true })).toBeVisible();
    await expect(page.locator('button[aria-label="Stop @claude"]')).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Stop @claude" })).toHaveCount(0);
    await page.mouse.up();
    if (target === "trigger") {
      await expect(balanced).toBeVisible();
      await balanced.click();
    }
    await expect(strategy).toHaveText("Balanced");
    await expect(page.getByRole("button", { name: "Jump to bottom" })).toBeVisible();
    const submit = page.getByRole("button", { name: "Send answer" });
    await expect(submit).toBeInViewport({ ratio: 1 });
    if (target === "option") {
      await strategy.press("ArrowDown");
      await strategy.press("Home");
      await strategy.press("Enter");
      await submit.click();
      await expect(page.getByRole("alert").filter({ hasText: "Please select an answer" })).toBeVisible();
      await expect(submit).toBeInViewport({ ratio: 1 });
      await strategy.click();
      await balanced.click();
    }
    await submit.click();
    await expect(page.getByText(/Received user choice/)).toContainText("Balanced");
  });
}

test("peeks at each live agent while the composer and transcript stay in place", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await sendChatMessage(page, '@codex @claude [MOCK:READ_TOOL] [MOCK:SLEEP ms="30000"]', hasTouch);
  const live = page.getByRole("region", { name: "Live agent activity" });
  const codex = live.getByRole("button", { name: /^(Working|Running tool) @codex/ });
  const claude = live.getByRole("button", { name: /^(Working|Running tool) @claude/ });
  if (hasTouch) {
    const summary = live.getByRole("button", { name: "2 agents active" });
    await expect(summary).toBeVisible();
    await expect(summary).toHaveAttribute("aria-expanded", "false");
    await expect(live.locator('button[aria-label^="Stop @"]')).toHaveCount(2);
    await expect(live.getByRole("button")).toHaveCount(1);
    await summary.click();
    await expect(summary).toHaveAttribute("aria-expanded", "true");
  }
  await expect(codex).toBeVisible();
  await expect(claude).toBeVisible();
  const stops = live.getByRole("button", { name: /^Stop @/ });
  await expect(stops).toHaveCount(2);
  for (const stop of await stops.all()) await expect(stop).toBeInViewport({ ratio: 1 });
  expect(await live.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  const controls = page.locator(".composer-send-actions:visible").getByRole("button");
  await expect(controls).toHaveCount(3);
  for (const [index, name] of ["Attach images or files", "Stop", "Send"].entries()) {
    await expect(controls.nth(index)).toHaveAccessibleName(name);
    await expect(controls.nth(index)).toBeInViewport({ ratio: 1 });
  }
  if (hasTouch) {
    const viewport = page.viewportSize()!;
    for (const width of [360, 390]) {
      await page.setViewportSize({ width, height: viewport.height });
      const padding = await page.locator(".composer-field:visible").evaluate(field => {
        const box = field.getBoundingClientRect();
        const input = field.querySelector("[contenteditable]")!.getBoundingClientRect();
        const model = field.querySelector(".composer-model-trigger span")!.getBoundingClientRect();
        const send = field.querySelector(".composer-send-btn")!.getBoundingClientRect();
        return [input.left - box.left, input.top - box.top, model.left - box.left,
          box.right - send.right + 5, box.bottom - send.bottom + 5].map(Math.round);
      });
      expect(padding).toEqual([13, 8, 13, 13, 13]);
      const gaps = await page.locator(".composer-actions:visible button").evaluateAll(items => {
        const rects = items.map(el => el.getBoundingClientRect());
        return rects.slice(1).map((rect, i) => Math.round(rect.left - rects[i].right));
      });
      expect(gaps).toEqual([4, 4, 4]);
      for (const index of [1, 2]) {
        const button = controls.nth(index);
        await expect(button).toHaveCSS("width", "44px");
        await expect(button).toHaveCSS("height", "44px");
        expect(await button.evaluate(node => {
          const disc = getComputedStyle(node, "::before");
          return [disc.width, disc.height, disc.borderRadius];
        })).toEqual(["34px", "34px", "50%"]);
      }
      const label = page.locator(".composer-model-trigger:visible > span").first();
      await expect.poll(() => label.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
      for (const stop of await stops.all()) await expect(stop).toBeInViewport({ ratio: 1 });
    }
    await page.setViewportSize(viewport);
  }
  const prompt = page.getByRole("article", { name: "Your message" });
  const top = (await prompt.boundingBox())!.y;
  await codex.click();
  await expect(live.getByText("@codex · Steps")).toBeVisible();
  await claude.click();
  await expect(claude).toHaveAttribute("aria-expanded", "true");
  await expect(codex).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("textbox", { name: "Message group chat" })).toBeInViewport();
  expect((await prompt.boundingBox())!.y).toBeCloseTo(top, 0);
  await page.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(live).toHaveCount(0);
});
