import { readFileSync } from "node:fs";

const tools = ["codex", "claude", "agy"];
const digest = /^sha256:[a-f0-9]{64}$/;

function layers(image) {
  if (image.schemaVersion !== 2 || !Array.isArray(image.layers) ||
      image.layers.some(layer => !digest.test(layer.digest))) {
    throw new Error("Invalid native container manifest");
  }
  return image.layers.map(layer => layer.digest);
}

export function verifyLayers(base, candidate, previous, unchanged = []) {
  const prefix = layers(base);
  if (!prefix.length) throw new Error("Expected a released application base");
  function toolLayers(image) {
    const all = layers(image);
    if (all.length !== prefix.length + tools.length ||
        prefix.some((layer, index) => layer !== all[index])) {
      throw new Error("The image does not preserve the released application base");
    }
    return all.slice(prefix.length);
  }
  const after = toolLayers(candidate);
  if (previous) {
    const before = toolLayers(previous);
    for (const tool of unchanged) {
      const index = tools.indexOf(tool);
      if (index < 0 || before[index] !== after[index]) {
        throw new Error("Expected unchanged layer for " + tool);
      }
    }
  }
}

if (import.meta.main) {
  const [base, candidate, previous, ...unchanged] = process.argv.slice(2);
  const json = file => JSON.parse(readFileSync(file, "utf8"));
  verifyLayers(json(base), json(candidate), previous ? json(previous) : null, unchanged);
}
