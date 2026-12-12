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

test("updates only the requested ACP wrapper and rechecks its version", async ({ page, workspace, hasTouch }) => {
  const actions: string[] = [];
  let finished = false;
  await page.route("**/api/adapters/claude/version", route => route.fulfill({ json: { version: {
    installed: "2.1.0", published: "2.2.0", can_upgrade: true, can_sign_in: true,
    wrapper: { installed: finished ? "1.5.0" : "1.4.0", published: "1.5.0", can_upgrade: true, bundled_cli: false },
  } } }));
  await page.route("**/api/adapters/claude/operation", route => {
    if (route.request().method() === "POST") actions.push(route.request().postDataJSON().kind);
    else if (actions.length) finished = true;
    return route.fulfill({ json: { operation: actions.length ? {
      kind: actions[0], status: finished ? "completed" : "running", output: "", accepts_input: false,
    } : null } });
  });
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await clickWorkspaceAction(page, "Settings", hasTouch);
  else {
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  const dialog = page.getByRole("dialog", { name: "Settings", exact: true });
  await dialog.getByRole("button", { name: "Harnesses & models" }).click();
  const card = dialog.locator("section").filter({ has: page.getByRole("heading", { name: "Claude", exact: true }) });
  await card.getByRole("button", { name: "Check CLI version" }).click();
  await expect(card.getByText(/ACP wrapper · Installed 1.4.0/)).toBeVisible();
  await expect(card.getByRole("button", { name: "Upgrade CLI" })).toBeEnabled();
  await card.getByRole("button", { name: "Update ACP wrapper" }).click();
  await expect(card.getByText(/ACP wrapper · Installed 1.5.0/)).toBeVisible();
  await expect(card.getByText(/CLI · Installed 2.1.0/)).toBeVisible();
  expect(actions).toEqual(["upgrade_wrapper"]);
});
