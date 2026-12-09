import { expect } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

test("retries a built-in model list and displays the harness default", async ({ page, workspace, hasTouch }) => {
  let retried = false;
  await page.route(/\/api\/adapters(?:\?.*)?$/, async (route) => {
    const refresh = new URL(route.request().url()).searchParams.get("refresh") === "true";
    retried ||= refresh;
    const response = await route.fetch();
    const result = await response.json();
    const catalogs = result.catalogs ?? {};
    const fallback = catalogs.claude ?? {};
    const claude = {
      ...fallback,
      adapter_id: "claude",
      default_context_window: 200_000,
      models: refresh ? [{ value: "sonnet", label: "Claude Sonnet" }] : [{ value: "opus", label: "Claude Opus" }],
      model_details: [],
      efforts: [],
      live_catalog: refresh,
      default_model_label: refresh ? "Opus 5.5" : null,
    };
    await route.fulfill({ response, json: { ...result, catalogs: { ...catalogs, claude } } });
  });

  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) {
    await clickWorkspaceAction(page, "Settings", hasTouch);
  } else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  const dialog = page.getByRole("dialog", { name: "Settings", exact: true });
  await dialog.getByRole("button", { name: "Harnesses & models" }).click();
  const card = dialog.locator("section").filter({ has: page.getByRole("heading", { name: "Claude", exact: true }) });
  await expect(card.getByText(/showing built-in models/i)).toBeVisible();
  await card.getByRole("button", { name: "Retry", exact: true }).click();
  await expect(card.getByRole("combobox", { name: "Claude default model" })).toContainText("Harness default · Opus 5.5");
  await expect(card.getByText(/showing built-in models/i)).toHaveCount(0);
  expect(retried).toBe(true);
});
