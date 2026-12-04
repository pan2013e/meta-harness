// Run via docker exec in a disposable test image. This process is a harmless
// same-UID signal target outside both the Web Shell and brokered command domains.
import assert from "node:assert/strict";

const tls = process.env.MH_REMOTE_TRANSPORT === "published-https";
const base = (tls ? "https" : "http") + "://127.0.0.1:4410";
const headers = { authorization: "Bearer " + process.env.MH_TEST_TOKEN, "Content-Type": "application/json" };
const page = await fetch(base);
const html = await page.text();
const policy = page.headers.get("content-security-policy") ?? "";
const nonce = policy.match(/'nonce-([a-f0-9]+)'/)?.[1];
assert.ok(nonce && policy.includes("'strict-dynamic'"), "release UI restricts scripts to its bootstrap");
assert.ok([...html.matchAll(/<script\b[^>]*>/g)].every(([tag]) => tag.includes('nonce="' + nonce + '"')));
const nextPage = await fetch(base + "/index.html");
assert.notEqual(nextPage.headers.get("content-security-policy"), policy);
await nextPage.body.cancel();
const entry = html.match(/<script\b[^>]*\bsrc="(\/assets\/[^"]+\.js)"/)?.[1];
assert.ok(entry, "release UI has an entry script");
const compressed = await fetch(base + entry, { headers: { "Accept-Encoding": "gzip" } });
const identity = await fetch(base + entry, { headers: { "Accept-Encoding": "identity" } });
assert.equal(compressed.headers.get("content-encoding"), "gzip");
assert.equal(identity.headers.get("content-encoding"), null);
assert.ok(Buffer.from(await compressed.arrayBuffer()).equals(Buffer.from(await identity.arrayBuffer())),
  "gzip and identity serve the same finalized UI script");
async function api(path, body) {
  const response = await fetch(base + "/api/" + path, { headers, method: body ? "POST" : "GET", body: body && JSON.stringify(body) });
  assert.equal(response.status, 200, path + ": " + response.status);
  return response.json();
}
const { session } = await api("sessions", { title: "Web shell fixture", members: [] });
const path = "sessions/" + session.id;
const probe = [
  "import os,signal,subprocess",
  "try: os.kill(" + process.pid + ",signal.SIGCONT)",
  "except PermissionError: pass",
  "else: raise SystemExit('outside signal unexpectedly allowed')",
  "child=subprocess.Popen(['sleep','15']); child.terminate(); child.wait(timeout=3)",
  "import tempfile,pathlib",
  "with tempfile.TemporaryDirectory() as tmp:",
  " root=pathlib.Path(tmp); (root/'a').mkdir(); (root/'b').mkdir(); (root/'a'/'one').touch(); (root/'a'/'one').rename(root/'b'/'two')",
  "print('SIGNAL_SCOPE_OK')",
].join("\n");
const command = "python3 -c \"import base64;exec(base64.b64decode('" + Buffer.from(probe).toString("base64") + "'))\"";
const result = await api(path + "/run-command", { command });
assert.equal(result.exit_code, 0, result.stderr);
assert.match(result.stdout, /SIGNAL_SCOPE_OK/);
const rustTools = [
  'test "$(rustc --print sysroot)" = /usr/local/lib/meta-harness-rust',
  "rustc --version",
  "cargo --version",
  "cargo fmt --version",
  "cargo clippy --version",
].join(" && ");
const socket = new WebSocket(base.replace("http","ws") + "/api/" + path + "/pty?cols=100&rows=24", { headers });
let output = "", cwd = "", sent = false;
try {
  await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error("Web PTY did not finish the prompt and isolation checks")), 20000);
    socket.onclose = () => { clearTimeout(timeout); reject(new Error("Web PTY closed early")); };
    socket.onmessage = event => {
      const msg = JSON.parse(event.data);
      if (msg.type === "cwd") cwd = msg.path;
      if (msg.type !== "output") return;
      output += msg.data;
      if (!sent && output.includes("\x1b]133;B;mh\x07")) {
        sent = true;
        socket.send(JSON.stringify({ type:"input", data: command + " && " + rustTools + " && mkdir -p one/two/three && cd one/two/three\r" }));
      }
      if (sent && output.includes("SIGNAL_SCOPE_OK") && output.includes("Integration/…/two/three")) {
        clearTimeout(timeout); resolve();
      }
    };
    socket.onerror = () => { clearTimeout(timeout); reject(new Error("Web PTY connection failed")); };
  });
} finally { socket.close(); }
assert.ok(cwd && output.includes("\x1b]9;9;" + cwd + "/one/two/three\x07"));
assert.doesNotMatch(output, /warning: setlocale/);
for (const tool of ["rustc", "cargo", "rustfmt", "clippy"]) {
  assert.match(output, new RegExp(`\\b${tool} \\d+\\.\\d+\\.\\d+`));
}
console.log("Web PTY prompt, UTF-8 startup, directory reporting, subprocess signal boundaries, and Rust tools verified.");
