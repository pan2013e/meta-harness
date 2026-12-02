// Inventory packages actually installed in the runtime, including npm's bundled dependencies.
import { readFileSync, readdirSync, realpathSync } from "node:fs";
import { join } from "node:path";

const packages = new Map();
const seen = new Set();
function visit(directory) {
  const real = realpathSync(directory);
  if (seen.has(real)) return;
  seen.add(real);
  const { name, version } = JSON.parse(readFileSync(join(real, "package.json"), "utf8"));
  if (typeof name !== "string" || typeof version !== "string") throw new Error("Incomplete installed package metadata");
  const purl = "pkg:npm/" + name.split("/").map(encodeURIComponent).join("/") + "@" + encodeURIComponent(version);
  packages.set(purl, { type: "library", name, version, purl });
  scan(join(real, "node_modules"));
}
function scan(directory) {
  let entries;
  try { entries = readdirSync(directory, { withFileTypes: true }); }
  catch (e) { if (e.code === "ENOENT") return; throw e; }
  for (const entry of entries) {
    if (entry.name.startsWith(".") || (!entry.isDirectory() && !entry.isSymbolicLink())) continue;
    const folder = join(directory, entry.name);
    if (entry.name.startsWith("@")) {
      for (const child of readdirSync(folder, { withFileTypes: true })) {
        if (child.isDirectory() || child.isSymbolicLink()) visit(join(folder, child.name));
      }
    } else visit(folder);
  }
}
scan("/usr/local/lib/node_modules");
if (!packages.size) throw new Error("Runtime npm inventory is empty");
console.log(JSON.stringify({ bomFormat: "CycloneDX", specVersion: "1.6", version: 1, components: [...packages.values()] }));
