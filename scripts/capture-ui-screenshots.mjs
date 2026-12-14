import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { fixtureEnvironment } from "./fixture-environment.ts";

const root = fileURLToPath(new URL("../", import.meta.url));
const ALL_THEMES = ["obsidian", "tokyo-night", "catppuccin", "daylight"];

function usage() {
  console.log(`Usage: node scripts/capture-ui-screenshots.mjs [options]

Capture deterministic screenshots of the Meta-Harness UI across core workflows
and save them with a browsable gallery (index.html) and manifest.json.

Options:
  --out <dir>       Output directory relative to repo root (default: ui-review)
  --theme <name>    obsidian | tokyo-night | catppuccin | daylight | all (default: obsidian)
  --browser <name>  auto | chromium | firefox | webkit (default: auto)
  --build           Run web build and build mh-test-fixture before capturing
  --no-mobile       Skip mobile (390x844) captures
  --safe-area-top <px>     Simulated top inset for mobile captures (default 59 when simulating)
  --safe-area-bottom <px>  Simulated bottom inset for mobile captures (default 34 when simulating)
  --header-comparison     Capture the iPhone workspace, drawer, Settings and a sheet with simulated insets
  --headed          Launch the browser on an available display
  --help            Show this help message`);
}

function parseArgs(argv) {
  const args = {
    out: "ui-review",
    theme: "obsidian",
    browser: "auto",
    build: false,
    mobile: true,
    headerComparison: false,
    headed: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    if (flag === "--help" || flag === "-h") {
      usage();
      process.exit(0);
    } else if (flag === "--build") {
      args.build = true;
    } else if (flag === "--no-mobile") {
      args.mobile = false;
    } else if (flag === "--safe-area-top" && /^\d+$/.test(argv[i + 1] ?? "")) {
      args.safeAreaTop = Number(argv[++i]);
      if (args.safeAreaTop > 100) throw new Error("Top safe-area inset must be 0–100px");
    } else if (flag === "--safe-area-bottom" && /^\d+$/.test(argv[i + 1] ?? "")) {
      args.safeAreaBottom = Number(argv[++i]);
      if (args.safeAreaBottom > 100) throw new Error("Bottom safe-area inset must be 0–100px");
    } else if (flag === "--headed") {
      args.headed = true;
    } else if (flag === "--header-comparison") {
      args.headerComparison = true;
    } else if (flag === "--out" && argv[i + 1]) {
      args.out = argv[++i];
    } else if (flag === "--theme" && argv[i + 1]) {
      args.theme = argv[++i];
    } else if (flag === "--browser" && argv[i + 1]) {
      args.browser = argv[++i];
    } else {
      throw new Error(`Unknown or incomplete argument: ${flag}`);
    }
  }
  if (args.theme !== "all" && !ALL_THEMES.includes(args.theme)) {
    throw new Error(`Invalid --theme "${args.theme}". Expected one of: ${ALL_THEMES.join(", ")}, all`);
  }
  if (!["auto", "chromium", "firefox", "webkit"].includes(args.browser)) {
    throw new Error(`Invalid --browser "${args.browser}". Expected auto, chromium, firefox, or webkit`);
  }
  return args;
}

function runCommand(program, args, cwd = root) {
  const isWin = process.platform === "win32";
  const result = isWin && program === "npm"
    ? spawnSync("cmd.exe", ["/d", "/c", "npm", ...args], { cwd, stdio: "inherit", windowsHide: true })
    : spawnSync(program, args, { cwd, stdio: "inherit", windowsHide: true });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(`${program} ${args.join(" ")} exited with code ${result.status ?? result.signal}`);
  }
}

function fixtureExecutablePath() {
  const name = process.platform === "win32" ? "mh-test-fixture.exe" : "mh-test-fixture";
  return resolve(root, process.env.CARGO_TARGET_DIR ?? "target", "debug", name);
}

async function startFixtureServer(executable) {
  const child = spawn(executable, ["browser-server"], {
    cwd: root,
    windowsHide: true,
    detached: process.platform !== "win32",
    env: fixtureEnvironment({ MH_TEST_CONVERSATION_FIXTURES: "1" }),
  });
  let stderr = "";
  child.stderr.setEncoding("utf8").on("data", (chunk) => {
    stderr = (stderr + chunk).slice(-8000);
  });
  child.stdin.on("error", () => {});
  const closed = new Promise((resolveClose) => child.once("close", () => resolveClose()));
  const failure = new Promise((_, reject) => child.once("error", reject));
  const stdout = createInterface({ input: child.stdout, crlfDelay: Infinity });

  const stop = async () => {
    stdout.close();
    child.stdin.end();
    const force = setTimeout(() => {
      try { child.kill("SIGKILL"); } catch {}
    }, 2500);
    await closed;
    clearTimeout(force);
  };

  try {
    const [line] = await Promise.race([
      once(stdout, "line", { signal: AbortSignal.timeout(60_000) }),
      closed.then(() => { throw new Error("mh-test-fixture exited before reporting its URL"); }),
      failure,
    ]);
    const parsed = JSON.parse(line);
    return { ...parsed, stop };
  } catch (error) {
    await stop().catch(() => {});
    throw new Error(`Failed to start mh-test-fixture (${executable})${stderr ? `\n${stderr}` : ""}`, { cause: error });
  }
}

async function launchBrowser(playwright, preference, headed) {
  const order = preference === "auto" ? ["chromium", "webkit", "firefox"] : [preference];
  const errors = [];
  for (const name of order) {
    const type = playwright[name];
    try {
      if (name === "chromium") {
        const execPath = type.executablePath();
        try {
          const browser = await type.launch({ headless: !headed });
          return { name, browser };
        } catch (firstErr) {
          if (execPath && existsSync(execPath)) {
            const browser = await type.launch({ executablePath: execPath, headless: !headed });
            return { name, browser };
          }
          throw firstErr;
        }
      }
      const browser = await type.launch({ headless: !headed });
      return { name, browser };
    } catch (error) {
      errors.push(`${name}: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
  throw new Error(`Could not launch any Playwright browser.\n${errors.join("\n")}`);
}

async function hideFixtureStoragePaths(context) {
  await context.route("**/api/storage", async route => {
    const response = await route.fetch();
    const body = await response.json();
    await route.fulfill({ response, json: { ...body, storage: {
      ...body.storage,
      data_dir: "/data/meta-harness",
      workspaces_dir: "/workspace",
    } } });
  });
}

async function apiJson(baseUrl, path, init = {}) {
  const response = await fetch(`${baseUrl}${path}`, {
    ...init,
    headers: { "content-type": "application/json", ...(init.headers ?? {}) },
  });
  if (!response.ok) {
    throw new Error(`${init.method ?? "GET"} ${path} failed (${response.status}): ${await response.text()}`);
  }
  return response.json();
}

async function captureBaseUpdate(page, take, mobile) {
  await page.getByRole("textbox", { name: "Message group chat" }).waitFor();
  const banner = page.getByRole("region", { name: "Base branch update" });
  await banner.waitFor();
  await banner.getByRole("button", { name: "View commits" }).click();
  await take(page, mobile ? "32-mobile-base-update.png" : "31-base-update.png", "Session base update",
    "Workspace", mobile ? "390×844" : "1440×900", "Review the new base commits before updating the integration worktree.");
}

async function captureBaseUpdateTheme(browser, baseUrl, workspace, theme, take, includeMobile) {
  runCommand("git", ["-c", "user.name=Fixture", "-c", "user.email=fixture@local", "commit", "--allow-empty", "-m", "Refresh the project README"], workspace.project.root_path);
  for (const mobile of includeMobile ? [false, true] : [false]) {
    const context = await browser.newContext(mobile ? {
      viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, deviceScaleFactor: 2,
    } : { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
    try {
      await context.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
      const page = await context.newPage();
      await page.goto(baseUrl);
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
      await selectSidebarProject(sidebar, workspace.project.name);
      await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).click();
      await captureBaseUpdate(page, take, mobile);
    } finally {
      await context.close();
    }
  }
}

async function captureConversationTheme(browser, baseUrl, workspace, theme, take, includeMobile, devices) {
  const desktopPlatform = process.env.MH_SCREENSHOT_DESKTOP_PLATFORM;
  const desktopIdentity = {
    windows: ["Win32", "Windows NT 10.0; Win64; x64"],
    macos: ["MacIntel", "Macintosh; Intel Mac OS X 10_15_7"],
    linux: ["Linux x86_64", "X11; Linux x86_64"],
  }[desktopPlatform];
  for (const mobile of includeMobile ? [false, true] : [false]) {
    const context = await browser.newContext(mobile ? {
      ...devices[process.env.MH_SCREENSHOT_CONVERSATIONS === "android" ? "Pixel 7" : "iPhone 15"],
      viewport: { width: 390, height: 844 }, deviceScaleFactor: 2,
    } : { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
    try {
      await context.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
      if (!mobile && desktopIdentity) {
        await context.addInitScript(([platform, identity]) => {
          Object.defineProperty(navigator, "platform", { get: () => platform });
          Object.defineProperty(navigator, "userAgentData", { get: () => undefined });
          Object.defineProperty(navigator, "userAgent", { get: () => `Mozilla/5.0 (${identity})` });
        }, desktopIdentity);
      }
      await hideFixtureStoragePaths(context);
      const page = await context.newPage();
      await page.goto(baseUrl);
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
      await selectSidebarProject(sidebar, workspace.project.name);
      await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).click();
      if (mobile) await page.getByRole("button", { name: "Workspace actions", exact: true }).tap();
      else await page.getByRole("button", { name: "Usage and settings" }).click();
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("button", { name: "Storage & data", exact: true }).click();
      await page.getByRole("button", { name: /^Advanced\b/ }).click();
      await page.getByRole("button", { name: "Manage Claude conversations" }).click();
      const manager = page.getByRole("dialog", { name: "Claude conversations and storage" });
      await manager.getByRole("switch", { name: "Show conversations from outside Meta-Harness" }).check();
      await manager.getByText("Outside fixture conversation").waitFor();
      await take(page, mobile ? "34-mobile-conversations.png" : "33-conversations.png", "Harness conversation storage",
        "Settings", mobile ? "390×844" : "1440×900", "Review owned conversations and identify protected outside history.");
      await manager.getByRole("button", { name: /Clean up orphaned and one-off/ }).click();
      await page.getByRole("dialog", { name: "Delete 2 conversations?" }).waitFor();
      await take(page, mobile ? "36-mobile-conversation-confirmation.png" : "35-conversation-confirmation.png",
        "Conversation cleanup confirmation", "Settings", mobile ? "390×844" : "1440×900",
        "Confirm the cleanup in a centered popup over the conversation manager.");
    } finally {
      await context.close();
    }
  }
}

async function captureMemoryReview(browser, baseUrl, workspace, theme, take, includeMobile, devices) {
  const args = JSON.stringify({ category: "convention", summary: "Run the project checks before promotion" });
  await apiJson(baseUrl, `/api/sessions/${workspace.primary.id}/messages`, { method: "POST",
    body: JSON.stringify({ content: `@codex [MOCK:MCP tool="memory_record_fact" args=${args}]` }) });
  const suggestionsPath = `/api/projects/${workspace.project.id}/memory/suggestions`;
  const deadline = Date.now() + 15_000;
  while (!(await apiJson(baseUrl, suggestionsPath)).length) {
    if (Date.now() >= deadline) throw new Error("The mock agent did not record a suggested fact.");
    await new Promise(resolve => setTimeout(resolve, 200));
  }
  for (const mobile of includeMobile ? [false, true] : [false]) {
    const context = await browser.newContext(mobile ? {
      ...devices["iPhone 15"], viewport: { width: 390, height: 844 }, deviceScaleFactor: 2,
    } : { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
    try {
      await context.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
      const page = await context.newPage();
      await page.goto(baseUrl);
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
      await selectSidebarProject(sidebar, workspace.project.name);
      await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).click();
      if (mobile) await page.getByRole("button", { name: "Workspace actions", exact: true }).tap();
      await page.getByRole("button", { name: "Memory", exact: true }).click();
      const memory = page.getByRole("dialog", { name: "Project memory" });
      await memory.getByRole("button", { name: /Suggested \([1-9]/ }).click();
      await memory.getByText("Run the project checks before promotion", { exact: true }).waitFor();
      await take(page, mobile ? "38-mobile-memory-review.png" : "37-memory-review.png", "Suggested Project memory fact",
        "Workspace", mobile ? "390×844" : "1440×900", "Edit, accept or dismiss an agent's suggested fact.");
    } finally {
      await context.close();
    }
  }
}

async function capturePlanReview(browser, baseUrl, workspace, theme, take, includeMobile, devices) {
  const { whiteboards } = await apiJson(baseUrl, `/api/projects/${workspace.project.id}/whiteboards`);
  const board = whiteboards[0];
  await apiJson(baseUrl, `/api/whiteboards/${board.id}/mutate`, { method: "POST", body: JSON.stringify({
    expected_revision: board.revision, ops: [
      { op: "add_node", id: "review-phase", kind: "group", title: "Prepare the release" },
      { op: "add_node", id: "review-check", kind: "checklist", title: "Run workspace checks", group_id: "review-phase", checklist: [{ text: "Run unit tests" }, { text: "Check formatting" }] },
      { op: "add_node", id: "review-docs", kind: "note", title: "Review the changelog", group_id: "review-phase", body: "Check the release notes after the workspace checks pass." },
      { op: "add_edge", from_node_id: "review-check", to_node_id: "review-docs" },
    ],
  }) });
  for (const mobile of includeMobile ? [false, true] : [false]) {
    const context = await browser.newContext(mobile ? {
      ...devices["iPhone 15"], viewport: { width: 390, height: 844 }, deviceScaleFactor: 2,
    } : { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
    try {
      await context.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
      const page = await context.newPage();
      await page.goto(baseUrl);
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
      await selectSidebarProject(sidebar, workspace.project.name);
      await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).click();
      if (mobile) await page.getByRole("button", { name: "Workspace actions", exact: true }).tap();
      else await page.getByRole("button", { name: "Usage and settings" }).click();
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("button", { name: "Experimental", exact: true }).click();
      await page.getByRole("switch", { name: "Run Sketchboard cards as a plan" }).check();
      await page.getByRole("button", { name: "Close settings" }).click();
      if (mobile) await page.getByRole("button", { name: "Workspace actions", exact: true }).tap();
      await page.getByRole("button", { name: /^Sketchboard(?: \d+)?$/ }).click();
      if (mobile) {
        await page.getByRole("button", { name: "More Sketchboard actions" }).click();
        await page.getByRole("menuitem", { name: "Run as plan" }).click();
      } else await page.getByRole("button", { name: "Run as plan", exact: true }).click();
      const plan = page.getByRole("dialog", { name: "Sketchboard plan preview" });
      await plan.getByRole("button", { name: "Run 2 tasks" }).waitFor();
      await take(page, mobile ? "40-mobile-plan-review.png" : "39-plan-review.png", "Sketchboard plan preview", "Workspace",
        mobile ? "390×844" : "1440×900", "Preview dependency order, assignments and task count.");
    } finally {
      await context.close();
    }
  }
}

async function captureChatSurfaces(browser, baseUrl, workspace, theme, take, includeMobile, devices) {
  for (const mobile of includeMobile ? [false, true] : [false]) {
    const context = await browser.newContext(mobile ? {
      ...devices[process.env.MH_SCREENSHOT_CHAT_SURFACES === "android" ? "Pixel 7" : "iPhone 15"],
      viewport: { width: 390, height: 844 }, deviceScaleFactor: 2,
    } : { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
    try {
      await context.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
      const page = await context.newPage();
      await page.goto(baseUrl);
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
      await selectSidebarProject(sidebar, workspace.project.name);
      await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).click();
      await page.getByRole("textbox", { name: "Message group chat" }).waitFor();
      await sendPrompt(page, "Keep the composer and code example on the same corner scale.\n\n```ts\nconst check = 'ready';\n```");
      await page.getByRole("article", { name: "Your message" }).locator(".rounded-message .rounded-code")
        .filter({ hasText: "const check = 'ready'" }).last().waitFor();
      await take(page, mobile ? "42-mobile-chat-surfaces.png" : "41-chat-surfaces.png", "Chat and composer surfaces", "Workspace",
        mobile ? "390×844" : "1440×900", "Chat bubbles, code blocks, and composer actions use the platform corner scale.");
      const model = page.getByRole("button", { name: "Model and reasoning effort" });
      if (await model.isEnabled()) await model.click();
      if (await page.locator(".composer-field .rounded-menu").filter({ visible: true }).count()) {
        await take(page, mobile ? "44-mobile-composer-menu.png" : "43-composer-menu.png", "Composer model menu", "Workspace",
          mobile ? "390×844" : "1440×900", "The composer dropdown uses the same menu radius as other dropdowns.");
      }
    } finally {
      await context.close();
    }
  }
}

async function captureNotifications(browser, baseUrl, workspace, theme, take, includeMobile, devices) {
  for (const mobile of includeMobile ? [false, true] : [false]) {
    const context = await browser.newContext(mobile ? {
      ...devices["iPhone 15"], viewport: { width: 390, height: 844 }, deviceScaleFactor: 2,
    } : { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
    try {
      await context.addInitScript(value => {
        localStorage.setItem("mh_theme", value);
        Object.defineProperty(window, "Notification", { value: class { static permission = "granted"; }, configurable: true });
        Object.defineProperty(window, "PushManager", { value: class {}, configurable: true });
      }, theme);
      await context.route("**/api/settings/notifications", route => route.fulfill({ json: {
        enabled: true, approval_requests: true, turn_completions: true,
      } }));
      await context.route("**/api/job-push", route => route.fulfill({ json: {
        public_key: "fixture", events: ["needs_review", "needs_approval", "failed"], any_devices: true,
        added_at: Math.floor(new Date("2026-12-08T12:00:00Z").getTime() / 1000),
      } }));
      await context.route("**/api/auth/status*", async route => {
        const response = await route.fetch();
        const body = await response.json();
        await route.fulfill({ response, json: { ...body, remote: true } });
      });
      const page = await context.newPage();
      await page.goto(baseUrl);
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
      await selectSidebarProject(sidebar, workspace.project.name);
      await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).click();
      if (mobile) await page.getByRole("button", { name: "Workspace actions", exact: true }).tap();
      else await page.getByRole("button", { name: "Usage and settings" }).click();
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("button", { name: "Notifications", exact: true }).click();
      await page.getByRole("region", { name: "This browser" }).waitFor();
      await page.getByRole("switch", { name: "Mobile push notifications", checked: true }).waitFor();
      await take(page, mobile ? "46-mobile-notifications.png" : "45-notifications.png", "Notification settings", "Settings",
        mobile ? "390×844" : "1440×900", "Separate alert settings, status, and test actions for each channel.");
    } finally {
      await context.close();
    }
  }
}

async function captureStorageCaches(browser, baseUrl, workspace, theme, take, includeMobile, devices) {
  for (const mobile of includeMobile ? [false, true] : [false]) {
    const viewport = mobile ? "390×844" : "1440×900";
    const context = await browser.newContext(mobile ? {
      ...devices["iPhone 15"], viewport: { width: 390, height: 844 }, deviceScaleFactor: 2,
    } : { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
    try {
      await context.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
      await context.route("**/api/storage", async route => {
        const response = await route.fetch();
        const body = await response.json();
        const bytes = { cargo: 973078528, go: 230686720, npm: 356515840 };
        await route.fulfill({ response, json: { ...body, storage: {
          ...body.storage,
          data_dir: "/data/meta-harness",
          workspaces_dir: "/workspace",
          total_bytes: 4203216896,
          shared_dependency_cache_bytes: Object.values(bytes).reduce((a, b) => a + b, 0),
          shared_dependency_cache_by_tool: bytes,
          shared_dependency_cache_max_gib: 20,
        } } });
      });
      await context.route("**/api/storage/build-outputs", route => route.fulfill({ json: {
        incomplete: false,
        worktrees: [{
          session_id: workspace.primary.id,
          session_title: workspace.primary.title,
          member: null,
          bytes: 2575302656,
          outputs: [{ directory: "target", bytes: 2575302656 }],
        }],
      } }));
      const page = await context.newPage();
      await page.goto(baseUrl);
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
      await selectSidebarProject(sidebar, workspace.project.name);
      await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).click();
      if (mobile) await page.getByRole("button", { name: "Workspace actions", exact: true }).tap();
      else await page.getByRole("button", { name: "Usage and settings" }).click();
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      const dialog = page.getByRole("dialog", { name: "Settings", exact: true });
      await dialog.getByRole("button", { name: "Storage & data", exact: true }).click();
      await dialog.getByRole("region", { name: "Build outputs", exact: true }).getByText(/^Build outputs ·/).waitFor();
      await dialog.getByRole("button", { name: "Clean dependency caches", exact: true }).and(
        dialog.locator("button:enabled"),
      ).waitFor();
      await take(page, mobile ? "mobile-storage.png" : "desktop-storage.png", "Storage & data", "Settings", viewport,
        "Shared downloads, their total size, and cleanup actions.");
      await dialog.getByRole("button", { name: "Advanced", exact: true }).click();
      const details = dialog.getByRole("region", { name: "Shared dependency cache details" });
      await details.getByText("Cache limit · 20 GiB").waitFor();
      await details.evaluate(element => element.scrollIntoView({ block: "center" }));
      await take(page, mobile ? "mobile-cache-details.png" : "desktop-cache-details.png", "Shared dependency cache details",
        "Settings", viewport, "Cache size by tool and the configured limit.");
    } finally {
      await context.close();
    }
  }
}

async function captureChatMedia(browser, baseUrl, workspace, theme, take, includeMobile, devices) {
  for (const mobile of includeMobile ? [false, true] : [false]) {
    const context = await browser.newContext(mobile ? {
      ...devices["iPhone 15"], viewport: { width: 390, height: 844 }, deviceScaleFactor: 2,
    } : { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
    try {
      await context.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
      const page = await context.newPage();
      await page.goto(baseUrl);
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
      await selectSidebarProject(sidebar, workspace.project.name);
      await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).click();
      const viewport = mobile ? "390×844" : "1440×900";
      const note = "[Project reference](https://example.test/workspace-guide)";
      const composer = page.getByRole("textbox", { name: "Message group chat" });
      await composer.fill(note);
      await page.getByRole("button", { name: "Send", exact: true }).click();
      const link = page.getByRole("link", { name: "Project reference", exact: true }).last();
      await link.waitFor();
      if (mobile) await link.dispatchEvent("pointerdown", { pointerType: "touch", pointerId: 1, isPrimary: true, clientX: 100, clientY: 300 });
      else await link.click({ button: "right" });
      await page.getByRole("menu", { name: "Link actions", exact: true }).waitFor();
      await take(page, mobile ? "48-mobile-link-actions.png" : "47-link-actions.png", "Chat link actions", "Chat & Files", viewport, "Open the link or copy its address or text.");
      await page.keyboard.press("Escape");
      await page.locator('input[type="file"]').first().setInputFiles([
        { name: "Workspace guide.png", mimeType: "image/png", buffer: await page.evaluate(() => {
          const canvas = document.createElement("canvas");
          canvas.width = 900;
          canvas.height = 560;
          const context = canvas.getContext("2d");
          context.fillStyle = "#151b34";
          context.fillRect(0, 0, 900, 560);
          context.fillStyle = "#ecb475";
          context.font = "600 52px system-ui";
          context.fillText("Workspace review", 80, 140);
          context.fillStyle = "#dddff0";
          context.font = "28px system-ui";
          ["Check the changes", "Run the project checks", "Review before promoting"].forEach((line, index) => {
            context.fillText(line, 80, 238 + index * 70);
          });
          return canvas.toDataURL("image/png").split(",")[1];
        }).then(data => Buffer.from(data, "base64")) },
      ]);
      await page.getByRole("button", { name: "View image: Workspace guide.png" }).click();
      const viewer = page.getByRole("dialog", { name: "Image viewer" });
      await viewer.getByText(/900 × 560/).waitFor();
      await take(page, mobile ? "50-mobile-image-viewer.png" : "49-image-viewer.png", "Chat image viewer", "Chat & Files", viewport, "Full-resolution attachment preview with zoom, fit, copy, and download.");
    } finally {
      await context.close();
    }
  }
}

async function seedWorkspace(baseUrl, projectPath) {
  const starterDir = join(dirname(projectPath), "starter-app");
  mkdirSync(join(starterDir, "src"), { recursive: true });
  writeFileSync(join(starterDir, "README.md"), "# Starter App\n\nNew workspace opened before starting any chats.\n", "utf8");
  writeFileSync(join(starterDir, "src", "index.ts"), "export const ready = true;\n", "utf8");

  const { project: starter } = await apiJson(baseUrl, "/api/projects", {
    method: "POST",
    body: JSON.stringify({ root_path: starterDir, name: "starter-app" }),
  });

  const { project } = await apiJson(baseUrl, "/api/projects", {
    method: "POST",
    body: JSON.stringify({ root_path: projectPath, name: "meta-harness-demo" }),
  });

  const { session: secondary } = await apiJson(baseUrl, `/api/projects/${project.id}/sessions`, {
    method: "POST",
    body: JSON.stringify({ title: "Investigate merge broker", orchestrator_member: "codex" }),
  });
  const { session: primary } = await apiJson(baseUrl, `/api/projects/${project.id}/sessions`, {
    method: "POST",
    body: JSON.stringify({ title: "Refine v1.3 UI polish", orchestrator_member: "codex" }),
  });

  // Create a clean multi-line edit diff on preview.html before setting a check command so the demo chat stays clean
  const { etag, content } = await apiJson(baseUrl, `/api/sessions/${primary.id}/files/preview.html?edit=true`);
  const updatedHtml = [
    "<!doctype html>",
    '<html lang="en">',
    "<head>",
    '  <meta charset="utf-8" />',
    "  <title>Meta-Harness UI Preview</title>",
    "  <style>",
    "    body { font-family: system-ui, sans-serif; margin: 2rem; background: #0e1219; color: #f1f5f9; }",
    "    .badge { display: inline-block; padding: 0.25rem 0.6rem; border-radius: 999px; background: #1e293b; }",
    "  </style>",
    "</head>",
    "<body>",
    `  <!-- Previous: ${content.includes("<h1>Browser test preview</h1>") ? "Browser test preview" : "Preview"} -->`,
    "  <h1>Meta-Harness UI Preview</h1>",
    '  <p class="badge">Verified clean workbench diff</p>',
    "  <p>Workspace changes are isolated on the session integration branch prior to promotion.</p>",
    "</body>",
    "</html>",
    "",
  ].join("\n");
  await apiJson(baseUrl, `/api/sessions/${primary.id}/files/preview.html`, {
    method: "PUT",
    body: JSON.stringify({ content: updatedHtml, expected_etag: etag }),
  });

  // Populate project defaults after creating the seeded edit diff so Settings displays realistic values
  await apiJson(baseUrl, `/api/projects/${project.id}`, {
    method: "PATCH",
    body: JSON.stringify({ check_command: "npm test", cow_seed_dirs: ["web/node_modules"] }),
  });

  // Seed a pinned Project Fact so Memory modal has rich realistic data
  await apiJson(baseUrl, `/api/projects/${project.id}/memory/facts`, {
    method: "POST",
    body: JSON.stringify({
      category: "architecture",
      summary: "Keep workbench controls on 6px radius and overlay cards on 10px radius.",
    }),
  });

  // Create cards on the project Sketchboard so the split whiteboard preview shows rich content
  const { whiteboards } = await apiJson(baseUrl, `/api/projects/${project.id}/whiteboards`);
  const board = whiteboards.length > 0
    ? whiteboards[0]
    : (await apiJson(baseUrl, `/api/projects/${project.id}/whiteboards`, {
        method: "POST",
        body: JSON.stringify({ title: "Architecture & UI Notes" }),
      })).whiteboard;
  if (board) {
    await apiJson(baseUrl, `/api/whiteboards/${board.id}/mutate`, {
      method: "POST",
      body: JSON.stringify({
        expected_revision: board.revision,
        ops: [
          {
            op: "add_node",
            id: "node_tokens",
            kind: "note",
            title: "Workbench Geometry",
            body: "- Controls: `6px` radius\n- Cards & Popovers: `10px` radius\n- Accessible custom `Select`, `Switch`, `Checkbox`",
            x: 40,
            y: 40,
            w: 280,
            h: 170,
            color: "indigo",
          },
          {
            op: "add_node",
            id: "node_checks",
            kind: "checklist",
            title: "Polish Checklist",
            body: "",
            x: 350,
            y: 40,
            w: 260,
            h: 170,
            color: "emerald",
            checklist: [
              { text: "Unify form controls", done: true },
              { text: "Single slim file bar", done: true },
              { text: "Group Settings nav", done: true },
            ],
          },
        ],
      }),
    });
  }

  return { starter, project, primary, secondary };
}

async function sendPrompt(page, text) {
  const composer = page.getByRole("textbox", { name: "Message group chat" });
  const send = page.getByRole("button", { name: "Send", exact: true });
  await composer.fill(text);
  await send.click();
  await composer.waitFor({ state: "visible" });
}

async function selectSidebarProject(sidebar, projectName) {
  const switcher = sidebar.locator("button").filter({ hasText: /meta-harness-demo|starter-app|Quick Sessions/ }).first();
  const currentText = (await switcher.textContent()) ?? "";
  if (currentText.includes(projectName)) return;
  await switcher.click();
  await sidebar.getByRole("button", { name: projectName, exact: false }).first().click();
}

async function captureRecoveryAndCompaction(browser, baseUrl, workspace, theme, take, includeMobile, devices) {
  const { session } = await apiJson(baseUrl, `/api/projects/${workspace.project.id}/sessions`, {
    method: "POST",
    body: JSON.stringify({ title: `Review the publishing workflow (${theme})`, orchestrator_member: "codex" }),
  });
  for (const mobile of includeMobile ? [false, true] : [false]) {
    const context = await browser.newContext(mobile ? {
      ...devices["Pixel 7"], deviceScaleFactor: 2,
    } : { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
    try {
      await context.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
      await context.route(`**/api/sessions/${session.id}?view=chat`, async route => {
        const response = await route.fetch();
        const snapshot = await response.json();
        const now = Date.now();
        const branch = `mh-recovered/${session.id}/turn_guide`;
        snapshot.messages = [{
          id: "demo-recovery-notice", seq: 10_001, session_id: session.id, chain_id: "ch_guide",
          sender_kind: "system", sender_id: "git-broker", recipients: ["codex"], kind: "merge_notice",
          turn_id: "turn_guide", created_at: now,
          content: `@codex switched its checkout to docs/publishing. Saved the work on ${branch} and restored the managed branch.`,
          metadata: { off_branch_recovery: { original: "docs/publishing", recovery: branch }, recovery_turn_id: "turn_guide", warning: true },
        }, {
          id: "demo-handoff-report", seq: 10_002, session_id: session.id, chain_id: "ch_handoff",
          sender_kind: "system", sender_id: "git-broker", recipients: ["codex"], kind: "merge_notice",
          turn_id: "turn_handoff", created_at: now, content: "What survived",
          metadata: {
            git_handoff_report: {
              reported_commit: "8d25788a62757a53eb48a955fa7c08bfdfc3a28ad",
              commit_exists: true,
              changes: {
                staged: { count: 1, paths: ["src/publish.ts"] },
                unstaged: { count: 1, paths: ["docs/publishing.md"] },
                untracked: { count: 0, paths: [] },
              },
              recovery_ref: `refs/mh-recovery/${session.id}/turn_handoff`,
            },
          },
        }, {
          id: "demo-checkpoint-offer", seq: 10_003, session_id: session.id, chain_id: "ch_checkpoint",
          sender_kind: "system", sender_id: "git-broker", recipients: ["codex"], kind: "merge_notice",
          turn_id: "turn_checkpoint", created_at: now,
          content: "Skipped automatic Git checkpoint for @codex because the checkout had uncommitted changes before this turn.",
          metadata: { existing_workspace_changes: true, checkpoint_fingerprint: {} },
        }, ...(snapshot.messages ?? [])];
        snapshot.context = {
          session_id: session.id,
          members: [{
            handle: "codex", adapter_id: "codex", model: null, used_tokens: 343_000, context_window: 475_000,
            prompt_cache_resume: { last_prompt_at: now - 5_700_000, ttl_secs: 1800 }, is_exact: true,
            system_and_persona_tokens: 0, memory_and_telemetry_tokens: 0, chat_history_tokens: 0, agent_and_tool_tokens: 0,
          }],
        };
        await route.fulfill({ response, json: snapshot });
      });
      const page = await context.newPage();
      await page.goto(baseUrl);
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
      await selectSidebarProject(sidebar, workspace.project.name);
      await sidebar.getByRole("button", { name: session.title, exact: true }).click();
      const editor = page.getByRole("textbox", { name: "Message group chat" });
      await page.getByRole("region", { name: "Recovered Git branch" }).waitFor();
      await take(page, mobile ? "62-mobile-recovered-branch.png" : "61-recovered-branch.png",
        "Recovered executor branch", "Git recovery", mobile ? "Pixel 7" : "1440×900",
        "Decide whether to integrate changes from a saved off-branch executor turn.");
      await page.getByRole("region", { name: "What survived" }).getByText("Staged (1)", { exact: true }).click();
      await page.getByRole("region", { name: "Workspace checkpoint" }).waitFor();
      await take(page, mobile ? "66-mobile-git-handoff.png" : "65-git-handoff.png",
        "Git handoff and checkpoint", "Git recovery", mobile ? "Pixel 7" : "1440×900",
        "Inspect a failed handoff and decide whether to checkpoint existing workspace changes.");
      await editor.fill("@codex Review the publishing guide");
      await page.getByRole("region", { name: "Compact before resuming" }).waitFor();
      await take(page, mobile ? "64-mobile-compact-resume.png" : "63-compact-resume.png",
        "Compact before resuming", "Chat", mobile ? "Pixel 7" : "1440×900",
        "Choose how to resume a large context after a long idle period.");
    } finally {
      await context.close();
    }
  }
}

async function captureDraftControls(page, sidebar, mobile, viewport, take) {
  await page.route("**/api/import/sessions?*", async route => {
    const response = await route.fetch();
    const body = await response.json();
    for (const item of body.sessions) {
      item.cwd = "/workspace/docs";
      if (item.matched_project) item.matched_project.root_path = item.cwd;
      if (item.new_project_root) item.new_project_root = item.cwd;
    }
    await route.fulfill({ response, json: body });
  });
  await sidebar.getByRole("button", { name: "Import harness session" }).click();
  const modal = page.getByRole("dialog", { name: "Import harness session" });
  await modal.getByRole("button", { name: /Review the native fixture/ }).click();
  await modal.getByText("Native fixture history is ready.").waitFor();
  await page.evaluate(() => document.fonts.ready);
  await take(page, mobile ? "76-mobile-import.png" : "75-import.png", "Import a harness session", "Chat", viewport,
    "Preview the conversation before adding it to a project.");
  await page.keyboard.press("Escape");
  await modal.waitFor({ state: "hidden" });
  if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
  await sidebar.getByRole("button", { name: "New chat", exact: true }).click();
  if (mobile) await page.getByRole("button", { name: "Workspace actions", exact: true }).tap();
  else await page.getByRole("button", { name: "Usage and settings" }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await settings.getByRole("button", { name: "Session", exact: true }).click();
  await settings.getByRole("button", { name: /^Orchestrator @/ }).click();
  await page.getByRole("menuitem", { name: "@claude", exact: true }).waitFor();
  await take(page, mobile ? "78-mobile-draft.png" : "77-draft.png", "Choose a draft orchestrator", "Settings", viewport,
    "Select an available member and review session preferences before the first send.");
  await page.getByRole("menuitem", { name: "@claude", exact: true }).click();
  await page.keyboard.press("Escape");
  await settings.waitFor({ state: "hidden" });
  if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
}

async function captureReleaseWorkflows(browser, baseUrl, workspace, theme, take, includeMobile, devices) {
  const { session } = await apiJson(baseUrl, `/api/projects/${workspace.project.id}/sessions`, {
    method: "POST", body: JSON.stringify({ title: `Review the release notes (${theme})`, orchestrator_member: "codex" }),
  });
  for (const mobile of includeMobile ? [false, true] : [false]) {
    const viewport = mobile ? "Pixel 7" : "1440×900";
    const context = await browser.newContext({
      ...(mobile ? devices["Pixel 7"] : { viewport: { width: 1440, height: 900 } }), deviceScaleFactor: 2, locale: "en-US",
    });
    try {
      await context.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
      await hideFixtureStoragePaths(context);
      await context.route(/\/api\/auth\/status(?:\?|$)/, async route => {
        const response = await route.fetch();
        await route.fulfill({ response, json: { ...await response.json(), preview_port_ranges: [{ start: 8010, end: 8010 }] } });
      });
      await context.route(`**/api/sessions/${session.id}?view=chat`, async route => {
        const response = await route.fetch();
        const snapshot = await response.json();
        const common = { session_id: session.id, chain_id: "review", parent_msg_id: null, turn_id: null, created_at: Date.now() };
        snapshot.messages = [
          { ...common, id: "demo-request", seq: 1, sender_kind: "user", sender_id: "user", recipients: [], kind: "text",
            content: "Review the new publishing guide and send your verdict to Codex.", metadata: {} },
          { ...common, id: "demo-pr", seq: 2, sender_kind: "system", sender_id: "git-broker", recipients: ["codex"], kind: "merge_notice",
            content: "@codex published a pull request from docs/publishing into main.",
            metadata: { git_published_pr: { url: "https://github.com/example/docs/pull/42" } } },
          { ...common, id: "demo-approved", seq: 3, sender_kind: "member", sender_id: "claude", recipients: ["codex"], kind: "text",
            content: "Approved. I checked the install steps and tested the links. [Open the guide](http://localhost:8010/)", metadata: { via: "mcp_chat_send_message" } },
        ];
        snapshot.hop_paused = { chain_id: "review", hops_used: 6, max_hops: 6, pending_targets: ["codex"], handoff: ["demo-approved", 3] };
        await route.fulfill({ response, json: snapshot });
      });
      const paused = "Claude usage API rate-limited. Checks paused until 12:20 UTC.";
      await context.route("**/api/quotas**", async route => {
        const response = await route.fetch();
        const body = await response.json();
        body.quotas = body.quotas.map(quota => quota.adapter_id !== "claude" ? quota : {
          ...quota, windows: [], window_5h_remaining_pct: null, weekly_remaining_pct: null,
          rate_limited_until: null, source: "unavailable", status_note: paused,
        });
        await route.fulfill({ response, json: body });
      });
      await context.route("**/api/adapters/*/version", route => route.fulfill({ json: { version: {
        installed: "0.120.0", published: "0.121.0", can_sign_in: true, can_upgrade: false,
        wrapper: { installed: "0.12.0", published: "0.13.0", can_upgrade: true, bundled_cli: true },
      } } }));
      const src = "/port-preview/8010/fixture/";
      await context.route(`**/api/sessions/${session.id}/ports/8010/open?**`, route => route.fulfill({ json: {
        status: "ready", src, expires_at: Date.now() + 60_000,
        provenance: { owner: "outside", member: "claude", checkout: "/workspace/docs", commit: "123456789abcdef123456789abcdef123456789a" },
      } }));
      await context.route(`**${src}`, route => route.fulfill({ contentType: "text/html",
        body: '<meta name="viewport" content="width=device-width"><style>body{font:16px/1.6 system-ui;margin:7%;max-width:40rem;color:#25354c}small{color:#126851;letter-spacing:.16em;font-weight:bold}h1{line-height:1.12}</style><small>PROJECT GUIDE</small><h1>Publishing a release</h1><p>Start with the release checklist. Verify the packages on each supported platform before creating the version tag.</p><hr><h2>Review the candidate</h2><ol><li>Check the release notes.</li><li>Test the upgrade path.</li><li>Review the installer and image digests.</li></ol>',
      }));
      const page = await context.newPage();
      await page.goto(baseUrl);
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
      await selectSidebarProject(sidebar, workspace.project.name);
      await captureDraftControls(page, sidebar, mobile, viewport, take);
      await sidebar.getByRole("button", { name: session.title, exact: true }).click();
      await page.getByRole("button", { name: "View posted handoff" }).waitFor();
      await page.getByRole("link", { name: "Open the guide" }).waitFor();
      await take(page, mobile ? "68-mobile-queued-review.png" : "67-queued-review.png", "Queued review and published PR", "Chat", viewport,
        "The owner can continue the existing handoff or stop the chain.");
      await page.getByRole("button", { name: /Context usage for/ }).click();
      await page.getByText(/Context usage · @/).waitFor();
      await take(page, mobile ? "80-mobile-context.png" : "79-context.png", "Context usage", "Chat", viewport,
        "Review the context total for a session member.");
      await page.getByRole("button", { name: /Context usage for/ }).press("Enter");
      await page.getByText(/Context usage · @/).waitFor({ state: "hidden" });
      await page.getByRole("link", { name: "Open the guide" }).click();
      await page.getByText(/Outside managed checkout/).waitFor();
      await page.frameLocator('iframe[title="Port 8010 preview"]').getByRole("heading", { name: "Publishing a release" }).waitFor();
      await take(page, mobile ? "70-mobile-demo.png" : "69-demo.png", "Demo checkout details", "Previews", viewport,
        "Check the serving checkout and commit before reviewing a Docker preview.");
      if (mobile) await page.getByRole("button", { name: "Toggle sidebar" }).tap();
      await page.getByRole("button", { name: "Usage and settings" }).click();
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      const dialog = page.getByRole("dialog", { name: "Settings", exact: true });
      await dialog.getByRole("button", { name: "Harnesses & models", exact: true }).click();
      const throttle = dialog.getByText(paused, { exact: true });
      await throttle.waitFor();
      await throttle.evaluate(note => note.scrollIntoView({ block: "center", behavior: "instant" }));
      await page.evaluate(() => document.fonts.ready);
      await take(page, mobile ? "74-mobile-claude-usage.png" : "73-claude-usage.png", "Claude usage check paused", "Settings", viewport,
        "The usage meter shows when checks can resume while Claude stays available for turns.");
      if (mobile) await dialog.getByRole("button", { name: "Back to Settings sections" }).click();
      await dialog.getByRole("button", { name: "About", exact: true }).click();
      await dialog.getByRole("button", { name: "Check all CLIs and ACP wrappers" }).click();
      const card = dialog.getByRole("heading", { name: "Codex", exact: true }).locator("..");
      const update = card.getByRole("button", { name: "Update ACP wrapper" });
      await update.waitFor();
      await update.evaluate(button => button.scrollIntoView({ block: "center", behavior: "instant" }));
      await page.evaluate(() => document.fonts.ready);
      await take(page, mobile ? "72-mobile-wrapper.png" : "71-wrapper.png", "CLI and ACP wrapper versions", "Settings", viewport,
        "Synthetic versions show the separate wrapper action and bundled CLI notice.");
    } finally {
      await context.close();
    }
  }
}

function simulateSafeAreas(page, { safeAreaTop = 59, safeAreaBottom = 34 }) {
  return page.addStyleTag({ content: `:root { --mh-safe-area-top: ${safeAreaTop}px; --mh-safe-area-bottom: ${safeAreaBottom}px; }` });
}

async function captureHeaderComparison(browser, baseUrl, workspace, theme, take, devices, args) {
  const viewport = { width: 390, height: 844 };
  const context = await browser.newContext({ ...devices["iPhone 15"], viewport, deviceScaleFactor: 1 });
  const clip = { x: 0, y: 0, width: viewport.width, height: 120 };
  let comparison;
  try {
    await context.addInitScript(value => localStorage.setItem("mh_theme", value), theme);
    const page = await context.newPage();
    await page.goto(baseUrl);
    await simulateSafeAreas(page, args);
    const sidebarToggle = page.getByRole("button", { name: "Toggle sidebar" });
    await sidebarToggle.click();
    const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });
    await selectSidebarProject(sidebar, workspace.project.name);
    await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).click();
    await page.getByRole("textbox", { name: "Message group chat" }).waitFor();
    await take(page, "safe-area-workspace.png", "Workspace safe areas", "iPhone safe areas", "390×844", "Workspace toolbar and composer with simulated insets.");
    const workspaceTop = await take(page, "workspace-top.png", "Workspace top", "iPhone header", "390×120", "Workspace and simulated top inset.", clip);
    await sidebarToggle.click();
    await take(page, "safe-area-drawer.png", "Drawer safe areas", "iPhone safe areas", "390×844", "Sidebar and scrim paint through both insets.");
    await take(page, "sidebar-top.png", "Sidebar top", "iPhone header", "390×120", "Sidebar drawer and top inset.", clip);
    await page.getByRole("button", { name: "Close sidebar" }).click();
    await page.getByRole("button", { name: "Workspace actions", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page.getByRole("dialog", { name: "Settings", exact: true }).waitFor();
    await take(page, "safe-area-settings.png", "Settings safe areas", "iPhone safe areas", "390×844", "Full-height Settings owns its top and bottom edges.");
    const settingsTop = await take(page, "settings-top.png", "Settings top", "iPhone header", "390×120", "Settings sheet and simulated top inset.", clip);
    await page.getByRole("button", { name: "Close settings" }).click();
    await page.getByRole("button", { name: "Workspace actions", exact: true }).click();
    await page.getByRole("button", { name: "Memory", exact: true }).click();
    await page.getByRole("dialog", { name: "Project memory" }).waitFor();
    await take(page, "safe-area-sheet.png", "Bottom sheet safe areas", "iPhone safe areas", "390×844", "Project Memory reaches the home-indicator area and the backdrop covers the workspace.");
    const offline = await context.newPage();
    await offline.addInitScript(() => Object.defineProperty(navigator, "onLine", { get: () => false }));
    await offline.goto(baseUrl);
    await simulateSafeAreas(offline, args);
    await offline.getByRole("status", { name: "Live connection" }).getByText("Live updates disconnected.").waitFor();
    await take(offline, "safe-area-connection-status.png", "Live connection status", "iPhone safe areas", "390×844", "An opaque panel separates the status bar from the connection message.");
    await offline.close();
    comparison = await browser.newPage({ viewport: { width: 780, height: 120 }, deviceScaleFactor: 1 });
    await comparison.setContent(`<body style="margin:0; display:flex"><img alt="Workspace" src="data:image/png;base64,${workspaceTop.toString("base64")}"><img alt="Settings" src="data:image/png;base64,${settingsTop.toString("base64")}"></body>`);
    await take(comparison, "header-comparison.png", "Workspace and Settings", "iPhone header", "780×120", "Workspace on the left and Settings on the right.");
  } finally {
    await comparison?.close();
    await context.close();
  }
}

async function captureTheme(browser, baseUrl, workspace, theme, outDir, multiTheme, includeMobile, devices, args) {
  const prefix = multiTheme ? `${theme}/` : "";
  const themeDir = multiTheme ? join(outDir, theme) : outDir;
  mkdirSync(themeDir, { recursive: true });
  if (multiTheme) {
    for (const file of readdirSync(themeDir)) {
      if (file.endsWith(".png")) rmSync(join(themeDir, file), { force: true });
    }
  }

  const shots = [];
  const simulatedPages = new WeakSet();
  const take = async (page, filename, title, category, viewport, description, clip) => {
    if (!args.headerComparison && (args.safeAreaTop !== undefined || args.safeAreaBottom !== undefined) && page.viewportSize()?.width < 640 && !simulatedPages.has(page)) {
      await simulateSafeAreas(page, args);
      simulatedPages.add(page);
    }
    const target = join(themeDir, filename);
    const image = await page.screenshot({ path: target, animations: "disabled", clip });
    shots.push({ file: `${prefix}${filename}`, title, category, theme, viewport, description });
    return image;
  };
  if (args.headerComparison) {
    await captureHeaderComparison(browser, baseUrl, workspace, theme, take, devices, args);
    return shots;
  }
  if (process.env.MH_SCREENSHOT_RELEASE_WORKFLOWS) {
    await captureReleaseWorkflows(browser, baseUrl, workspace, theme, take, includeMobile, devices);
    return shots;
  }
  if (process.env.MH_SCREENSHOT_GIT_RECOVERY) {
    await captureRecoveryAndCompaction(browser, baseUrl, workspace, theme, take, includeMobile, devices);
    return shots;
  }
  if (process.env.MH_SCREENSHOT_BASE_UPDATE) {
    await captureBaseUpdateTheme(browser, baseUrl, workspace, theme, take, includeMobile);
    return shots;
  }
  if (process.env.MH_SCREENSHOT_CONVERSATIONS) {
    await captureConversationTheme(browser, baseUrl, workspace, theme, take, includeMobile, devices);
    return shots;
  }
  if (process.env.MH_SCREENSHOT_MEMORY_REVIEW) {
    await captureMemoryReview(browser, baseUrl, workspace, theme, take, includeMobile, devices);
    return shots;
  }
  if (process.env.MH_SCREENSHOT_PLAN_REVIEW) {
    await capturePlanReview(browser, baseUrl, workspace, theme, take, includeMobile, devices);
    return shots;
  }
  if (process.env.MH_SCREENSHOT_CHAT_SURFACES) {
    await captureChatSurfaces(browser, baseUrl, workspace, theme, take, includeMobile, devices);
    return shots;
  }
  if (process.env.MH_SCREENSHOT_NOTIFICATIONS) {
    await captureNotifications(browser, baseUrl, workspace, theme, take, includeMobile, devices);
    return shots;
  }
  if (process.env.MH_SCREENSHOT_STORAGE_CACHES) {
    await captureStorageCaches(browser, baseUrl, workspace, theme, take, includeMobile, devices);
    return shots;
  }
  if (process.env.MH_SCREENSHOT_CHAT_MEDIA) {
    await captureChatMedia(browser, baseUrl, workspace, theme, take, includeMobile, devices);
    return shots;
  }

  // --- Desktop Captures (1440x900 @2x) ---
  const desktopContext = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    deviceScaleFactor: 2,
    locale: "en-US",
  });
  await desktopContext.addInitScript((selectedTheme) => {
    window.localStorage.setItem("mh_theme", selectedTheme);
  }, theme);
  await hideFixtureStoragePaths(desktopContext);

  const page = await desktopContext.newPage();
  try {
    await page.goto(baseUrl, { waitUntil: "networkidle" });
    const sidebar = page.getByRole("complementary", { name: "Workspace navigation" });

    // 01. Project with zero active chats — Files tab accessible read-only
    const openTabsNav = page.getByRole("navigation", { name: "Open tabs" });
    while ((await openTabsNav.getByRole("button", { name: /^Close /i }).count()) > 0) {
      await openTabsNav.getByRole("button", { name: /^Close /i }).first().click();
    }
    await selectSidebarProject(sidebar, workspace.starter.name);
    await sidebar.getByRole("button", { name: /^files$/i }).click();
    await sidebar.getByRole("button", { name: /^README\.md/ }).waitFor({ state: "visible" });
    await sidebar.getByRole("button", { name: /^README\.md/ }).click();
    await page.getByRole("button", { name: "Copy contents" }).waitFor({ state: "visible" });
    await page.waitForTimeout(250);
    await take(
      page,
      "01-empty-project-files.png",
      "Empty Project — Read-Only Files",
      "Chat & Files",
      "1440×900",
      "Opening a project with zero chats keeps the underline Files tab available and previews project files read-only.",
    );
    await openTabsNav.getByRole("button", { name: /Close README\.md tab/i }).click();
    await sidebar.getByRole("button", { name: /^chats$/i }).click();

    // Switch back to main demo project
    await selectSidebarProject(sidebar, workspace.project.name);
    await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).waitFor({ state: "visible" });
    await sidebar.getByRole("button", { name: workspace.primary.title, exact: true }).click();
    await openTabsNav.getByRole("button", { name: workspace.primary.title, exact: true }).waitFor({ state: "visible" });

    // Seed one user message + rich agent reply with TypeScript and untagged plain-text blocks
    const replyText = "Refined the Meta-Harness workbench controls and file header.";
    if ((await page.getByText(replyText, { exact: true }).count()) === 0) {
      const markdownReply = [
        replyText,
        "",
        "- Replaced native `<select>` elements with top-layer custom dropdowns",
        "- Unified Settings groups, help bubbles, and pill toggles",
        "",
        "```ts",
        "export const radius = '6px';",
        "```",
        "",
        "```",
        "raw build output without language label",
        "```",
      ].join("\n");
      await sendPrompt(page, `[MOCK:REPLY text="${markdownReply}"]`);
      await page.getByText(replyText, { exact: true }).waitFor({ state: "visible", timeout: 15_000 });
      await page.getByRole("button", { name: "Stop", exact: true }).waitFor({ state: "hidden", timeout: 15_000 });
      await page.getByText(/^Worked /).waitFor({ state: "visible", timeout: 15_000 });
    }
    await page.waitForTimeout(250);

    // 02. Chat Workspace & Sidebar
    await take(
      page,
      "02-chat-workspace.png",
      "Chat Workspace & Sidebar",
      "Chat & Files",
      "1440×900",
      "Underline Chats/Files tabs, compact Filter + New row, full TypeScript label, omitted label on raw block, and clean Worked toggle.",
    );

    // 03. Expanded Turn Steps
    const workedToggle = page.getByRole("button", { name: /^Worked / }).first();
    await workedToggle.click();
    await page.getByText(/Mock planning/i).first().waitFor({ state: "visible" });
    await page.waitForTimeout(200);
    await take(
      page,
      "03-chat-steps-expanded.png",
      "Expanded Turn Steps",
      "Chat & Files",
      "1440×900",
      "Turn activity timeline expanded to show thinking / tool trajectory steps cleanly without redundant 'Steps' button chrome.",
    );
    await workedToggle.click();

    // 04. Sidebar Files tab + File Editor mode
    await sidebar.getByRole("button", { name: /^files$/i }).click();
    await sidebar.getByRole("button", { name: /^README\.md/ }).waitFor({ state: "visible" });
    await sidebar.getByRole("button", { name: /^README\.md/ }).click();
    await page.getByRole("button", { name: "Edit file" }).waitFor({ state: "visible" });
    await page.getByRole("button", { name: "Edit file" }).click();
    await page.getByRole("button", { name: "Save", exact: true }).waitFor({ state: "visible" });
    await page.waitForTimeout(350);
    await take(
      page,
      "04-sidebar-files-and-edit.png",
      "Files Explorer & Inline Editor",
      "Chat & Files",
      "1440×900",
      "Sidebar Files tree alongside the single slim file breadcrumb toolbar in Monaco Edit mode (Save / Discard).",
    );
    await page.getByRole("button", { name: "Discard", exact: true }).click();

    // Return to Chats tab & main chat tab
    await sidebar.getByRole("button", { name: /^chats$/i }).click();
    await page.getByRole("navigation", { name: "Open tabs" })
      .getByRole("button", { name: workspace.primary.title, exact: true })
      .click();

    // 05. Side chats popover with custom Select open
    await page.getByRole("button", { name: "Side chats", exact: true }).click();
    const sideMenu = page.getByRole("region", { name: "Side chats", exact: true });
    await sideMenu.getByRole("combobox", { name: "New side chat agent" }).click();
    await page.waitForTimeout(150);
    await take(
      page,
      "05-side-chats-menu.png",
      "Side Chats Menu & Custom Select",
      "Overlays",
      "1440×900",
      "Side chats popover with themed custom Select listbox and full-width New side chat action.",
    );

    // 06. Side chat pane with no second top bar & merged Agent + Model menu
    await page.getByRole("option", { name: "@codex", exact: true }).click();
    await sideMenu.getByRole("button", { name: "New side chat" }).click();
    const sideRegion = page.getByRole("region", { name: "Side chat", exact: true });
    await sideRegion.getByText("Read-only", { exact: true }).waitFor({ state: "visible" });
    await sideRegion.getByRole("button", { name: "Model and reasoning effort" }).click();
    await sideRegion.getByRole("group", { name: "Side chat agent" }).waitFor({ state: "visible" });
    await page.waitForTimeout(200);
    await take(
      page,
      "06-side-chat-merged-menu.png",
      "Side Chat — Merged Agent & Model Menu",
      "Chat & Files",
      "1440×900",
      "Eliminated the redundant side-chat sub-header; switched agents directly inside the Composer Agent/Model popover with compact Read-only badge.",
    );
    await page.keyboard.press("Escape");

    // 07. Docked Diff Review
    await page.getByRole("button", { name: "Return to chat" }).click();
    await page.getByRole("button", { name: "Review & Promote" }).click();
    const changesRegion = page.getByRole("region", { name: "File changes" });
    await changesRegion.waitFor({ state: "visible" });
    await changesRegion.getByText(/Loading changes|Loading editor/i).waitFor({ state: "hidden", timeout: 15_000 }).catch(() => {});
    await changesRegion.locator(".monaco-diff-editor .view-lines").first().waitFor({ state: "visible", timeout: 15_000 });
    await page.waitForTimeout(350);
    await take(
      page,
      "07-diff-review.png",
      "Diff Review & Promote",
      "Workspace",
      "1440×900",
      "Docked diff review with custom Changed file Select, Checkbox controls, SearchInput filter, and Monaco diff editor.",
    );

    // 08. Desktop Top Bar Tab/Control Separation
    await page.getByRole("navigation", { name: "Open tabs" })
      .getByRole("button", { name: workspace.primary.title, exact: true })
      .click();
    await page.waitForTimeout(200);
    await take(
      page,
      "08-multi-tab-header.png",
      "Desktop Top Bar Separation",
      "Workspace",
      "1440×900",
      "Multi-tab desktop top bar showing clear border, gradient fade, and shadow separation between Open tabs and right controls.",
    );

    // 09. Web Shell tab
    await page.getByRole("button", { name: "Open shell" }).click();
    await page.locator(".xterm").first().waitFor({ state: "visible", timeout: 5_000 }).catch(() => {});
    await page.waitForTimeout(350);
    await take(
      page,
      "09-web-shell.png",
      "Integrated Web Shell",
      "Workspace",
      "1440×900",
      "Interactive PTY shell workspace tab with target selector and command controls.",
    );
    await page.getByRole("navigation", { name: "Open tabs" })
      .getByRole("button", { name: workspace.primary.title, exact: true })
      .click();

    // 10. Project memory modal
    await page.getByRole("button", { name: "Memory", exact: true }).click();
    await page.getByRole("dialog", { name: "Project memory", exact: true }).waitFor({ state: "visible" });
    await page.waitForTimeout(200);
    await take(
      page,
      "10-project-memory.png",
      "Project memory modal",
      "Overlays",
      "1440×900",
      "Searchable project facts and curated episodic memory viewer.",
    );
    await page.getByRole("button", { name: "Close memory" }).click();

    // 11. Sketchboard split view
    await page.getByRole("button", { name: /^Sketchboard(?: \d+)?$/ }).click();
    await page.getByRole("region", { name: /Sketchboard canvas/i }).waitFor({ state: "visible" });
    const dockSplitBtn = page.getByRole("button", { name: "Split Sketchboard beside chat" });
    if (await dockSplitBtn.isVisible()) {
      await dockSplitBtn.click();
      await page.getByRole("button", { name: "Close Sketchboard split" }).waitFor({ state: "visible" });
    }
    await page.waitForTimeout(300);
    await take(
      page,
      "11-sketchboard-split.png",
      "Sketchboard Split View",
      "Workspace",
      "1440×900",
      "Sketchboard docked beside chat with refined toolbar, search bar, cards, and custom checklist checkboxes.",
    );
    const closeSplit = page.getByRole("button", { name: "Close Sketchboard split" });
    if (await closeSplit.isVisible()) await closeSplit.click();

    // 12. Quick open (Ctrl+P)
    await page.keyboard.press("Control+p");
    await page.getByRole("dialog", { name: "Quick open" }).waitFor({ state: "visible" });
    await page.waitForTimeout(200);
    await take(
      page,
      "12-quick-open.png",
      "Quick open file modal",
      "Overlays",
      "1440×900",
      "Fuzzy workspace file opener (Ctrl+P).",
    );
    await page.keyboard.press("Escape");
    await page.getByRole("dialog", { name: "Quick open" }).waitFor({ state: "hidden" });

    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));

    // 13. Command Palette (Ctrl+K)
    await page.keyboard.press("Control+k");
    await page.getByRole("dialog", { name: "Command palette" }).waitFor({ state: "visible" });
    await page.waitForTimeout(150);
    await take(
      page,
      "13-command-palette.png",
      "Command Palette",
      "Overlays",
      "1440×900",
      "Command Palette with leading Search icon, action list, and Keyboard shortcuts entry.",
    );
    await page.keyboard.press("Escape");

    // 14. Workspace Usage & Settings Popover Menu
    await page.getByRole("button", { name: "Usage and settings" }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).waitFor({ state: "visible" });
    await page.waitForTimeout(150);
    await take(
      page,
      "14-workspace-menu.png",
      "Workspace Usage & Settings Menu",
      "Overlays",
      "1440×900",
      "Sidebar footer menu summarizing subscription quotas and workspace utilities.",
    );

    // 15. Settings -> Session (top)
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const settingsDialog = page.getByRole("dialog", { name: "Settings", exact: true });
    await settingsDialog.getByRole("button", { name: "Session", exact: true }).click();
    await page.waitForTimeout(200);
    await take(
      page,
      "15-settings-session.png",
      "Settings — Session (Top)",
      "Settings",
      "1440×900",
      "Grouped Settings navigation, Turn behavior card with custom Select & Switch, and compact Approval mode list.",
    );

    // 16. Settings -> Session -> Add custom persona & portaled Select
    await settingsDialog.locator(".overflow-y-auto").last().evaluate((el) => {
      el.scrollTop = el.scrollHeight;
    });
    const personaAdapter = settingsDialog.getByRole("combobox", { name: "Persona adapter" });
    await personaAdapter.scrollIntoViewIfNeeded();
    await personaAdapter.click();
    await page.waitForTimeout(150);
    await take(
      page,
      "16-settings-session-persona.png",
      "Settings — Add custom persona with selector",
      "Settings",
      "1440×900",
      "Add custom persona with labeled fields, right-aligned Add persona button, and top-layer custom Select floating above the dialog.",
    );
    await page.keyboard.press("Escape");

    // 17. Settings -> Harnesses & models
    await settingsDialog.getByRole("button", { name: "Harnesses & models", exact: true }).click();
    await settingsDialog.getByRole("heading", { name: "Installed harnesses" }).waitFor({ state: "visible" });
    await page.waitForTimeout(200);
    await take(
      page,
      "17-settings-harnesses.png",
      "Settings — Harnesses & models",
      "Settings",
      "1440×900",
      "Harness cards with Use live provider quota Switch, inline % calibration inputs, and custom Default model / Effort dropdowns.",
    );

    // 18. Settings -> Personas
    await settingsDialog.getByRole("button", { name: "Personas", exact: true }).click();
    await page.waitForTimeout(200);
    await take(
      page,
      "18-settings-personas.png",
      "Settings — Personas",
      "Settings",
      "1440×900",
      "Reusable persona templates across sessions and projects.",
    );

    // 19. Settings -> Skills
    await settingsDialog.getByRole("button", { name: "Skills", exact: true }).click();
    await page.waitForTimeout(200);
    await take(
      page,
      "19-settings-skills.png",
      "Settings — Skills",
      "Settings",
      "1440×900",
      "Workspace skill discovery, toggle switches, and installation.",
    );

    // 20. Settings -> Appearance (Themes + Monaco Editor Font Size)
    await settingsDialog.getByRole("button", { name: "Appearance", exact: true }).click();
    await settingsDialog.getByRole("heading", { name: "Code Editor" }).waitFor({ state: "visible" });
    await page.waitForTimeout(150);
    await take(
      page,
      "20-settings-appearance.png",
      "Settings — Appearance & Editor Font Size",
      "Settings",
      "1440×900",
      "Workspace Theme picker alongside the Code Editor font size control (10px–24px) and live preview.",
    );

    // 21. Settings -> Storage & data
    await settingsDialog.getByRole("button", { name: "Storage & data", exact: true }).click();
    const outputInventory = settingsDialog.getByRole("region", { name: "Build outputs", exact: true });
    await outputInventory.getByText(/^Build outputs ·/).waitFor();
    await take(
      page,
      "21-settings-storage.png",
      "Settings — Storage & data",
      "Settings",
      "1440×900",
      "Workspace footprint metrics and cache/archive cleanup actions.",
    );

    await settingsDialog.getByRole("button", { name: "Jobs", exact: true }).click();
    const newJob = settingsDialog.getByRole("button", { name: "New job", exact: true });
    await newJob.or(settingsDialog.getByRole("combobox", { name: "Scheduled job", exact: true })).waitFor();
    if (await newJob.isVisible()) {
      await newJob.click();
      const editor = page.getByRole("dialog", { name: "New scheduled job" });
      await editor.getByRole("textbox", { name: "What should happen?" }).fill("Review dependency updates");
      await editor.getByRole("button", { name: "Weekdays", exact: true }).click();
      await editor.getByText(/^Every weekday/).waitFor();
      await take(page, "27-settings-job-editor.png", "Settings — Scheduled job editor", "Settings", "1440×900",
        "A weekday job with the next three run times shown before saving.");
      await editor.getByRole("button", { name: "Create job", exact: true }).click();
      await settingsDialog.getByRole("heading", { name: "Review dependency updates" }).waitFor();
    }
    await take(page, "28-settings-jobs.png", "Settings — Scheduled jobs", "Settings", "1440×900",
      "Controls for scheduling a project job and reviewing its runs.");

    // 22. Keyboard shortcuts Cheatsheet
    await settingsDialog.getByRole("button", { name: "About", exact: true }).click();
    await settingsDialog.getByRole("button", { name: "View shortcuts" }).click();
    await page.getByRole("dialog", { name: "Keyboard shortcuts" }).waitFor({ state: "visible" });
    await page.waitForTimeout(150);
    await take(
      page,
      "22-keyboard-shortcuts.png",
      "Keyboard shortcuts Cheatsheet",
      "Overlays",
      "1440×900",
      "Grouped OS-aware keyboard shortcuts modal accessible from Settings -> About, Command Palette, or '?'.",
    );
    await page.getByRole("button", { name: "Close keyboard shortcuts" }).click();
  } finally {
    await desktopContext.close();
  }

  // --- Mobile Captures (390x844 @2x, touch) ---
  if (includeMobile) {
    const mobileContext = await browser.newContext({
      viewport: { width: 390, height: 844 },
      deviceScaleFactor: 2,
      hasTouch: true,
      isMobile: true,
      locale: "en-US",
    });
    await mobileContext.addInitScript((selectedTheme) => {
      window.localStorage.setItem("mh_theme", selectedTheme);
    }, theme);

    const mobilePage = await mobileContext.newPage();
    try {
      await mobilePage.goto(baseUrl, { waitUntil: "networkidle" });
      await mobilePage.getByRole("button", { name: "Toggle sidebar" }).tap();
      const drawer = mobilePage.getByRole("complementary", { name: "Workspace navigation" });
      await drawer.waitFor({ state: "visible" });

      // Ensure main demo project is selected
      await selectSidebarProject(drawer, workspace.project.name);
      await drawer.getByRole("button", { name: workspace.primary.title, exact: true }).waitFor({ state: "visible" });
      await drawer.getByRole("button", { name: workspace.primary.title, exact: true }).click();
      await mobilePage.getByRole("textbox", { name: "Message group chat" }).waitFor({ state: "visible" });
      await mobilePage.waitForTimeout(250);

      // 23. Mobile Chat with roomy folded top bar
      await take(
        mobilePage,
        "23-mobile-chat.png",
        "Mobile Chat & Folded Top Bar",
        "Mobile",
        "390×844",
        "Spacious mobile tab strip with secondary actions folded into the top-right overflow trigger.",
      );

      // 24. Mobile Workspace Actions Menu Open
      await mobilePage.getByRole("button", { name: "Workspace actions", exact: true }).tap();
      await mobilePage.getByRole("region", { name: "Workspace actions menu" }).waitFor({ state: "visible" });
      await mobilePage.waitForTimeout(150);
      await take(
        mobilePage,
        "24-mobile-actions-menu.png",
        "Mobile Workspace Actions Menu",
        "Mobile",
        "390×844",
        "Folded mobile header overflow menu exposing Review & Promote, Shell, Memory, Sketchboard, Side chats, and Settings.",
      );
      await mobilePage.keyboard.press("Escape");

      // 25. Mobile Sidebar Drawer
      await mobilePage.getByRole("button", { name: "Toggle sidebar" }).tap();
      await drawer.waitFor({ state: "visible" });
      await mobilePage.waitForTimeout(200);
      await take(
        mobilePage,
        "25-mobile-sidebar.png",
        "Mobile Sidebar Drawer",
        "Mobile",
        "390×844",
        "Slide-over sidebar drawer with underline Chats/Files tabs and compact search + New toolbar.",
      );

      // 26. Mobile Settings
      await mobilePage.getByRole("button", { name: "Usage and settings" }).click();
      await mobilePage.getByRole("button", { name: "Settings", exact: true }).click();
      await mobilePage.getByRole("dialog", { name: "Settings", exact: true })
        .getByRole("button", { name: "Session", exact: true })
        .click();
      await mobilePage.waitForTimeout(200);
      await take(
        mobilePage,
        "26-mobile-settings.png",
        "Mobile Settings — Session",
        "Mobile",
        "390×844",
        "Settings detail view with full-width controls and a back button.",
      );
      await mobilePage.getByRole("button", { name: "Back to Settings sections" }).click();
      const mobileSettings = mobilePage.getByRole("dialog", { name: "Settings", exact: true });
      await mobileSettings.getByRole("button", { name: "Jobs", exact: true }).click();
      const mobileNewJob = mobileSettings.getByRole("button", { name: "New job", exact: true });
      await mobileNewJob.or(mobileSettings.getByRole("combobox", { name: "Scheduled job", exact: true })).waitFor();
      await take(mobilePage, "29-mobile-settings-jobs.png", "Mobile Settings — Scheduled jobs", "Mobile", "390×844",
        "Scheduled jobs in the mobile Settings detail view.");
      if (await mobileNewJob.isVisible()) {
        await mobileNewJob.click();
        const editor = mobilePage.getByRole("dialog", { name: "New scheduled job" });
        await editor.getByRole("textbox", { name: "What should happen?" }).fill("Review dependency updates");
        await editor.getByRole("button", { name: "Weekdays", exact: true }).click();
        await editor.getByText(/^Every weekday/).waitFor();
        await take(mobilePage, "30-mobile-settings-job-editor.png", "Mobile Settings — Scheduled job editor",
          "Mobile", "390×844", "The job editor sheet with a schedule preview and actions in the footer.");
      }
    } finally {
      await mobileContext.close();
    }
  }

  await captureRecoveryAndCompaction(browser, baseUrl, workspace, theme, take, includeMobile, devices);
  await captureReleaseWorkflows(browser, baseUrl, workspace, theme, take, includeMobile, devices);
  return shots;
}

function escapeHtml(text) {
  return String(text)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function buildGalleryHtml(manifest) {
  const categories = ["All", ...new Set(manifest.screenshots.map((s) => s.category || "Workspace"))];
  const filters = categories.map((cat, index) => `
    <button type="button" class="filter-pill ${index === 0 ? "active" : ""}" data-cat="${escapeHtml(cat)}" onclick="setCategory(this)">${escapeHtml(cat)}</button>`).join("");
  const cards = manifest.screenshots.map((shot, idx) => `
    <article class="card" data-category="${escapeHtml(shot.category || "Workspace")}">
      <button type="button" class="thumb-btn" onclick="openLightbox(${idx})">
        <img src="${escapeHtml(shot.file)}" alt="${escapeHtml(shot.title)}" loading="lazy" />
      </button>
      <div class="meta">
        <div class="meta-top">
          <h2>${escapeHtml(shot.title)}</h2>
          <div class="badges">
            <span class="badge">${escapeHtml(shot.category || "Workspace")}</span>
            <span class="badge">${escapeHtml(shot.theme)}</span>
            <span class="badge mono">${escapeHtml(shot.viewport)}</span>
          </div>
        </div>
        <p>${escapeHtml(shot.description)}</p>
        <div class="path mono">${escapeHtml(shot.file)}</div>
      </div>
    </article>`).join("\n");

  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Meta-Harness UI Review Gallery</title>
  <style>
    :root { color-scheme: dark; --bg: #090b10; --panel: #0e1219; --elev: #151b26; --line: rgba(148,163,184,0.18); --ink: #f1f5f9; --muted: #94a3b8; --brand: #6366f1; }
    * { box-sizing: border-box; }
    body { margin: 0; font-family: system-ui, -apple-system, sans-serif; background: var(--bg); color: var(--ink); padding: 24px; }
    header { max-width: 1440px; margin: 0 auto 24px; display: flex; flex-wrap: wrap; align-items: flex-end; justify-content: space-between; gap: 12px; border-bottom: 1px solid var(--line); padding-bottom: 16px; }
    h1 { margin: 0; font-size: 20px; }
    .sub { color: var(--muted); font-size: 13px; margin-top: 4px; }
    .filters { display: flex; flex-wrap: wrap; gap: 6px; }
    .filter-pill { border: 1px solid var(--line); background: var(--elev); color: var(--muted); border-radius: 6px; padding: 5px 10px; font-size: 12px; cursor: pointer; }
    .filter-pill.active { border-color: var(--brand); color: var(--ink); background: rgba(99,102,241,0.18); font-weight: 600; }
    .grid { max-width: 1440px; margin: 0 auto; display: grid; grid-template-columns: repeat(auto-fill, minmax(400px, 1fr)); gap: 18px; }
    .card[hidden] { display: none; }
    .card { border: 1px solid var(--line); border-radius: 10px; background: var(--panel); overflow: hidden; display: flex; flex-direction: column; }
    .thumb-btn { border: 0; padding: 0; background: #05070b; cursor: zoom-in; display: block; width: 100%; aspect-ratio: 16 / 10; overflow: hidden; }
    .thumb-btn img { width: 100%; height: 100%; object-fit: contain; display: block; }
    .meta { padding: 14px; display: flex; flex-direction: column; gap: 8px; flex: 1; }
    .meta-top { display: flex; align-items: flex-start; justify-content: space-between; gap: 8px; }
    .meta h2 { margin: 0; font-size: 14px; font-weight: 600; }
    .meta p { margin: 0; font-size: 12px; color: var(--muted); line-height: 1.45; }
    .badges { display: flex; flex-wrap: wrap; gap: 6px; flex-shrink: 0; }
    .badge { border: 1px solid var(--line); background: var(--elev); padding: 2px 6px; border-radius: 5px; font-size: 11px; color: var(--muted); white-space: nowrap; }
    .mono { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; }
    .path { font-size: 11px; color: #a5b4fc; margin-top: auto; }
    dialog { border: 1px solid var(--line); border-radius: 10px; background: var(--panel); color: var(--ink); max-width: 95vw; max-height: 94vh; padding: 12px; }
    dialog::backdrop { background: rgba(0, 0, 0, 0.82); }
    .lb-head { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin-bottom: 10px; }
    .lb-actions { display: flex; gap: 8px; }
    .lb-actions button { border: 1px solid var(--line); background: var(--elev); color: var(--ink); border-radius: 6px; padding: 5px 10px; font-size: 12px; cursor: pointer; }
    #lb-img { max-width: 100%; max-height: 82vh; display: block; margin: 0 auto; border-radius: 6px; }
  </style>
</head>
<body>
  <header>
    <div>
      <h1>Meta-Harness UI Review Gallery</h1>
      <div class="sub">Generated ${escapeHtml(manifest.generatedAt)} · Browser: ${escapeHtml(manifest.browser)} · ${manifest.screenshots.length} screenshots</div>
    </div>
    <div class="filters" aria-label="Filter by category">${filters}</div>
  </header>
  <main class="grid">${cards}</main>
  <dialog id="lightbox">
    <div class="lb-head">
      <strong id="lb-title"></strong>
      <div class="lb-actions">
        <button type="button" onclick="step(-1)">← Prev</button>
        <button type="button" onclick="step(1)">Next →</button>
        <button type="button" onclick="document.getElementById('lightbox').close()">Close</button>
      </div>
    </div>
    <img id="lb-img" alt="" />
  </dialog>
  <script>
    const items = ${JSON.stringify(manifest.screenshots.map((s) => ({ file: s.file, title: `${s.title} (${s.theme} · ${s.viewport})`, category: s.category || "Workspace" })))};
    let current = 0;
    let activeCategory = "All";
    function setCategory(button) {
      activeCategory = button.dataset.cat;
      document.querySelectorAll(".filter-pill").forEach((pill) => pill.classList.toggle("active", pill === button));
      document.querySelectorAll(".card").forEach((card) => {
        card.hidden = activeCategory !== "All" && card.dataset.category !== activeCategory;
      });
    }
    function render() {
      const item = items[current];
      document.getElementById("lb-title").textContent = item.title;
      const img = document.getElementById("lb-img");
      img.src = item.file;
      img.alt = item.title;
    }
    function openLightbox(idx) {
      current = idx;
      render();
      document.getElementById("lightbox").showModal();
    }
    function step(delta) {
      const visibleIndices = items.map((item, idx) => (activeCategory === "All" || item.category === activeCategory ? idx : -1)).filter((idx) => idx >= 0);
      if (!visibleIndices.length) return;
      const pos = visibleIndices.indexOf(current);
      current = pos < 0 ? visibleIndices[0] : visibleIndices[(pos + delta + visibleIndices.length) % visibleIndices.length];
      render();
    }
    document.addEventListener("keydown", (e) => {
      const lb = document.getElementById("lightbox");
      if (!lb.open) return;
      if (e.key === "ArrowLeft") step(-1);
      if (e.key === "ArrowRight") step(1);
    });
  </script>
</body>
</html>`;
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  if (args.build) {
    console.log("Building web assets and mh-test-fixture...");
    runCommand("npm", ["--prefix", "web", "run", "build"]);
    runCommand(process.execPath, ["scripts/cargo-cache.mjs", "build", "--locked", "--bin", "mh-test-fixture"]);
  }

  const executable = fixtureExecutablePath();
  if (!existsSync(executable)) {
    throw new Error(
      `Missing ${executable}. Build it first with:\n  npm --prefix web run build\n  node scripts/cargo-cache.mjs build --locked --bin mh-test-fixture\nor pass --build.`,
    );
  }

  const require = createRequire(join(root, "web", "package.json"));
  const playwright = require("playwright");

  const outDir = resolve(root, args.out);
  mkdirSync(outDir, { recursive: true });

  const themes = args.theme === "all" ? ALL_THEMES : [args.theme];
  const multiTheme = themes.length > 1;
  if (!multiTheme) {
    for (const file of readdirSync(outDir)) {
      if (file.endsWith(".png")) rmSync(join(outDir, file), { force: true });
    }
  }

  let browser;
  let server;
  const onSignal = () => {
    void Promise.resolve(browser?.close()).finally(() => server?.stop()).finally(() => process.exit(1));
  };
  process.on("SIGINT", onSignal);
  process.on("SIGTERM", onSignal);

  try {
    const launched = await launchBrowser(playwright, args.browser, args.headed);
    browser = launched.browser;
    console.log(`Capturing screenshots using ${launched.name}...`);
    const screenshots = [];
    for (const theme of themes) {
      server = await startFixtureServer(executable);
      console.log(`  Theme: ${theme} (${server.url})`);
      const workspace = await seedWorkspace(server.url, server.projectPath);
      const captured = await captureTheme(browser, server.url, workspace, theme, outDir, multiTheme, args.mobile, playwright.devices, args);
      screenshots.push(...captured);
      await server.stop();
      server = undefined;
    }

    const manifest = {
      generatedAt: new Date().toISOString(),
      browser: launched.name,
      themes,
      screenshots,
    };
    writeFileSync(join(outDir, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n", "utf8");
    writeFileSync(join(outDir, "index.html"), buildGalleryHtml(manifest), "utf8");
    console.log(`Saved ${screenshots.length} screenshots, manifest.json, and index.html to ${outDir}`);
  } finally {
    process.off("SIGINT", onSignal);
    process.off("SIGTERM", onSignal);
    await browser?.close().catch(() => {});
    await server?.stop().catch(() => {});
  }
}

main().catch((error) => {
  console.error(error instanceof Error ? error.stack ?? error.message : String(error));
  process.exit(1);
});
