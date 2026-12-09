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
