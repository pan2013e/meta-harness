(() => {
  const { previewPath, previewPort } = document.currentScript.dataset;
  const workspace = new URL(location.href);
  const loopbacks = new Set(["localhost", "127.0.0.1", "[::1]", "0.0.0.0"]);

  function localUrl(value) {
    const original = String(value);
    let url;
    try { url = new URL(original, location.href); } catch { return original; }
    if (!["http:", "https:", "ws:", "wss:"].includes(url.protocol)) return original;
    const socket = url.protocol === "ws:" || url.protocol === "wss:";
    const sameHost = url.hostname === workspace.hostname && (url.port === workspace.port || socket && url.port === previewPort);
    const demoHost = loopbacks.has(url.hostname) && url.port === previewPort;
    if (!sameHost && !demoHost) return original;
    if (!url.pathname.startsWith(`${previewPath}/`)) url.pathname = previewPath + url.pathname;
    if (demoHost || socket) {
      url.protocol = socket ? (workspace.protocol === "https:" ? "wss:" : "ws:") : workspace.protocol;
      url.host = workspace.host;
      url.port = workspace.port;
    }
    return url.href;
  }

  const originalFetch = window.fetch;
  window.fetch = function (input, options) {
    if (input instanceof Request) {
      const target = localUrl(input.url);
      return originalFetch.call(this, target === input.url ? input : new Request(target, input), options);
    }
    return originalFetch.call(this, localUrl(input), options);
  };

  const originalOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url, ...rest) {
    return originalOpen.call(this, method, localUrl(url), ...rest);
  };

  for (const name of ["WebSocket", "EventSource"]) {
    const Original = window[name];
    if (Original) window[name] = class extends Original {
      constructor(url, ...rest) { super(localUrl(url), ...rest); }
    };
  }

  const originalSet = Element.prototype.setAttribute;
  const urlAttributes = new Set(["action", "formaction", "href", "poster", "src"]);
  Element.prototype.setAttribute = function (name, value) {
    return originalSet.call(this, name, urlAttributes.has(name.toLowerCase()) ? localUrl(value) : value);
  };
  for (const [prototype, field] of [
    [HTMLImageElement.prototype, "src"], [HTMLScriptElement.prototype, "src"],
    [HTMLLinkElement.prototype, "href"], [HTMLAnchorElement.prototype, "href"],
    [HTMLMediaElement.prototype, "src"], [HTMLFormElement.prototype, "action"],
  ]) {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, field);
    if (descriptor?.set) Object.defineProperty(prototype, field, {
      ...descriptor, set(value) { descriptor.set.call(this, localUrl(value)); },
    });
  }
})();
