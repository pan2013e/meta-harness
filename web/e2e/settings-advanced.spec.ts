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

test("opens a linked Advanced field from the workspace URL", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  await page.evaluate(() => { window.location.hash = "project-check-command"; });
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  const command = settings.getByRole("textbox", { name: /check command/i });
  await expect(command).toBeVisible();
  await expect(command).toBeFocused();
});

test("saves the project Git author preference", async ({ page, workspace, hasTouch }) => {
  await openWorkspace(page, workspace, hasTouch);
  const openProjectDefaults = async () => {
    await page.evaluate(() => { window.location.hash = "project-check-command"; });
    const form = page.getByRole("form", { name: "Project defaults" });
    await expect(form.getByRole("switch", { name: "Use my Git author identity" })).toBeVisible();
    return form;
  };
  const form = await openProjectDefaults();
  const identity = form.getByRole("switch", { name: "Use my Git author identity" });
  await expect(identity).not.toBeChecked();
  await identity.click();
  const saved = page.waitForResponse(response =>
    response.request().method() === "PATCH" && /\/api\/projects\/[^/]+$/.test(response.url()) && response.ok());
  await form.getByRole("button", { name: /Save/i }).click();
  expect((await (await saved).json()).project.use_user_git_identity).toBe(true);
  await page.getByRole("button", { name: "Close settings" }).click();
  await page.reload();
  const reloaded = await openProjectDefaults();
  await expect(reloaded.getByRole("switch", { name: "Use my Git author identity" })).toBeChecked();
});

test("resets advanced session controls without changing project defaults", async ({ page, request, workspace, hasTouch }) => {
  const endpoint = "/api/sessions/" + workspace.sessionId;
  const readControls = async () => {
    const response = await request.get(endpoint);
    const { session } = await response.json();
    return [session.guidance_mode, session.max_hops, session.check_command_override];
  };
  const defaults = await readControls();
  const changed = await request.patch(endpoint, { data: {
    guidance_mode: "interrupt", max_hops: 9, check_command_override: "npm run custom",
  } });
  await expect(changed).toBeOK();
  await openWorkspace(page, workspace, hasTouch);
  await page.evaluate(() => { window.location.hash = "session-guidance"; });
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  const disclosure = settings.getByRole("button", { name: /Advanced.*3 changed/ });
  await expect(disclosure).toHaveAttribute("aria-expanded", "true");
  await settings.getByRole("button", { name: "Reset advanced settings to defaults" }).first().click();
  await page.getByRole("dialog", { name: "Reset advanced settings?" })
    .getByRole("button", { name: "Reset settings" }).click();
  await expect.poll(readControls).toEqual(defaults);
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
