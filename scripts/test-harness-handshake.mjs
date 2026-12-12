import { spawn } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

export function verifyCapabilities(executable, initialized, session) {
  const fail = reason => { throw new Error(`${executable} ACP compatibility check failed. ${reason}. Check staged CLI and wrapper versions before promotion.`); };
  const object = value => value !== null && typeof value === "object" && !Array.isArray(value);
  const caps = initialized.agentCapabilities;
  if (caps !== undefined && !object(caps)) fail("Invalid agentCapabilities");
  if (caps?.loadSession !== undefined && typeof caps.loadSession !== "boolean") fail("Invalid loadSession");
  for (const key of ["sessionCapabilities", "promptCapabilities"]) {
    if (caps?.[key] !== undefined && !object(caps[key])) fail(`Invalid ${key}`);
  }
  if (session.configOptions !== undefined && !Array.isArray(session.configOptions)) fail("Invalid configOptions");
  const options = session.configOptions ?? [];
  for (const option of options) {
    if (!option?.id || typeof option.id !== "string") fail("Missing config option id");
    if (option.type === "select" && !Array.isArray(option.options)) fail(`Invalid ${option.id} choices`);
  }
  const mode = options.find(option => option.category === "mode" || ["mode", "permissionMode"].includes(option.id));
  const choices = mode?.options?.flatMap(item => item.options ?? [item]).map(item => item.value)
    ?? session.modes?.availableModes?.map(item => item.id);
  const modes = { "codex-acp": [["read-only"], ["agent","auto"]], "claude-agent-acp": [["plan","read-only"], ["auto","acceptEdits","default"]] };
  if (choices && modes[executable]?.some(group => !group.some(id => choices.includes(id)))) {
    fail(`Required approval mode missing from ${JSON.stringify(choices)}`);
  }
}

export async function checkHandshake(executable, args, { fixtureEnv, prepare, authMethod } = {}) {
  const path = await mkdtemp(join(tmpdir(), "mh-acp-probe-"));
  await using home = {
    path,
    [Symbol.asyncDispose]() {
      return rm(path, { recursive: true, force: true, maxRetries: 5 });
    },
  };
  await prepare?.(home.path);
  // ACP launchers can leave SDK subprocesses using this profile.
  const processGroup = process.platform !== "win32";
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
      ...fixtureEnv,
    },
    stdio: ["pipe", "pipe", "inherit"],
    detached: processGroup,
    windowsHide: true,
  });
  const closed = new Promise(resolve => child.once("close", resolve));
  let ioError;
  child.on("error", error => { ioError = error; });
  child.stdin.on("error", error => { ioError = error; });
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
  const responses = lines[Symbol.asyncIterator]();
  let id = 0;
  const timeout = setTimeout(stopProbe, 45_000);

  function stopProbe() {
    if (processGroup && child.pid !== undefined) {
      try {
        process.kill(-child.pid, "SIGKILL");
      } catch (error) {
        if (error.code !== "ESRCH") throw error;
      }
    } else {
      child.kill("SIGKILL");
    }
  }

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
    if (authMethod) {
      if (!initialized.result.authMethods?.some(method => method.id === authMethod)) {
        throw new Error(`${executable} did not advertise the offline fixture's auth method`);
      }
      const auth = await request("authenticate", { methodId: authMethod });
      if (auth.error || !auth.result) throw new Error(`${executable} rejected offline fixture authentication`);
    }
    const session = await request("session/new", { cwd: home.path, mcpServers: [] });
    if (session.error) {
      throw new Error(`${executable} rejected session/new (${session.error.code})`);
    }
    if (typeof session.result?.sessionId !== "string" || !session.result.sessionId) {
      throw new Error(`${executable} returned no session ID`);
    }
    verifyCapabilities(executable, initialized.result, session.result);
    return "session opened";
  } finally {
    lines.close();
    child.stdin.destroy();
    stopProbe();
    await closed;
    clearTimeout(timeout);
  }
}

if (import.meta.main) {
  const harnessBin = process.env.MH_ACP_PROBE_BIN ?? "/usr/local/bin";
  const offlineEndpoint = "http://127.0.0.1:1";
  // These placeholders belong to throwaway profiles on a network-isolated
  // runner. No prompt or provider login is performed.
  const codex = await checkHandshake("codex-acp", [], {
    fixtureEnv: {
      CODEX_PATH: join(harnessBin, "codex"),
      CODEX_API_KEY: "fixture-key",
      OPENAI_BASE_URL: offlineEndpoint,
    },
    authMethod: "api-key",
  });
  const claude = await checkHandshake("claude-agent-acp", [], {
    fixtureEnv: { CLAUDE_CODE_EXECUTABLE: join(harnessBin, "claude") },
  });
  const agy = await checkHandshake("agy", ["acp", "--disable-telemetry"], {
    fixtureEnv: { GEMINI_API_KEY: "fixture-key", GOOGLE_GEMINI_BASE_URL: offlineEndpoint },
    async prepare(home) {
      const directory = join(home, ".gemini", "antigravity-cli");
      await mkdir(directory, { recursive: true });
      await writeFile(join(directory, "settings.json"), JSON.stringify({ modelProvider: "gemini" }));
    },
  });
  console.log(JSON.stringify({ codex, claude, agy }));
}
