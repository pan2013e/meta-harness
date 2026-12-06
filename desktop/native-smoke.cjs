const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawn } = require("node:child_process");

const root = path.resolve(__dirname, "..");
const backend = process.platform === "win32" ? "meta-harness.exe" : "meta-harness";
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "mh-native-app-"));
const desktop = path.join(scratch, "desktop");
const data = path.join(scratch, "data");
const userData = path.join(scratch, "profile");
const config = path.join(scratch, "config");
const workspaces = path.join(scratch, "workspaces");
for (const dir of [path.join(desktop, "staging"), path.join(scratch, "assets"), data, userData, config, workspaces]) {
  fs.mkdirSync(dir, { recursive: true });
}
for (const file of ["main.cjs", "preload.cjs"]) fs.copyFileSync(path.join(root, "desktop", file), path.join(desktop, file));
for (const file of ["icon.ico", "icon.png"]) fs.copyFileSync(path.join(root, "assets", file), path.join(scratch, "assets", file));
const staged = path.join(desktop, "staging", backend);
fs.copyFileSync(path.join(root, "target", "debug", backend), staged);
if (process.platform !== "win32") fs.chmodSync(staged, 0o700);
fs.writeFileSync(path.join(config, "harnesses.toml"),
  ["codex", "claude", "antigravity"].map(name => `[adapters.${name}]\nenabled = false\n`).join("\n"));
const inherited = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(MH_|GH_|ELECTRON_RUN_AS_NODE$|GITHUB_TOKEN$|OPENAI_API_KEY$|ANTHROPIC_API_KEY$|GOOGLE_API_KEY$)/i.test(name)));

function exercise() {
  const assert = require("node:assert/strict");
  const { app, BrowserWindow, Tray, Notification, dialog, screen } = require("electron");

  const fs = require("node:fs");
  const trace = phase => fs.appendFileSync(process.env.MH_SMOKE_TRACE, phase + "\n");
  trace("entered Electron main process");
  app.setPath("userData", process.env.MH_SMOKE_PROFILE);
  dialog.showErrorBox = (title, detail) => console.error("SMOKE: " + title + ": " + detail);
  let menu;
  let notification;
  const setMenu = Tray.prototype.setContextMenu;
  Tray.prototype.setContextMenu = function (value) {
    menu = value;
    return setMenu.call(this, value);
  };
  Notification.prototype.show = function () { notification = this; };
  require("./desktop/main.cjs");
  trace("loaded Meta-Harness main process");

  async function until(check, label) {
    const deadline = Date.now() + 45_000;
    while (Date.now() < deadline) {
      const result = await check();
      if (result) return result;
      await new Promise(resolve => setTimeout(resolve, 120));
    }
    throw new Error("Timed out waiting for " + label);
  }

  void app.whenReady().then(async () => {
    trace("Electron ready");
    const window = await until(() => BrowserWindow.getAllWindows()[0], "the real Electron BrowserWindow");
    trace("workspace window created");
    const page = window.webContents;
    const evaluate = (source) => page.executeJavaScript(source, true);
    await until(async () => {
      try { return await evaluate("Boolean(window.metaHarnessDesktop && document.querySelector('[aria-label=\"Open tabs\"]'))"); }
      catch { return false; }
    }, "the authenticated workspace and preload bridge");
    trace("workspace renderer and bridge ready");
    if (process.env.MH_SMOKE_PHASE === "restore") {
      console.log("SMOKE_RESULT " + JSON.stringify(window.getNormalBounds()));
      app.quit();
      return;
    }

    await evaluate("window.smokeActions = []; window.metaHarnessDesktop.onWorkspaceAction(action => window.smokeActions.push(action)); true");
    menu.items.find(item => item.label === "New Quick Session").click();
    await until(() => evaluate("window.smokeActions.some(action => action.type === 'quick')"), "the Quick Session tray action");

    await evaluate("window.metaHarnessDesktop.setActivity(2, 0)");
    menu.items.find(item => item.label === "Stop active turns (2)").click();
    await until(() => evaluate("window.smokeActions.some(action => action.type === 'stop')"), "the Stop All tray action");

    const id = await evaluate(`(async () => {
      const response = await fetch("/api/sessions", {
        method: "POST", headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ title: "Native smoke notification" }),
      });
      if (!response.ok) throw new Error("Creating the smoke session returned " + response.status);
      return (await response.json()).session.id;
    })()`);
    assert.equal(await evaluate("window.metaHarnessDesktop.notify('Native smoke fixture', " + JSON.stringify(id) + ")"), true);
    notification.emit("click");
    await until(() => evaluate("window.smokeActions.some(action => action.type === 'navigate' && action.sessionId === " + JSON.stringify(id) + ")"), "the native notification click action");
    await until(() => evaluate("Array.from(document.querySelectorAll('[aria-label=\"Open tabs\"] button')).some(tab => tab.innerText === 'Native smoke notification')"), "opening the linked session tab");

    const { x, y, width, height } = screen.getPrimaryDisplay().workArea;
    window.setBounds({ x: x + 60, y: y + 60, width: Math.min(920, width - 120), height: Math.min(720, height - 120) });
    console.log("SMOKE_RESULT " + JSON.stringify(window.getNormalBounds()));
    app.quit();
  }).catch(error => {
    console.error("SMOKE: " + error.message);
    process.exitCode = 1;
    app.quit();
  });
}

const entry = path.join(scratch, "entry.cjs");
fs.writeFileSync(entry, "(" + exercise.toString() + ")();\n");
const executable = require("electron");
function run(phase) {
  return new Promise((resolve, reject) => {
    const traceFile = path.join(scratch, phase + ".phases");
    const traceOutput = () => fs.existsSync(traceFile) ? fs.readFileSync(traceFile, "utf8").trim() : "No phase recorded.";
    const child = spawn(executable, ["--disable-gpu", entry], {
      cwd: scratch, windowsHide: true, stdio: ["ignore", "pipe", "pipe"],
      env: {
        ...inherited, MH_CONFIG_DIR: config, MH_DATA_DIR: data, MH_WORKSPACE_DIR: workspaces,
        MH_SMOKE_PHASE: phase, MH_SMOKE_TRACE: traceFile, MH_SMOKE_PROFILE: userData,
      },
    });
    let stdout = "", stderr = "";
    child.stdout.on("data", buffer => { stdout += buffer; });
    child.stderr.on("data", buffer => { stderr = (stderr + buffer).slice(-8000); });
    const timer = setTimeout(() => {
      child.kill();
      reject(new Error("Electron did not exit during " + phase + ". " + traceOutput() + " " + stderr));
    }, 80_000);
    child.once("error", error => {
      clearTimeout(timer);
      reject(error);
    });
    child.once("close", (code) => {
      clearTimeout(timer);
      const match = stdout.match(/^SMOKE_RESULT (\{.*\})$/m);
      if (code === 0 && match) resolve(JSON.parse(match[1]));
      else reject(new Error("Electron failed during " + phase + " (exit " + code + "). " + traceOutput() + " " + stderr));
    });
  });
}
(async () => {
  const before = await run("first");
  const after = await run("restore");
  assert.deepEqual(after, before);
  console.log("Native Electron smoke passed for window-bounds restoration, Quick Session, Stop All, and notification-linked session routing.");
})().catch(error => { console.error(error.message); process.exitCode = 1; });
