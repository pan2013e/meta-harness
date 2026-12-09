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
  const pages = ["Session", "Jobs", "Harnesses & Models", "Personas", "Skills", "GitHub", "Network", "Appearance", "Notifications", "Storage & Data", "Experimental", "About"];
  for (const name of pages) {
    await nav.getByRole("button", { name, exact: true }).click();
    await expect.poll(() => settings.evaluate(dialog => {
      return Math.max(...[dialog, ...Array.from(dialog.querySelectorAll<HTMLElement>("main, section"))]
        .filter(element => element.clientWidth > 0).map(element => element.scrollWidth - element.clientWidth));
    })).toBeLessThanOrEqual(1);
    if (name === "Network") {
      await expect(settings.getByRole("button", { name: /^Advanced ·/ })).toHaveAttribute("aria-expanded", "false");
      await expect(settings.getByRole("heading", { name: "Service latency" })).toHaveCount(0);
      expect(latencyCalls).toBe(0);
    }
    if (hasTouch) await settings.getByRole("button", { name: "Back to Settings sections" }).click();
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

test("resets advanced session controls without changing project defaults", async ({ page, request, workspace, hasTouch }) => {
  const endpoint = "/api/sessions/" + workspace.sessionId;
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
  await expect.poll(async () => {
    const response = await request.get(endpoint);
    const { session } = await response.json();
    return [session.guidance_mode, session.max_hops, session.check_command_override];
  }).toEqual(["queue", 6, null]);
});
