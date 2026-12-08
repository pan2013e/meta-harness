import assert from "node:assert/strict";
import test from "node:test";
import { checkHandshake } from "./test-harness-handshake.mjs";

function agent(outcome) {
  return ["-e", `
    const lines = require("node:readline").createInterface({ input: process.stdin });
    lines.on("line", line => {
      const { id, method } = JSON.parse(line);
      const body = method === "initialize" ? { result: { protocolVersion: 1 } } : ${JSON.stringify(outcome)};
      console.log(JSON.stringify({ jsonrpc: "2.0", id, ...body }));
    });
  `];
}

test("requires an ACP session ID after initialize", async () => {
  assert.equal(await checkHandshake(process.execPath, agent({ result: { sessionId: "test" } })), "session opened");
  await assert.rejects(checkHandshake(process.execPath, agent({ result: {} })), /no session ID/);
});

test("distinguishes a documented sign-in response from a protocol error", async () => {
  const signIn = agent({ error: { code: -32000, message: "Authentication required" } });
  await assert.rejects(checkHandshake(process.execPath, signIn), /rejected session/);
  assert.equal(await checkHandshake(process.execPath, signIn, { allowSignIn: true }), "requires sign-in");
  const broken = agent({ error: { code: -32000, message: "Internal failures" } });
  await assert.rejects(checkHandshake(process.execPath, broken, { allowSignIn: true }), /rejected session/);
});
