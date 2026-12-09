import assert from "node:assert/strict";
import test from "node:test";
import { checkHandshake } from "./test-harness-handshake.mjs";

function agent(outcome, startSession = "") {
  return ["-e", `
    const lines = require("node:readline").createInterface({ input: process.stdin });
    lines.on("line", line => {
      const { id, method } = JSON.parse(line);
      if (method === "session/new") { ${startSession} }
      const body = method === "initialize" ? { result: { protocolVersion: 1 } } : ${JSON.stringify(outcome)};
      console.log(JSON.stringify({ jsonrpc: "2.0", id, ...body }));
    });
  `];
}

test("requires an ACP session ID after initialize", async () => {
  assert.equal(await checkHandshake(process.execPath, agent({ result: { sessionId: "test" } })), "session opened");
  await assert.rejects(checkHandshake(process.execPath, agent({ result: {} })), /no session ID/);
});

test("treats a sign-in response as a failed session when fixture authentication was not completed", async () => {
  const signIn = agent({ error: { code: -32000, message: "Authentication required" } });
  await assert.rejects(checkHandshake(process.execPath, signIn), /rejected session/);
});

if (process.platform !== "win32") {
  test("stops ACP descendants that hold the probe's stdout open", { timeout: 15_000 }, async () => {
    const launcher = agent({ result: { sessionId: "test" } }, `
      require("node:child_process").spawn(process.execPath, ["-e", "setTimeout(() => {}, 25000)"], {
        stdio: ["ignore", "inherit", "ignore"],
      });
    `);
    assert.equal(await checkHandshake(process.execPath, launcher), "session opened");
  });
}
