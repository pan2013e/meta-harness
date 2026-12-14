import { expect, type Page } from "@playwright/test";
import { clickWorkspaceAction, openWorkspace, test } from "./fixtures";

async function openSettings(page: Page, hasTouch: boolean) {
  if (hasTouch) await clickWorkspaceAction(page, "Settings", true);
  else {
    await page.getByRole("button", { name: "Usage and settings", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
  }
  return page.getByRole("dialog", { name: "Settings", exact: true });
}

test("opens skill actions directly and creates a custom skill", async ({ page, hasTouch, workspace }) => {
  test.setTimeout(60_000);
  await openWorkspace(page, workspace, hasTouch);
  const settings = await openSettings(page, hasTouch);
  await settings.getByRole("button", { name: "Skills", exact: true }).click();
  const add = settings.getByRole("button", { name: "Add skill" });
  await add.click();
  const first = page.getByRole("menuitem", { name: "From folder…" });
  await expect(first).toBeVisible();
  await expect(first).not.toBeFocused();
  await add.click();
  await expect(first).toBeHidden();
  await add.click();
  await page.keyboard.press("ArrowDown");
  await expect(first).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(add).toBeFocused();
  await add.click();
  await page.keyboard.press("Escape");
  await expect(first).toBeHidden();
  await add.press("Enter");
  await expect(first).toBeFocused();
  await page.getByRole("menuitem", { name: "From folder…" }).click();
  const folder = page.getByRole("dialog", { name: "Select skill folder" });
  await expect(folder).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(add).toBeFocused();

  await add.click();
  await page.getByRole("menuitem", { name: "From Git…" }).click();
  const git = page.getByRole("dialog", { name: "Install from Git" });
  await expect(git.getByRole("textbox", { name: "Repository" })).toBeFocused();
  await expect(git.getByRole("textbox", { name: "Repository" })).toHaveAttribute("spellcheck", "false");
  await git.getByRole("button", { name: "Cancel" }).click();

  await add.click();
  await page.getByRole("menuitem", { name: "Create skill…" }).click();
  const create = page.getByRole("dialog", { name: "Create skill" });
  await create.getByRole("textbox", { name: "Name" }).fill("Review API changes");
  await expect(create.getByRole("textbox", { name: "Command" })).toHaveValue("/review-api-changes");
  await create.getByRole("textbox", { name: "Command" }).fill("/api-review");
  await create.getByRole("textbox", { name: "When agents should use it" }).fill("Review an API change.");
  await create.getByRole("textbox", { name: "Instructions" }).fill("Check the public contract.");
  // Wait for the actual disk-backed installation before inspecting its UI.
  // A cold Windows write can take longer than the default UI assertion.
  const installed = page.waitForResponse(response =>
    new URL(response.url()).pathname === "/api/skills" && response.request().method() === "POST");
  await create.getByRole("button", { name: "Create skill", exact: true }).click();
  expect((await installed).ok()).toBe(true);
  const enabled = settings.getByRole("switch", { name: "Enabled · Review API changes" });
  await expect(enabled).toBeChecked();
  if (hasTouch) {
    const bounds = (await enabled.boundingBox())!;
    expect(bounds.width).toBeGreaterThanOrEqual(44);
    expect(bounds.height).toBeGreaterThanOrEqual(44);
  }
  await expect(settings.getByText("/api-review", { exact: true })).toBeVisible();
});

test("keeps spelling opt-in and limits it to composer prose", async ({ page, hasTouch, workspace }) => {
  await openWorkspace(page, workspace, hasTouch);
  const composer = page.getByRole("textbox", { name: "Message group chat" });
  await expect(composer).toHaveAttribute("spellcheck", "false");
  await expect(composer).toHaveAttribute("data-gramm", "false");
  const settings = await openSettings(page, hasTouch);
  await settings.getByRole("button", { name: "Appearance", exact: true }).click();
  const preference = settings.getByRole("switch", { name: "Check spelling in messages" });
  await expect(preference).not.toBeChecked();
  await preference.click();
  await settings.getByRole("button", { name: "Close settings" }).click();
  await expect(composer).toHaveAttribute("spellcheck", "true");
  await composer.pressSequentially("@codex ");
  await expect(composer.locator("[data-mention=codex]")).toHaveAttribute("spellcheck", "false");
  await composer.pressSequentially("check `crate_name` now");
  await expect(composer.locator("[data-composer-code]")).toHaveText("`crate_name`");
  await expect(composer.locator("[data-composer-code]")).toHaveAttribute("spellcheck", "false");
  await expect(composer).toContainText("`crate_name` now");
  await openWorkspace(page, workspace, hasTouch);
  await expect(composer).toHaveAttribute("spellcheck", "true");
});

test("places the persona action and shows the current hop limit", async ({ page, hasTouch, workspace }) => {
  await openWorkspace(page, workspace, hasTouch);
  const settings = await openSettings(page, hasTouch);
  await settings.getByRole("button", { name: "Personas", exact: true }).click();
  const personas = settings.getByRole("region", { name: "Personas" });
  await expect(personas.getByRole("heading", { name: "No personas yet" })).toBeVisible();
  await expect(personas.locator("header").getByRole("button", { name: "New persona" })).toBeVisible();
  await personas.getByRole("button", { name: "New persona" }).click();
  await personas.getByRole("textbox", { name: "Handle" }).fill("reviewer");
  await personas.getByRole("textbox", { name: "Display name" }).fill("Reviewer");
  await personas.getByRole("button", { name: "Save persona" }).click();
  await expect(personas.locator("header").getByRole("button", { name: "New persona" })).toBeVisible();

  if (hasTouch) await settings.getByRole("button", { name: "Back to Settings sections" }).click();
  await settings.getByRole("button", { name: "Session", exact: true }).click();
  if (!hasTouch) await expect(settings.getByRole("button", { name: "Session", exact: true })).toHaveAttribute("aria-current", "page");
  await settings.getByRole("button", { name: /^Advanced(?: \d+ changed)?$/ }).first().click();
  const stepper = settings.getByRole("spinbutton", { name: "Agent hop limit", exact: true });
  await expect(stepper).toHaveAttribute("aria-valuetext", "12 hops");
  await stepper.press("ArrowUp");
  await expect(stepper).toHaveAttribute("aria-valuetext", "13 hops");
  await settings.getByRole("button", { name: "Use app default (12)" }).click();
  await expect(stepper).toHaveValue("12");
});

test("names the inherited model and shows a readable permission heading", async ({ page, workspace, hasTouch, request }) => {
  await openWorkspace(page, workspace, hasTouch);
  const drawer = page.getByRole("button", { name: "Close sidebar" });
  if (hasTouch && await drawer.isVisible()) await drawer.click();
  await expect(page.getByRole("banner").getByRole("heading", { level: 1, name: "Meta-Harness" })).toHaveCount(1);
  await page.getByRole("textbox", { name: "Message group chat" }).pressSequentially("@codex ");
  const model = page.getByRole("button", { name: /model and reasoning effort/ });
  await model.click();
  const defaultModel = page.getByRole("button", { name: /^Default · .+/ }).first();
  await expect(defaultModel).toBeVisible();
  await defaultModel.press("Escape");
  await expect(await request.patch(`/api/sessions/${workspace.sessionId}`, {
    data: { permission_policy: "require_approval" },
  })).toBeOK();
  await expect(await request.post(`/api/sessions/${workspace.sessionId}/messages`, {
    data: { content: "@codex [MOCK:ASK_PERMISSION]" },
  })).toBeOK();
  await expect(page.getByText("Permission required · @codex", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: /^Allow once/ }).click();
});

test("keeps quota resets and profile controls readable", async ({ page, workspace, hasTouch }) => {
  const quotas = [{
    adapter_id: "codex", plan_label: "Google Account", source: "live_probe", rate_limited_until: null,
    windows: [{ id: "weekly", label: "Weekly · Gemini models", remaining_pct: 92, resets_at: Date.now() - 1000 }],
  }];
  await page.route(/\/api\/quotas(?:\/refresh)?(?:\?|$)/, async (route) => route.fulfill({ json: { quotas } }));
  await page.route(/\/api\/(?:adapters(?:\?|$)|auth\/status\?view=workspace)/, async (route) => {
    const response = await route.fetch();
    const data = await response.json();
    const catalog = data.workspace?.adapters ?? data;
    catalog.adapters.codex.quota_provider = "codex_local";
    catalog.adapters.codex.profile_dir = "/fixture/profile";
    catalog.saved_profiles = ["codex"];
    await route.fulfill({ response, json: data });
  });
  await openWorkspace(page, workspace, hasTouch);
  if (hasTouch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  const usage = page.getByRole("button", { name: "Usage and settings", exact: true });
  await usage.click();
  const menu = page.getByRole("dialog", { name: "Usage and settings menu" });
  await expect(menu.getByText("92% left")).toBeVisible();
  await expect(menu.getByText("Resets soon")).toBeVisible();
  await expect(menu.getByText("Google Account")).toHaveCount(0);
  const settingsButton = menu.getByRole("button", { name: "Settings", exact: true });
  await expect(settingsButton).not.toBeFocused();
  const remaining = await menu.getByText("92% left").boundingBox();
  const reset = await menu.getByText("Resets soon").boundingBox();
  expect(reset?.y).toBeGreaterThan(remaining?.y ?? -1);
  // Some WebKit builds leave focus outside the popover after a pointer click.
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(usage).toBeFocused();
  await usage.press("Enter");
  await expect(settingsButton).toBeFocused();
  await settingsButton.press("Enter");
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Harnesses & models", exact: true }).click();
  const profile = settings.locator("section").filter({ has: page.getByRole("heading", { name: "Codex", exact: true }) }).first();
  await expect(profile.getByRole("button", { name: "Sign in to separate profile" })).toBeEnabled();
  await expect(profile.getByRole("button", { name: "Use default CLI profile" })).toBeEnabled();
  await expect(profile.getByRole("button", { name: "Check CLI version" })).toHaveCount(0);
});
