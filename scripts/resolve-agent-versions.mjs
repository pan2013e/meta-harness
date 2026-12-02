// Resolve once per release so independently built architectures ship the same CLI versions.
const registry = "https://registry.npmjs.org";
const agyManifests = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests";
const stable = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;

async function json(url) {
  const res = await fetch(url, { signal: AbortSignal.timeout(30_000) });
  if (!res.ok) throw new Error("Version lookup failed for " + url + " (HTTP " + res.status + ")");
  return res.json();
}

async function npmVersion(name) {
  const { version } = await json(registry + "/" + name + "/latest");
  if (!stable.test(version)) throw new Error("Expected a stable npm release for " + name);
  return version;
}

async function agyManifest(arch) {
  const manifest = await json(agyManifests + "/linux_" + arch + ".json");
  const url = new URL(manifest.url);
  if (!stable.test(manifest.version) || !/^[a-f0-9]{128}$/.test(manifest.sha512) ||
      url.origin !== "https://storage.googleapis.com" || !url.pathname.startsWith("/antigravity-public/antigravity-cli/") ||
      !url.pathname.endsWith(".tar.gz") || url.search || url.hash || url.username || url.password) {
    throw new Error("Invalid Antigravity Linux release manifest for " + arch);
  }
  return manifest;
}

const [codex, codexAcp, claude, claudeAcp, amd, arm] = await Promise.all([
  npmVersion("@openai/codex"), npmVersion("@agentclientprotocol/codex-acp"),
  npmVersion("@anthropic-ai/claude-code"), npmVersion("@agentclientprotocol/claude-agent-acp"),
  agyManifest("amd64"), agyManifest("arm64"),
]);
if (amd.version !== arm.version) throw new Error("Google is rolling out different agy versions across architectures. Retry after rollout.");
console.log(JSON.stringify({
  CODEX_VERSION: codex, CODEX_ACP_VERSION: codexAcp, CLAUDE_VERSION: claude, CLAUDE_ACP_VERSION: claudeAcp,
  AGY_VERSION: amd.version, AGY_AMD64_URL: amd.url, AGY_AMD64_SHA512: amd.sha512,
  AGY_ARM64_URL: arm.url, AGY_ARM64_SHA512: arm.sha512,
}));
