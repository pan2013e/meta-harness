const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { readFileSync } = require("node:fs");
const { runInNewContext } = require("node:vm");
const { test } = require("node:test");

const main = readFileSync(require.resolve("./main.cjs"), "utf8");
const preload = readFileSync(require.resolve("./preload.cjs"), "utf8");
const origin = "http://127.0.0.1:4410";

function launch(files = new Map()) {
  const app = Object.assign(new EventEmitter(), {
    isPackaged: false,
    getPath: () => __dirname,
    requestSingleInstanceLock: () => true,
    whenReady: () => new Promise(() => {}),
  });
  const handlers = new Map();
  const messages = [];
  const copied = [];
  let window;
  let menu;
  let notification;
  let trayDestroyed = false;
  const icon = { resize: () => icon };

  class BrowserWindow extends EventEmitter {
    constructor(options) {
      super();
      this.options = options;
      this.bounds = { x: options.x ?? 0, y: options.y ?? 0, width: options.width, height: options.height };
      this.webContents = Object.assign(new EventEmitter(), {
        setWindowOpenHandler() {},
        session: { setPermissionRequestHandler() {} },
        send: (channel, action) => messages.push({ channel, ...action }),
      });
      window = this;
    }
    getNormalBounds() { return this.bounds; }
    isDestroyed() { return false; }
    isFocused() { return false; }
    isMinimized() { return false; }
    isMaximized() { return this.maximized === true; }
    maximize() { this.maximized = true; }
    setAppDetails() {}
    setOverlayIcon() {}
    show() {}
    focus() {}
    loadURL() { return Promise.resolve(); }
  }

  class Tray extends EventEmitter {
    setToolTip() {}
    setContextMenu(value) { menu = value; }
    isDestroyed() { return trayDestroyed; }
    destroy() { trayDestroyed = true; }
  }

  class Notification extends EventEmitter {
    static isSupported() { return true; }
    show() { notification = this; }
  }

  const electron = {
    app, BrowserWindow, Tray, Notification,
    Menu: { buildFromTemplate: (items) => items },
    ipcMain: { handle: (channel, handler) => handlers.set(channel, handler) },
    nativeImage: { createFromPath: () => icon },
    screen: { getDisplayMatching: () => ({ workArea: { x: 0, y: 0, width: 1920, height: 1080 } }) },
    clipboard: { writeText: (text) => copied.push(text) },
  };
  runInNewContext(main + "\nbackendUrl = testOrigin; createWindow(testOrigin + '/'); startTray();", {
    __dirname, URL, clearTimeout, setTimeout,
    process: { platform: "win32" },
    testOrigin: origin,
    require(id) {
      if (id === "electron") return electron;
      if (id === "node:fs") return {
        readFileSync: (path) => files.get(path) ?? "",
        writeFileSync: (path, data) => files.set(path, data),
      };
      return require(id);
    },
  });
  window.emit("ready-to-show");
  const frame = { url: origin + "/", origin, parent: null };
  const event = { sender: window.webContents, senderFrame: frame };
  return {
    app, window, event, handlers, messages, copied,
    get menu() { return menu; },
    get notification() { return notification; },
    get trayDestroyed() { return trayDestroyed; },
  };
}

test("only the app document and main frame receive privileged IPC", async () => {
  const desktop = launch();
  const copy = desktop.handlers.get("meta-harness:copy-text");
  for (const frame of [
    { ...desktop.event.senderFrame, parent: {} },
    { ...desktop.event.senderFrame, url: origin + "/preview/sample" },
    { ...desktop.event.senderFrame, origin: "null" },
  ]) {
    await assert.rejects(copy({ ...desktop.event, senderFrame: frame }, "fixture"), /Clipboard access is unavailable/);
  }
  await copy(desktop.event, "fixture");
  assert.deepEqual(desktop.copied, ["fixture"]);

  for (const [isMainFrame, documentOrigin, pathname, permitted] of [
    [true, origin, "/", true], [false, origin, "/", false],
    [true, "null", "/", false], [true, origin, "/preview/sample", false],
  ]) {
    const exported = [];
    runInNewContext(preload, {
      process: { isMainFrame },
      window: { origin: documentOrigin, location: { pathname } },
      require: () => ({ contextBridge: { exposeInMainWorld: (name) => exported.push(name) } }),
    });
    assert.deepEqual(exported, permitted ? ["metaHarnessDesktop"] : []);
  }
});

test("window bounds and maximization survive a desktop relaunch", () => {
  const files = new Map();
  const first = launch(files);
  first.window.bounds = { x: 110, y: 150, width: 950, height: 760 };
  first.window.maximize();
  first.app.emit("before-quit", {});
  assert.equal(first.trayDestroyed, true);

  const second = launch(files);
  assert.deepEqual(second.window.bounds, first.window.bounds);
  assert.equal(second.window.isMaximized(), true);
});

test("tray and notification send workspace actions", () => {
  const desktop = launch();
  assert.equal(desktop.menu.some(({ label }) => label?.startsWith("Stop active turns")), false);
  desktop.handlers.get("meta-harness:activity")(desktop.event, 2, 0);
  desktop.menu.find(({ label }) => label === "New Quick Session").click();
  desktop.menu.find(({ label }) => label === "Stop active turns (2)").click();
  desktop.handlers.get("meta-harness:notify")(desktop.event, "Turn complete", "s_fixture");
  desktop.notification.emit("click");
  assert.deepEqual(desktop.messages, [
    { channel: "meta-harness:workspace-action", type: "quick" },
    { channel: "meta-harness:workspace-action", type: "stop" },
    { channel: "meta-harness:workspace-action", type: "navigate", sessionId: "s_fixture" },
  ]);
});
