import { createRequire } from "node:module";
import { createServer } from "node:http";

const playwright = createRequire(new URL("../web/package.json", import.meta.url))("playwright");
const server = createServer((_request, response) => response.end("offline fixture"));
await new Promise((resolve, reject) => server.once("error", reject).listen(0, "127.0.0.1", resolve));
try {
  for (const name of ["chromium", "firefox", "webkit"]) {
    const engine = playwright[name];
    let browser;
    try {
      browser = await engine.launch({ timeout: 15000 });
      const page = await browser.newPage();
      const response = await page.goto("http://127.0.0.1:" + server.address().port, { timeout: 5000 });
      if (!response?.ok() || !(await page.evaluate(() => navigator.onLine))) {
        throw new Error("Loopback or navigator.onLine unavailable");
      }
      console.log("PASS " + name + " launch, loopback and online state");
    } catch (error) {
      // The default headless Chromium shell can be installed without the full browser.
      if (!browser && error.message.includes("Executable doesn't exist at")) {
        console.log("UNAVAILABLE " + name + ": install Playwright browsers on a supported runner");
        continue;
      }
      console.error("FAIL " + name + ": " + error.message);
      process.exitCode = 1;
    } finally {
      await browser?.close();
    }
  }
} finally {
  server.close();
}
