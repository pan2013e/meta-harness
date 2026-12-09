import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

test("keeps Settings pages inside the viewport and defers advanced network probes", async ({ page, workspace, hasTouch }) => {
  await page.setViewportSize(hasTouch ? { width: 390, height: 844 } : { width: 1280, height: 800 });
  let latencyCalls = 0;
  page.on("request", request => { if (request.url().includes("service-latency")) latencyCalls++; });
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await clickWorkspaceAction(page, "Settings", hasTouch);
  else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  const nav = settings.getByRole("navigation", { name: "Settings sections" });
  const pages = ["Session", "Jobs", "Harnesses & models", "Personas", "Skills", "GitHub", "Network", "Appearance", "Notifications", "Storage & data", "Experimental", "About"];
  for (const name of pages) {
    await nav.getByRole("button", { name, exact: true }).click();
    await expect.poll(() => settings.evaluate(dialog => {
      return Math.max(...[dialog, ...Array.from(dialog.querySelectorAll<HTMLElement>("main, section"))]
        .filter(element => element.clientWidth > 0).map(element => element.scrollWidth - element.clientWidth));
    })).toBeLessThanOrEqual(1);
    if (name === "Network") {
      await expect(settings.getByRole("heading", { name: "Outbound proxy" })).toBeVisible();
      await expect(settings.getByRole("heading", { name: "Service latency" })).toBeVisible();
      await expect(settings.getByRole("button", { name: "Measure latency" })).toBeEnabled();
      expect(latencyCalls).toBe(0);
    }
    if (hasTouch) {
      await settings.getByRole("button", { name: "Back to Settings sections" }).click();
      await expect(nav.locator('[aria-current="page"], [aria-pressed="true"]')).toHaveCount(0);
      await expect(nav.getByRole("button", { name, exact: true })).toBeFocused();
    } else {
      await expect(nav.getByRole("button", { name, exact: true })).toHaveAttribute("aria-current", "page");
    }
  }
});

test("keeps background defaults visible and puts per-harness overrides one level deep", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await clickWorkspaceAction(page, "Settings", hasTouch);
  else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Harnesses & models" }).click();
  const background = settings.getByRole("region", { name: "Background tasks" });
  const model = background.getByRole("combobox", { name: "Session titles model", exact: true });
  const reset = background.getByRole("button", { name: "Reset session titles to defaults" });
  const overrides = background.getByRole("button", { name: "Per-harness models" });
  await expect(model).toHaveText("Auto · latest small model");
  const label = model.getByText("Auto · latest small model", { exact: true });
  expect(await label.evaluate(node => node.scrollWidth - node.clientWidth)).toBeLessThanOrEqual(1);
  await expect(reset).toHaveCount(0);
  await expect(overrides).toHaveAttribute("aria-expanded", "false");
  await overrides.click();
  const panel = background.locator(".settings-inset");
  await expect(panel.getByRole("combobox", { name: "Session titles model for Codex" })).toBeVisible();
  await expect(panel.locator('button[aria-expanded]:not([role="combobox"])')).toHaveCount(0);
  await overrides.click();
  await model.click();
  await page.getByRole("option", { name: "Harness default", exact: true }).click();
  await expect(reset).toBeVisible();
  await reset.click();
  await expect(model).toHaveText("Auto · latest small model");
  await expect(reset).toHaveCount(0);
});
