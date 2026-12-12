import { readFileSync } from "node:fs";
import { join } from "node:path";

const resultsDirectory = process.argv[2];
const pins = JSON.parse(process.env.AGENT_PINS);
const architectures = ["amd64", "arm64"];
const results = architectures.map(arch => JSON.parse(readFileSync(join(resultsDirectory, `acp-${arch}.json`), "utf8")));
const formatPin = version => {
  if (typeof version !== "string" || !/^[0-9][a-zA-Z0-9.+-]*$/.test(version)) throw new Error("Invalid harness pin");
  return `\`${version}\``;
};
const resultText = (result, adapter) => {
  for (const [key, pin] of Object.entries(pins)) {
    if (key.endsWith("_VERSION") && result.versions?.[key] !== pin) throw new Error(`Untested harness pin for ${key}: ${pin}`);
  }
  const status = result[adapter];
  if (status === "session opened") return status;
  throw new Error(`Missing compatibility result for ${adapter}`);
};
const rows = [
  ["Codex", pins.CODEX_VERSION, formatPin(pins.CODEX_ACP_VERSION), "codex"],
  ["Claude Code", pins.CLAUDE_VERSION, formatPin(pins.CLAUDE_ACP_VERSION), "claude"],
  ["Antigravity", pins.AGY_VERSION, "`agy acp` (bundled)", "agy"],
];
console.log("### Docker harness compatibility at publication");
console.log();
console.log("| Harness | CLI | ACP launcher | Linux AMD64 | Linux ARM64 |");
console.log("| --- | --- | --- | --- | --- |");
for (const [name, version, launcher, adapter] of rows) {
  console.log(`| ${name} | ${formatPin(version)} | ${launcher} | ${results.map(result => resultText(result, adapter)).join(" | ")} |`);
}
console.log();
console.log("The offline check opens an ACP session for every harness. Codex and Antigravity use placeholder keys in disposable profiles with networking disabled.");
