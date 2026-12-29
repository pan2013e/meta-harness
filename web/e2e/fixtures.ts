import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { expect, test as base, type Locator, type Page } from "@playwright/test";
import { fixtureEnvironment } from "../../scripts/fixture-environment.ts";

type FixtureServer = { url: string; projectPath: string };
type Workspace = { sessionId: string; title: string };

const sessionTitle = "Browser test session";

export const test = base.extend<{ server: FixtureServer; workspace: Workspace; backgroundWorkTimeout: number; backgroundWorkQuiet: number }>({
  backgroundWorkTimeout: [1_800, { option: true }],
  backgroundWorkQuiet: [0, { option: true }],
  server: async ({ backgroundWorkTimeout, backgroundWorkQuiet }, use) => {
    const root = fileURLToPath(new URL("../../", import.meta.url));
    const name = process.platform === "win32" ? "mh-test-fixture.exe" : "mh-test-fixture";
    const executable = resolve(root, process.env.CARGO_TARGET_DIR ?? "target", "debug", name);
    const child = spawn(executable, ["browser-server"], {
      windowsHide: true,
      detached: process.platform !== "win32",
      env: fixtureEnvironment({
        MH_TEST_CONVERSATION_FIXTURES: "1",
        MH_TEST_BACKGROUND_WORK_TIMEOUT_SECS: String(backgroundWorkTimeout),
        MH_TEST_BACKGROUND_WORK_QUIET_SECS: String(backgroundWorkQuiet),
      }),
    });
    const closed = new Promise<void>((resolve) => child.once("close", () => resolve()));
    const failure = new Promise<never>((_, reject) => child.once("error", reject));
    let stderr = "";
    child.stderr.setEncoding("utf8").on("data", (chunk: string) => { stderr = (stderr + chunk).slice(-8000); });
    child.stdin.on("error", () => { /* The process may already have exited. */ });
    const stdout = createInterface({ input: child.stdout, crlfDelay: Infinity });

    try {
      const [line] = await Promise.race([
        once(stdout, "line", { signal: AbortSignal.timeout(15_000) }),
        closed.then(() => { throw new Error("Browser fixture exited before reporting its address"); }),
        failure,
      ]);
      const server: FixtureServer = JSON.parse(line);
      await use(server);
    } catch (error) {
      throw new Error(`Browser fixture or test failed (${executable})${stderr ? "\n" + stderr : ""}`, { cause: error });
    } finally {
      stdout.close();
      child.stdin.end();
      const forceExit = setTimeout(() => child.kill("SIGKILL"), 3000);
      await closed;
      clearTimeout(forceExit);
    }
  },
  baseURL: async ({ server }, use) => {
    await use(server.url);
  },
  workspace: async ({ request, server }, use) => {
    const created = await request.post("/api/projects", {
      data: { root_path: server.projectPath, name: "Browser test project" },
    });
    await expect(created).toBeOK();
    const { project }: { project: { id: string } } = await created.json();
    await expect(await request.patch(`/api/projects/${project.id}`, {
      data: { check_command: "npm test" },
    })).toBeOK();
    const opened = await request.post(`/api/projects/${project.id}/sessions`, {
      data: { title: sessionTitle, orchestrator_member: "codex" },
    });
    await expect(opened).toBeOK();
    const { session }: { session: { id: string } } = await opened.json();
    await use({ sessionId: session.id, title: sessionTitle });
  },
});

export async function openWorkspace(page: Page, { title }: Workspace, touch: boolean | undefined) {
  await page.goto("/");
  if (touch) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await page.getByRole("complementary", { name: "Workspace navigation" }).getByRole("button", { name: title, exact: true }).click();
  await expect(page.getByRole("navigation", { name: "Open tabs" }).getByText(title, { exact: true })).toBeVisible();
}

export async function sendChatMessage(chat: Page | Locator, text: string, touch: boolean | undefined) {
  const composer = chat.getByRole("textbox", { name: "Message group chat" });
  const send = chat.getByRole("button", { name: "Send", exact: true });
  await composer.fill(text);
  await expect(send).toBeEnabled();
  await send.scrollIntoViewIfNeeded();
  if (touch) {
    const bounds = await send.boundingBox();
    expect(bounds?.width).toBeGreaterThanOrEqual(24);
    expect(bounds?.height).toBeGreaterThanOrEqual(24);
    await send.tap();
  } else {
    await send.focus();
    await expect(send).toBeFocused();
    await send.press("Enter");
  }
  await expect(composer).toHaveText("");
}

export async function clickWorkspaceAction(page: Page, name: string | RegExp, touch: boolean | undefined) {
  const isCompact = (page.viewportSize()?.width ?? 1280) < 640;
  if (!isCompact && (name === "Saved versions" || name === "Search chat")) {
    await page.getByRole("button", { name: "Session actions", exact: true }).click();
  }
  if (!isCompact) {
    const inline = page.getByRole("button", { name, exact: true });
    if (touch) await inline.tap();
    else await inline.click();
    return;
  }
  const trigger = page.getByRole("button", { name: "Workspace actions", exact: true });
  if (touch) await trigger.tap();
  else await trigger.click();
  const menu = page.getByRole("region", { name: "Workspace actions menu" });
  const item = menu.getByRole("button", { name, exact: true });
  if (touch) await item.tap();
  else await item.click();
}

export function fixtureGit(cwd: string, ...args: string[]) {
  return execFileSync("git", ["-c", "user.name=Fixture", "-c", "user.email=fixture@local", "-c", "core.autocrlf=false", ...args], {
    cwd, env: fixtureEnvironment(), encoding: "utf8", windowsHide: true,
  });
}

export async function openMemorySettings(page: Page, touch: boolean | undefined) {
  const usage = page.getByRole("button", { name: "Usage and settings", exact: true });
  if (await usage.isVisible()) await usage.click();
  await clickWorkspaceAction(page, "Settings", touch);
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  const section = settings.getByRole("button", { name: "Project memory", exact: true });
  await settings.waitFor();
  if (await section.isVisible()) await section.click();
  await settings.getByRole("region", { name: "Project memory" }).waitFor();
}

// Monaco chooses bindings from the emulated browser, which can differ from the runner.
export async function selectEditorText(page: Page) {
  const mac = await page.evaluate(() => navigator.userAgent.includes("Macintosh"));
  await page.keyboard.press(mac ? "Meta+a" : "Control+a");
}

export async function showDiffActions(page: Page) {
  const more = page.getByRole("button", { name: "More diff actions" });
  if (await more.isVisible() && !await page.locator(".editor-actions:popover-open").count()) await more.click();
}
