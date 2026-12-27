import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

const version = process.argv[2];
assert.match(version ?? "", /^v\d+\.\d+\.\d+$/, "Pass a release tag such as v2.7.0");
const root = join("docs/media/screenshots", version);
const readme = readFileSync(join(root, "README.md"), "utf8");
for (const [, path] of readme.matchAll(/\]\(([^)]+)\)/g)) {
  if (!path.startsWith("https://")) readFileSync(join(root, path));
}
const themes = ["obsidian", "tokyo-night", "catppuccin", "daylight"];
for (const name of ["workbench", "base-update", "storage-caches", "notifications", "headers"]) {
  const dir = join(root, name);
  const { screenshots, browser } = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
  const html = readFileSync(join(dir, "index.html"), "utf8");
  if (name === "headers") assert.equal(browser, "webkit", "iPhone safe-area browser");
  const listed = screenshots.map(shot => shot.file);
  const actual = readdirSync(dir, { recursive: true }).filter(file => file.endsWith(".png"))
    .map(file => file.replaceAll("\\", "/"));
  assert.deepEqual(listed.sort(), actual.sort(), name + " inventory");
  let baseline;
  for (const theme of themes) {
    const shots = screenshots.filter(shot => shot.theme === theme);
    const files = shots.map(shot => shot.file.slice(theme.length + 1)).sort();
    baseline ??= files;
    assert.deepEqual(files, baseline, name + " theme coverage");
    if (name === "headers") {
      for (const view of ["workspace", "drawer", "settings", "sheet", "connection-status"]) {
        assert.ok(files.includes(`safe-area-${view}.png`), `${theme} missing ${view}`);
      }
    }
    const layouts = new Set();
    for (const { file } of shots) {
      assert.ok(file.startsWith(theme + "/") && html.includes(file), file);
      const png = readFileSync(join(dir, file));
      assert.equal(png.subarray(0, 8).toString("hex"), "89504e470d0a1a0a", file);
      assert.equal(png.subarray(-8, -4).toString(), "IEND", file);
      const width = png.readUInt32BE(16);
      const height = png.readUInt32BE(20);
      if (name === "headers" && file.includes("/safe-area-")) {
        assert.deepEqual([width, height], [390, 844], file);
      }
      layouts.add(width > height ? "desktop" : "mobile");
    }
    if (name !== "headers") assert.equal(layouts.size, 2, name + "/" + theme);
  }
  assert.equal(actual.length, themes.length * baseline.length);
  console.log(name + " verified " + actual.length + " screenshots");
}
