// Verify the actual fonts Chromium uses on a trusted, offline fixture.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

const sansAliases = ["system-ui", "-apple-system", "BlinkMacSystemFont", "Segoe UI", "Helvetica", "Arial"];
const cjk = [
  { lang: "zh-CN", alias: "PingFang SC", region: "SC", text: "简体中文" },
  { lang: "zh-TW", alias: "Microsoft JhengHei UI", region: "TC", text: "繁體中文" },
  { lang: "zh-HK", alias: "PingFang HK", region: "HK", text: "香港字體" },
  { lang: "ja", alias: "Hiragino Sans", region: "JP", text: "日本語" },
  { lang: "ko", alias: "Malgun Gothic", region: "KR", text: "한글" },
];
const fixture = `<!doctype html>
<meta charset="utf-8">
<title>Chromium font smoke test</title>
<p id="status">Loading</p>
${sansAliases.map((family, index) => `<p id="sans-${index}" style='font-family:"${family}"'>Browser font fixture</p>`).join("\n")}
${cjk.map(({ lang, alias, region, text }) => `<p id="cjk-${region}" lang="${lang}" style='font-family:"${alias}"'>${text}</p>`).join("\n")}
<p id="cjk-fallback" lang="zh-CN" style="font-family:system-ui">简体中文</p>
<p id="emoji" style="font:32px system-ui">🚀🧪</p>
<strong id="bold" style="font:700 24px system-ui,-apple-system,sans-serif;white-space:nowrap">Handoff v2.5.0: friction fixes</strong>
<p><strong id="app-bold" style='font:700 24px "Plus Jakarta Sans Variable","PingFang SC","Hiragino Sans GB","Microsoft YaHei UI","Noto Sans CJK SC",system-ui,-apple-system,sans-serif;white-space:nowrap'>Handoff v2.5.0: friction fixes</strong></p>
<script>document.querySelector("#status").textContent = "Browser fixture ready";</script>`;

const profile = await mkdtemp(join(tmpdir(), "chromium-profile-"));
const browser = spawn("chromium-headless-shell", [
  "--no-sandbox", "--disable-dev-shm-usage", "--no-first-run",
  `--user-data-dir=${profile}`, "--remote-debugging-pipe", "about:blank",
], { stdio: ["ignore", "ignore", "inherit", "pipe", "pipe"] });
const [input, output] = browser.stdio.slice(3);
const pending = new Map();
let id = 0;
let received = "";
const exited = new Promise((resolve) => {
  browser.once("error", resolve);
  browser.once("close", (code, signal) => resolve(new Error(`Chromium exited (${code ?? signal})`)));
  input.on("error", resolve);
  output.on("error", resolve);
});
output.setEncoding("utf8").on("data", (chunk) => {
  received += chunk;
  for (let index; (index = received.indexOf("\0")) !== -1;) {
    const { id, result, error } = JSON.parse(received.slice(0, index));
    received = received.slice(index + 1);
    const request = pending.get(id);
    if (request) {
      pending.delete(id);
      if (error) request.reject(new Error(error.message));
      else request.resolve(result);
    }
  }
});
function command(method, params = {}, sessionId) {
  const requestId = ++id;
  return new Promise((resolve, reject) => {
    pending.set(requestId, { resolve, reject });
    input.write(JSON.stringify({ id: requestId, method, params, sessionId }) + "\0");
  });
}

async function verify() {
  const { targetInfos } = await command("Target.getTargets");
  const page = targetInfos.find(({ type }) => type === "page");
  assert.ok(page, "Chromium did not open the fixture tab");
  const { sessionId } = await command("Target.attachToTarget", { targetId: page.targetId, flatten: true });
  const send = (method, params) => command(method, params, sessionId);
  await send("DOM.enable");
  await send("CSS.enable");
  const { frameTree } = await send("Page.getFrameTree");
  await send("Page.setDocumentContent", { frameId: frameTree.frame.id, html: fixture });
  const { result, exceptionDetails } = await send("Runtime.evaluate", {
    expression: `(async () => {
      await document.fonts.ready;
      const titles = [...document.querySelectorAll("strong")].map(bold => {
        const title = bold.firstChild;
        const spaceWidths = [];
        for (let index = 0; index < title.length; index++) {
          if (title.data[index] !== " ") continue;
          const range = new Range();
          range.setStart(title, index);
          range.setEnd(title, index + 1);
          spaceWidths.push(range.getBoundingClientRect().width);
        }
        return { id: bold.id, weight: Number(getComputedStyle(bold).fontWeight), spaceWidths };
      });
      const emoji = document.querySelector("#emoji");
      const canvas = document.createElement("canvas");
      const paint = canvas.getContext("2d");
      paint.font = getComputedStyle(emoji).font;
      paint.fillText(emoji.textContent, 0, 40);
      const pixels = paint.getImageData(0, 0, canvas.width, canvas.height).data;
      let hasColor = false;
      for (let index = 0; index < pixels.length; index += 4) {
        const r = pixels[index], g = pixels[index + 1], b = pixels[index + 2];
        if (pixels[index + 3] > 0 && Math.max(r, g, b) - Math.min(r, g, b) > 24) {
          hasColor = true;
          break;
        }
      }
      return {
        status: document.querySelector("#status").textContent,
        titles, hasColor,
      };
    })()`, awaitPromise: true, returnByValue: true,
  });
  assert.ok(!exceptionDetails, exceptionDetails?.exception?.description);
  const { status, titles, hasColor } = result.value;
  assert.equal(status, "Browser fixture ready");
  for (const { id, weight, spaceWidths } of titles) {
    assert.ok(weight >= 700 && spaceWidths.length === 3 && spaceWidths.every(width => width >= 2),
      `Bold title lost its word spacing (${id}): ${spaceWidths.join(", ")} px`);
    console.log(`${id} title spaces: ${spaceWidths.map(width => width.toFixed(2)).join(", ")} px`);
  }
  assert.ok(hasColor, "Chromium did not render color emoji");

  const { root } = await send("DOM.getDocument");
  async function checkFont(selector, label, expected, minimumGlyphs = 1) {
    const { nodeId } = await send("DOM.querySelector", { nodeId: root.nodeId, selector });
    assert.ok(nodeId, `Missing font sample ${selector}`);
    const { fonts } = await send("CSS.getPlatformFontsForNode", { nodeId });
    const used = fonts.filter(font => font.glyphCount > 0);
    assert.ok(used.length > 0 && used.every(font => expected.test(font.familyName))
      && used.reduce((count, font) => count + font.glyphCount, 0) >= minimumGlyphs,
    `${label} used unexpected glyphs: ${JSON.stringify(fonts)}`);
    console.log(`${label}: ${used.map(font => font.familyName).join(", ")}`);
  }
  const sans = /^(Liberation Sans|DejaVu Sans)$/;
  for (const [index, alias] of sansAliases.entries()) await checkFont(`#sans-${index}`, alias, sans);
  await checkFont("#bold", "Bold system title", sans);
  await checkFont("#app-bold", "Bold application title", /^(Liberation Sans|DejaVu Sans|Noto Sans CJK SC)$/);
  for (const { alias, region, text } of cjk) {
    await checkFont(`#cjk-${region}`, alias, new RegExp(`^Noto Sans CJK ${region}$`), text.length);
  }
  await checkFont("#cjk-fallback", "System CJK fallback", /^Noto Sans CJK /, 4);
  await checkFont("#emoji", "Color emoji", /^Noto Color Emoji$/, 2);
  console.log("Browser fixture ready.");
}

try {
  await Promise.race([verify(), exited.then(error => { throw error; })]);
} finally {
  const forceExit = setTimeout(() => browser.kill("SIGKILL"), 2000);
  try {
    await Promise.race([command("Browser.close"), exited]);
    await exited;
  } finally {
    clearTimeout(forceExit);
    input.destroy();
    output.destroy();
    await rm(profile, { recursive: true, force: true });
  }
}
