const { contextBridge, ipcRenderer } = require("electron");

if (process.isMainFrame) {
  contextBridge.exposeInMainWorld("metaHarnessDesktop", {
    reconnect: () => ipcRenderer.invoke("meta-harness:reconnect"),
    installUpdate: (version) => ipcRenderer.invoke("meta-harness:install-update", version),
    readClipboard: (withImages) => {
      if (!navigator.userActivation.isActive) return Promise.reject(new Error("Choose Paste to read the clipboard."));
      return ipcRenderer.invoke("meta-harness:read-clipboard", withImages);
    },
    copyText: (text) => ipcRenderer.invoke("meta-harness:copy-text", text),
    windowsTitleBar: process.platform === "win32",
    windowsStore: Boolean(process.windowsStore),
    setTitleBarColors: (color, symbolColor) => ipcRenderer.invoke("meta-harness:title-bar-colors", color, symbolColor),
    selectProjectFolder: () => ipcRenderer.invoke("meta-harness:select-folder", "project"),
    selectSkillsFolder: () => ipcRenderer.invoke("meta-harness:select-folder", "skills"),
    notify: (body) => ipcRenderer.invoke("meta-harness:notify", body),
    checkProxy: () => ipcRenderer.invoke("meta-harness:check-proxy"),
    saveProxy: (value, allowUnreachable) => ipcRenderer.invoke("meta-harness:save-proxy", value, allowUnreachable),
  });
}
