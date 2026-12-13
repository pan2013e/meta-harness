import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

test("toggles browser alerts without losing event choices", async ({ page, workspace, hasTouch }) => {
  await page.addInitScript(() => {
    let permission: NotificationPermission = "default";
    class FixtureNotification {
      static get permission() { return permission; }
      static async requestPermission() { permission = "granted"; return permission; }
      close() {}
    }
    Object.defineProperty(window, "Notification", { value: FixtureNotification, configurable: true });
  });
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await clickWorkspaceAction(page, "Settings", hasTouch);
  else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  await page.getByRole("button", { name: "Notifications", exact: true }).click();
  const card = page.getByRole("region", { name: "This browser" });
  const master = card.getByRole("switch", { name: "Browser notifications" });
  const approval = card.getByRole("switch", { name: "Approval requests" });
  await expect(approval).toBeDisabled();
  await master.click();
  await expect(master).toBeChecked();
  await expect(approval).toBeEnabled();
  await approval.click();
  await expect(approval).toBeChecked();
  await card.getByRole("button", { name: "Send test", exact: true }).click();
  await expect(page.getByText("Test notification sent.", { exact: true })).toBeVisible();
  await master.click();
  await expect(master).not.toBeChecked();
  await expect(approval).toBeDisabled();
  await expect(approval).toBeChecked();
});

test("shows mobile push as a separate card and sends a test to the current device", async ({ page, workspace, hasTouch }) => {
  await page.addInitScript(() => {
    Object.defineProperty(window, "Notification", { value: class { static permission = "granted"; }, configurable: true });
    Object.defineProperty(window, "PushManager", { value: class {}, configurable: true });
  });
  await page.route("**/api/auth/status*", async route => {
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...await response.json(), remote: true } });
  });
  await page.route("**/api/job-push", route => route.fulfill({ json: {
    public_key: "fixture", events: ["needs_review"], any_devices: true, added_at: 1796731200,
  } }));
  await page.route("**/api/job-push/test", route => route.fulfill({ json: { sent: true } }));
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await clickWorkspaceAction(page, "Settings", hasTouch);
  else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  await page.getByRole("button", { name: "Notifications", exact: true }).click();
  const card = page.getByRole("region", { name: "Mobile push", exact: true });
  const scheduledJobs = card.getByRole("group", { name: "Scheduled jobs" });
  await expect(card.getByRole("switch", { name: "Mobile push notifications" })).toBeChecked();
  await expect(scheduledJobs.getByRole("switch", { name: "Ready for review" })).toBeChecked();
  await expect(scheduledJobs.getByRole("switch", { name: "Needs approval" })).not.toBeChecked();
  await card.getByRole("button", { name: "Send test", exact: true }).click();
  await expect(page.getByText("Test mobile push sent.", { exact: true })).toBeVisible();
});
