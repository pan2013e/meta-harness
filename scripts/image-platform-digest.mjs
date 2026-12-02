// Select the native image from a digest-pinned registry response without discarding provenance.
import { readFileSync } from "node:fs";

const [arch, source] = process.argv.slice(2);
const digest = /^sha256:[a-f0-9]{64}$/;
if (!["amd64", "arm64"].includes(arch) || !digest.test(source)) throw new Error("Invalid image receipt");
const manifest = JSON.parse(readFileSync(0, "utf8"));
if (manifest.schemaVersion !== 2) throw new Error("Unsupported image manifest");
if (Array.isArray(manifest.manifests)) {
  const matches = manifest.manifests.filter(m => m.platform?.os === "linux" && m.platform.architecture === arch);
  if (matches.length !== 1 || !digest.test(matches[0].digest)) throw new Error("Expected exactly one native image for " + arch);
  console.log(matches[0].digest);
} else {
  if (!digest.test(manifest.config?.digest) || !Array.isArray(manifest.layers)) throw new Error("Incomplete native image manifest");
  console.log(source);
}
