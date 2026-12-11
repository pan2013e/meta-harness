const { app, BrowserWindow, Menu, Notification, Tray, clipboard, dialog, ipcMain, nativeImage, screen, session, shell } = require("electron");
const { execFile, spawn } = require("node:child_process");
const { randomBytes } = require("node:crypto");
const { readFile } = require("node:fs/promises");
const { readFileSync, writeFileSync } = require("node:fs");
const { request } = require("node:http");
const { homedir } = require("node:os");
const { delimiter, join } = require("node:path");
const { createInterface } = require("node:readline");
const { promisify } = require("node:util");

let window;
let tray;
let windowStateTimer;
let activeTurns = 0;
let waitingCount = 0;
let backend;
let backendUrl;
let quitting = false;
let killTimer;
let forceExitTimer;
let startupTimer;
let preparingUpdate = false;
let updateDownloader;
let updateInstaller;
let configuredProxy;
let proxyNotUsed = false;
let browserProxyChange = Promise.resolve();

const windows = process.platform === "win32";
const titleBarHeight = 36;
const startupWindowColor = "#0e1219";
const privilegeRefusalCode = 77; // Shared with the native launcher.
const privilegeRefusal = "Run Meta-Harness as a standard user, without root or administrator privileges.";
const windowsAppId = "com.pan2013e.meta-harness";
const missingWindowsDependency = 0xc0000135;
const resources = app.isPackaged ? process.resourcesPath : __dirname;
const nativeBinary = join(resources, app.isPackaged ? "bin" : "staging", windows ? "meta-harness.exe" : "meta-harness");
const assets = app.isPackaged ? resources : join(__dirname, "..", "assets");
const icon = nativeImage.createFromPath(join(assets, "icon.png"));
const windowIconPath = join(assets, windows ? "icon.ico" : "icon.png");

function openWindow() {
  if (!window || window.isDestroyed() || quitting) return;
  if (window.isMinimized()) window.restore();
  window.show();
  window.focus();
}

function startTray() {
  tray = new Tray(icon.resize({ width: process.platform === "darwin" ? 18 : 24 }));
  tray.setToolTip("Meta-Harness");
  updateTray();
  tray.on("click", openWindow);
}

function workspaceAction(action) {
  if (!window || window.isDestroyed() || quitting) return;
  openWindow();
  window.webContents.send("meta-harness:workspace-action", action);
}

function updateTray() {
  if (!tray || tray.isDestroyed()) return;
  tray.setContextMenu(Menu.buildFromTemplate([
    { label: "Open Meta-Harness", click: openWindow },
    { label: "New Quick Session", click: () => workspaceAction({ type: "quick" }) },
    ...(activeTurns > 0 ? [{ label: `Stop active turns (${activeTurns})`, click: () => workspaceAction({ type: "stop" }) }] : []),
    { type: "separator" },
    { label: "Quit Meta-Harness", click: () => app.quit() },
  ]));
}

function updateAttention() {
  if (!window || window.isDestroyed()) return;
  const visibleCount = window.isFocused() ? 0 : waitingCount;
  if (process.platform === "darwin") app.setBadgeCount(visibleCount);
  if (windows) window.setOverlayIcon(visibleCount ? icon.resize({ width: 16, height: 16 }) : null,
    visibleCount ? "Meta-Harness is waiting for input" : "");
}

function windowStatePath() {
  return join(app.getPath("userData"), "window-state.json");
}

function readWindowState() {
  try {
    const { x, y, width, height, maximized } = JSON.parse(readFileSync(windowStatePath(), "utf8"));
    if (![x, y, width, height].every(Number.isSafeInteger) || width < 420 || height < 540) return {};
    const rect = { x, y, width, height };
    const area = screen.getDisplayMatching(rect).workArea;
    const overlapWidth = Math.min(x + width, area.x + area.width) - Math.max(x, area.x);
    const overlapHeight = Math.min(y + height, area.y + area.height) - Math.max(y, area.y);
    if (overlapWidth < 120 || overlapHeight < 120) return {};
    return { bounds: rect, maximized: maximized === true };
  } catch {
    return {};
  }
}

function persistWindowState() {
  clearTimeout(windowStateTimer);
  if (!window || window.isDestroyed() || window.isMinimized()) return;
  try {
    writeFileSync(windowStatePath(), JSON.stringify({ ...window.getNormalBounds(), maximized: window.isMaximized() }));
  } catch {
    // A read-only user data directory should not interfere with quitting.
  }
}

function showStartupError(error) {
  if (quitting) return;
  dialog.showErrorBox("Meta-Harness could not start", error.message);
  app.quit();
}

function openExternalHttp(url, localOrigin) {
  const target = URL.parse(url);
  if (target && ["https:", "http:"].includes(target.protocol) && target.origin !== localOrigin) {
    void shell.openExternal(target.href).catch(() => undefined);
  }
}

function createWindow(url) {
  const origin = new URL(url).origin;
  const windowState = readWindowState();
  window = new BrowserWindow({
    width: 1260,
    height: 840,
    ...windowState.bounds,
    minWidth: 420,
    minHeight: 540,
    icon: windowIconPath,
    show: false,
    autoHideMenuBar: true,
    title: "Meta-Harness",
    backgroundColor: startupWindowColor,
    ...(windows && {
      titleBarStyle: "hidden",
      titleBarOverlay: { color: startupWindowColor, symbolColor: "#f1f5f9", height: titleBarHeight },
    }),
    webPreferences: {
      preload: join(__dirname, "preload.cjs"),
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      webviewTag: false,
    },
  });
  if (windows && !process.windowsStore) {
    window.setAppDetails({ appId: windowsAppId, appIconPath: windowIconPath, appIconIndex: 0 });
  }
  const contents = window.webContents;
  contents.session.setSpellCheckerEnabled(false);
  contents.on("context-menu", (_event, params) => {
    const documentUrl = URL.parse(params.frameURL);
    if (!params.isEditable || !contents.session.isSpellCheckerEnabled() ||
        documentUrl?.origin !== origin || documentUrl.pathname !== "/") return;
    const suggestions = params.dictionarySuggestions.map((suggestion) => ({
      label: suggestion,
      click: () => contents.replaceMisspelling(suggestion),
    }));
    if (params.misspelledWord) suggestions.push({
      label: "Add to dictionary",
      click: () => contents.session.addWordToSpellCheckerDictionary(params.misspelledWord),
    });
    if (suggestions.length) suggestions.push({ type: "separator" });
    Menu.buildFromTemplate([...suggestions, { role: "cut" }, { role: "copy" }, { role: "paste" }])
      .popup({ window: BrowserWindow.fromWebContents(contents) });
  });
  window.webContents.setWindowOpenHandler(({ url }) => {
    openExternalHttp(url, origin);
    return { action: "deny" };
  });
  window.webContents.on("will-navigate", (event, target) => {
    const parsed = URL.parse(target);
    if (parsed?.origin !== origin || parsed.pathname !== "/") {
      event.preventDefault();
      openExternalHttp(target, origin);
    }
  });
  window.webContents.on("will-redirect", (event, target, _isInPlace, isMainFrame) => {
    const parsed = URL.parse(target);
    if (isMainFrame && (parsed?.origin !== origin || parsed.pathname !== "/")) {
      event.preventDefault();
    }
  });
  window.webContents.session.setPermissionRequestHandler((_contents, _permission, reply) => reply(false));
  window.once("ready-to-show", () => { if (windowState.maximized) window?.maximize(); openWindow(); });
  const scheduleStateSave = () => {
    clearTimeout(windowStateTimer);
    windowStateTimer = setTimeout(persistWindowState, 250);
  };
  for (const event of ["resize", "move", "maximize", "unmaximize"]) window.on(event, scheduleStateSave);
  window.on("focus", updateAttention);
  window.on("blur", updateAttention);
  window.on("close", (event) => {
    if (!quitting) {
      event.preventDefault();
      window.hide();
    }
  });
  window.on("closed", () => { window = null; });
  void window.loadURL(url).catch(showStartupError);
}

function fromMainWindow(event) {
  const frame = event.senderFrame;
  return window && !window.isDestroyed() && event.sender === window.webContents &&
    frame && !frame.parent && backendUrl && frame.origin === new URL(backendUrl).origin &&
    URL.parse(frame.url)?.pathname === "/";
}

function parseProxy(value) {
  const input = value.trim();
  let url;
  try { url = new URL(input.includes("://") ? input : `http://${input}`); } catch {
    throw new Error("Enter a valid proxy URL.");
  }
  if (!["http:", "https:", "socks5:", "socks5h:"].includes(url.protocol) || !url.hostname ||
      !["", "/"].includes(url.pathname) || url.search || url.hash) {
    throw new Error("Use an HTTP, HTTPS, or SOCKS5 proxy URL without a path.");
  }
  return url;
}

function proxySettingsPath() {
  return join(app.getPath("userData"), "network.json");
}

function nativeEnvironment() {
  if (proxyNotUsed) return { ...process.env, MH_OUTBOUND_PROXY_DIRECT: "1" };
  return configuredProxy ? { ...process.env, MH_OUTBOUND_PROXY: configuredProxy } : process.env;
}

async function loadProxySettings() {
  configuredProxy = undefined;
  try {
    const { proxy } = JSON.parse(await readFile(proxySettingsPath(), "utf8"));
    if (typeof proxy === "string" && proxy.trim()) configuredProxy = parseProxy(proxy).href;
  } catch (error) {
    if (error.code !== "ENOENT") console.warn("Could not read the desktop proxy setting.");
  }
}

async function applyBrowserProxy() {
  if (proxyNotUsed) {
    await session.defaultSession.setProxy({ mode: "direct" });
    return;
  }
  const explicit = configuredProxy || process.env.MH_OUTBOUND_PROXY;
  const all = process.env.ALL_PROXY || process.env.all_proxy;
  const sources = [
    ["http", explicit || process.env.HTTP_PROXY || process.env.http_proxy || all],
    ["https", explicit || process.env.HTTPS_PROXY || process.env.https_proxy || all],
  ];
  const rules = sources.flatMap(([scheme, value]) => {
    if (!value?.trim()) return [];
    try {
      const proxy = parseProxy(value);
      const protocol = proxy.protocol === "socks5h:" ? "socks5:" : proxy.protocol;
      return `${scheme}=${protocol}//${proxy.host}`;
    } catch {
      return [];
    }
  });
  if (rules.length) {
    const bypass = process.env.NO_PROXY || process.env.no_proxy;
    await session.defaultSession.setProxy({
      mode: "fixed_servers",
      proxyRules: rules.join(";"),
      proxyBypassRules: [bypass, "localhost", "127.0.0.1", "[::1]"].filter(Boolean).join(","),
    });
  } else {
    await session.defaultSession.setProxy({ mode: "system" });
  }
}

function backendProxyRequest(method, settings) {
  const address = new URL(backendUrl);
  const token = new URLSearchParams(address.hash.slice(1)).get("token");
  const body = settings ? JSON.stringify(settings) : undefined;
  return new Promise((resolve, reject) => {
    const req = request(new URL("/api/settings/proxy", address), {
      method,
      agent: false,
      headers: {
        Authorization: `Bearer ${token}`,
        ...(body && { "Content-Type": "application/json" }),
      },
    }, (response) => {
      let content = "";
      response.setEncoding("utf8");
      response.on("data", (data) => { content += data; });
      response.on("error", reject);
      response.on("end", () => {
        try {
          const value = JSON.parse(content);
          if (response.statusCode !== 200) throw new Error(value.error || "Could not update the proxy settings.");
          resolve(value);
        } catch (error) {
          reject(error);
        }
      });
    });
    req.on("error", reject);
    req.setTimeout(15000, () => req.destroy(new Error("The proxy check timed out.")));
    req.end(body);
  });
}

async function readClipboard(withImages) {
  if (withImages) {
    const formats = ["image/png", "image/jpeg", "image/gif", "image/webp"];
    for (const item of await clipboard.read()) {
      const type = formats.find((format) => item.types.includes(format));
      if (!type) continue;
      const blob = await item.getType(type);
      const limit = 5 * 1024 * 1024;
      if (blob.size > limit) return { type: "paste_error", message: "Each image must be at most 5 MiB." };
      const bytes = Buffer.from(await blob.arrayBuffer());
      const image = nativeImage.createFromBuffer(bytes);
      if (image.isEmpty()) continue;
      const png = type === "image/png" ? bytes : image.toPNG();
      return png.length > limit
        ? { type: "paste_error", message: "Each image must be at most 5 MiB." }
        : { type: "paste_image", data: png.toString("base64") };
    }
  }
  return { type: "paste", text: await clipboard.readText() };
}

function setTitleBarColors(event, color, symbolColor) {
  const hexColor = (value) => {
    if (typeof value !== "string" || !/^#(?:[\da-f]{3}|[\da-f]{6})$/i.test(value)) return null;
    return value.length === 4 ? "#" + value.slice(1).replace(/./g, (digit) => digit.repeat(2)) : value;
  };
  const background = hexColor(color);
  const foreground = hexColor(symbolColor);
  if (windows && fromMainWindow(event) && background && foreground) {
    window.setTitleBarOverlay({ color: background, symbolColor: foreground, height: titleBarHeight });
  }
}

async function prepareDesktopUpdate(event, version) {
  if (!app.isPackaged || !fromMainWindow(event)) {
    throw new Error("Updates must be started from the installed Meta-Harness app.");
  }
  if (process.windowsStore) throw new Error("Microsoft Store manages updates for this build.");
  if (typeof version !== "string" || !/^\d+\.\d+\.\d+$/.test(version)) {
    throw new Error("Invalid release version.");
  }
  if (preparingUpdate || quitting) throw new Error("Meta-Harness is already preparing to close.");
  preparingUpdate = true;
  try {
    const download = promisify(execFile)(nativeBinary, ["stage-desktop-update", "--version", version], {
      windowsHide: true,
      env: nativeEnvironment(),
      timeout: (process.platform === "darwin" ? 19 : 9) * 60 * 1000,
      maxBuffer: 64 * 1024,
    });
    updateDownloader = download.child;
    const { stdout } = await download;
    updateDownloader = null;
    if (quitting) return;
    const installer = JSON.parse(stdout.trim());
    if (typeof installer !== "string" || !installer) throw new Error("The update downloader returned no installer.");
    updateInstaller = installer;
    app.quit();
  } catch (error) {
    throw new Error(error.stderr?.trim() || error.message);
  } finally {
    updateDownloader = null;
    preparingUpdate = false;
  }
}

function startBackend() {
  const token = randomBytes(24).toString("hex");
  const env = { ...process.env, MH_DESKTOP_TOKEN: token, MH_DESKTOP_NETWORK_SETTINGS: proxySettingsPath() };
  if (process.platform === "darwin") {
    env.PATH = [env.PATH, "/opt/homebrew/bin", "/usr/local/bin", join(homedir(), ".local", "bin"), join(homedir(), ".cargo", "bin")]
      .filter(Boolean).join(delimiter);
  }
  backend = spawn(nativeBinary, [
    "--desktop-child", "--no-tray", "--no-open", "--bind", "127.0.0.1:0",
  ], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true, env });
  backend.stdin.on("error", () => undefined);
  let startupError = "";
  backend.stderr.setEncoding("utf8");
  backend.stderr.on("data", (chunk) => {
    if (!backendUrl) startupError = (startupError + chunk).slice(-4096);
  });
  backend.once("error", (error) => {
    clearTimeout(startupTimer);
    backend = null;
    showStartupError(error);
  });
  backend.once("close", (code, signal) => {
    backend = null;
    clearTimeout(startupTimer);
    clearTimeout(killTimer);
    clearTimeout(forceExitTimer);
    if (quitting) app.quit();
    else if (code === privilegeRefusalCode) showStartupError(new Error(privilegeRefusal));
    else if (windows && (code >>> 0) === missingWindowsDependency) {
      showStartupError(new Error("Windows could not load a runtime library required by the bundled backend (0xC0000135). Update or reinstall Meta-Harness."));
    } else {
      const reason = signal || `exit code ${code}`;
      const detail = startupError.trim();
      showStartupError(new Error(`The local backend stopped (${reason}).${detail ? "\n\n" + detail : ""}`));
    }
  });

  startupTimer = setTimeout(() => showStartupError(new Error("The local backend did not become ready.")), 30000);
  const output = createInterface({ input: backend.stdout });
  output.on("line", (line) => {
    const proxyLine = /^MH_PROXY (direct|enabled|automatic)$/.exec(line.trim());
    if (proxyLine) {
      proxyNotUsed = proxyLine[1] === "direct";
      if (backendUrl && !quitting) {
        browserProxyChange = browserProxyChange.then(async () => {
          await loadProxySettings();
          await applyBrowserProxy();
          await session.defaultSession.closeAllConnections();
        }).catch(() => console.warn("Could not update the desktop network route."));
      }
      return;
    }
    const match = /^MH_READY (http:\/\/127\.0\.0\.1:\d+)\/#token=([a-f0-9]+)$/.exec(line.trim());
    if (!match || match[2] !== token || backendUrl || quitting) return;
    backendUrl = String(match[1]) + "/#token=" + token;
    startupError = "";
    clearTimeout(startupTimer);
    void applyBrowserProxy().then(() => {
      if (quitting || !backend) return;
      startTray();
      createWindow(backendUrl);
    }).catch(showStartupError);
  });
}

if (process.getuid?.() === 0 || process.geteuid?.() === 0) {
  dialog.showErrorBox("Meta-Harness could not start", privilegeRefusal);
  app.exit(privilegeRefusalCode);
} else if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  ipcMain.handle("meta-harness:reconnect", async (event) => {
    if (!fromMainWindow(event)) throw new Error("Desktop reconnection requires the local workspace.");
    await window.loadURL(backendUrl);
  });
  ipcMain.handle("meta-harness:install-update", prepareDesktopUpdate);
  ipcMain.handle("meta-harness:read-clipboard", (event, withImages) => {
    if (!fromMainWindow(event) || typeof withImages !== "boolean") throw new Error("Clipboard access is unavailable.");
    return readClipboard(withImages);
  });
  ipcMain.handle("meta-harness:spell-check", (event, enabled) => {
    if (fromMainWindow(event) && typeof enabled === "boolean") event.sender.session.setSpellCheckerEnabled(enabled);
  });
  ipcMain.handle("meta-harness:copy-text", async (event, text) => {
    if (!fromMainWindow(event) || typeof text !== "string") throw new Error("Clipboard access is unavailable.");
    await clipboard.writeText(text);
  });
  ipcMain.handle("meta-harness:title-bar-colors", setTitleBarColors);
  ipcMain.handle("meta-harness:select-folder", async (event, purpose) => {
    if (!fromMainWindow(event) || !["project", "skills"].includes(purpose)) return null;
    const { canceled, filePaths } = await dialog.showOpenDialog(window, {
      title: purpose === "project" ? "Open Project Folder" : "Install Skills from Folder",
      properties: ["openDirectory"],
    });
    return canceled ? null : filePaths[0] ?? null;
  });
  ipcMain.handle("meta-harness:activity", (event, active, waiting) => {
    if (!fromMainWindow(event) || ![active, waiting].every((value) => Number.isSafeInteger(value) && value >= 0 && value <= 10_000)) return;
    const changed = activeTurns !== active;
    activeTurns = active;
    waitingCount = waiting;
    if (changed) updateTray();
    updateAttention();
  });
  ipcMain.handle("meta-harness:notify", (event, body, sessionId) => {
    if (!fromMainWindow(event) || !Notification.isSupported() || typeof body !== "string" || body.length > 200) return false;
    const notification = new Notification({ title: "Meta-Harness", body });
    notification.on("click", () => {
      if (typeof sessionId === "string" && /^[\w-]{1,64}$/.test(sessionId)) {
        workspaceAction({ type: "navigate", sessionId });
      } else openWindow();
    });
    notification.show();
    return true;
  });
  ipcMain.handle("meta-harness:check-proxy", (event) => {
    if (!fromMainWindow(event) || quitting) throw new Error("The desktop app is closing.");
    return backendProxyRequest("POST");
  });
  ipcMain.handle("meta-harness:save-proxy", (event, value, allowUnreachable) => {
    if (!fromMainWindow(event) || quitting) throw new Error("The desktop app is closing.");
    if (value !== null && (typeof value !== "string" || value.length > 2048)) throw new Error("Invalid proxy URL.");
    return backendProxyRequest("PUT", { proxy: value, allow_unreachable: allowUnreachable === true });
  });
  app.on("second-instance", openWindow);
  app.on("activate", openWindow);
  app.on("window-all-closed", () => undefined);
  app.on("before-quit", (event) => {
    quitting = true;
    persistWindowState();
    tray?.destroy();
    tray = null;
    updateDownloader?.kill();
    if (!backend) return;
    event.preventDefault();
    if (killTimer) return;
    backend.stdin.end();
    killTimer = setTimeout(() => {
      backend?.kill();
      forceExitTimer = setTimeout(() => {
        backend?.kill("SIGKILL");
        forceExitTimer = setTimeout(() => app.exit(1), 500);
      }, 2000);
    }, 7000);
  });
  app.on("will-quit", (event) => {
    if (!updateInstaller) return;
    event.preventDefault();
    const installer = updateInstaller;
    updateInstaller = null;
    void shell.openPath(installer).then((error) => {
      if (error) dialog.showErrorBox("Could not open the update installer", error);
    }).catch((error) => {
      dialog.showErrorBox("Could not open the update installer", error.message);
    }).finally(() => app.quit());
  });
  void app.whenReady().then(async () => {
    if (windows && !process.windowsStore) app.setAppUserModelId(windowsAppId);
    await loadProxySettings();
    if (!quitting) startBackend();
  }).catch(showStartupError);
}
