import { spawn } from "node:child_process";
import { mkdtempDisposable } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

export async function checkHandshake(executable, args, { allowSignIn = false } = {}) {
  await using home = await mkdtempDisposable(join(tmpdir(), "mh-acp-probe-"));
  const child = spawn(executable, args, {
    cwd: home.path,
    env: {
      PATH: process.env.PATH,
      HOME: home.path,
      USERPROFILE: home.path,
      SystemRoot: process.env.SystemRoot,
      LANG: "C.UTF-8",
      AGY_CLI_DISABLE_AUTO_UPDATE: "true",
      AGY_CLI_NONINTERACTIVE_HEADLESS: "true",
    },
    stdio: ["pipe", "pipe", "inherit"],
    windowsHide: true,
  });
  const closed = new Promise(resolve => child.once("close", resolve));
  let ioError;
  child.on("error", error => { ioError = error; });
  child.stdin.on("error", error => { ioError = error; });
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
  const responses = lines[Symbol.asyncIterator]();
  let id = 0;
  const timeout = setTimeout(() => child.kill("SIGKILL"), 45_000);

  async function request(method, params) {
    const requestId = ++id;
    child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: requestId, method, params }) + "\n");
    for (;;) {
      const { value, done } = await responses.next();
      if (done) throw new Error(`${executable} stopped responding to ${method}`, { cause: ioError });
      const response = JSON.parse(value);
      if (response.jsonrpc !== "2.0") throw new Error(`${executable} returned invalid JSON-RPC`);
      if (response.id === requestId) return response;
      if (response.id !== undefined || typeof response.method !== "string") {
        throw new Error(`${executable} returned an unexpected message while handling ${method}`);
      }
    }
  }

  try {
    const initialized = await request("initialize", {
      protocolVersion: 1, clientInfo: { name: "meta-harness-package-check", version: "1" },
      clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, terminal: false },
    });
    if (initialized.error || initialized.result?.protocolVersion !== 1) {
      throw new Error(`${executable} did not initialize ACP v1`);
    }
    const session = await request("session/new", { cwd: home.path, mcpServers: [] });
    if (session.error) {
      if (allowSignIn && session.error.code === -32000 &&
          /^authentication required\.?$/i.test(session.error.message ?? "")) return "requires sign-in";
      throw new Error(`${executable} rejected session/new (${session.error.code})`);
    }
    if (typeof session.result?.sessionId !== "string" || !session.result.sessionId) {
      throw new Error(`${executable} returned no session ID`);
    }
    return "session opened";
  } finally {
    lines.close();
    child.stdin.destroy();
    child.kill("SIGKILL");
    await closed;
    clearTimeout(timeout);
  }
}

if (import.meta.main) {
  const codex = await checkHandshake("codex-acp", []);
  const claude = await checkHandshake("claude-agent-acp", []);
  const agy = await checkHandshake("agy", ["acp"], { allowSignIn: true });
  console.log(JSON.stringify({ codex, claude, agy }));
}
