// Run on the Mac that owns the files. Both endpoints use ordinary user accounts.
import { execFileSync } from "node:child_process";
import { existsSync, realpathSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const cwd = fileURLToPath(new URL("../", import.meta.url));
const [selected, ...privatePaths] = process.argv.slice(2);
if (!selected) throw new Error("Usage: node scripts/share-workspace.mjs FOLDER [PRIVATE_PATH ...]");
const home = realpathSync(homedir());
const absolute = (p) => resolve(p === "~" ? home : p.startsWith("~/") ? resolve(home, p.slice(2)) : p);
const canonical = (p) => existsSync(p) ? realpathSync(p) : resolve(p);
const source = realpathSync(absolute(selected));
const within = (p, root) => {
  const rel = relative(root, p);
  return rel !== ".." && !rel.startsWith(".." + sep) && !isAbsolute(rel);
};
if (!statSync(source).isDirectory() || !within(source, home)) {
  throw new Error("Select your home directory or a project folder inside it.");
}
const homePart = relative(home, source).split(sep)[0];
const reserved = ["Library", "Applications", "bin", "AppData"];
if (homePart.startsWith(".") || reserved.some((name) => name.toLowerCase() === homePart.toLowerCase())) {
  throw new Error("That folder contains private host settings or programs.");
}

// Case-insensitive literal patterns also protect case-insensitive host filesystems.
function literal(path) {
  return [...path].map((c) => {
    if (/[a-z]/i.test(c)) return "[" + c.toLowerCase() + c.toUpperCase() + "]";
    return "*?[]{}\\".includes(c) ? "\\" + c : c;
  }).join("");
}
const privateNames = [".ssh", ".gnupg", ".aws", ".kube", ".docker", ".codex", ".claude", ".claude.json",
  ".gemini", ".antigravity", ".meta-harness", ".mutagen", ".git", ".hg", ".svn"];
const ignores = privateNames.map(literal);
if (source === home) ignores.push("/.*", ...reserved.map((name) => "/" + literal(name)));
for (const value of [
  cwd, ...privatePaths,
  ...["MH_CONFIG_DIR", "MH_DATA_DIR", "MH_WORKSPACE_DIR", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "GEMINI_CLI_HOME",
    "GEMINI_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"].map((k) => process.env[k]).filter(Boolean),
]) {
  const path = canonical(absolute(value));
  if (within(source, path)) throw new Error("The selection is inside a private directory.");
  if (within(path, source)) ignores.push("/" + literal(relative(source, path).split(sep).join("/")));
}
if (relative(home, source).split(sep).some((part) => privateNames.includes(part.toLowerCase()))) {
  throw new Error("The selection is inside a protected directory.");
}

const run = (bin, args) => execFileSync(bin, args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] }).trim();
run("mutagen", ["version"]);
if (!run("docker", ["compose", "ps", "--status", "running", "-q", "app"])) {
  throw new Error("Start the app with your chosen Compose configuration before sharing files.");
}
run("docker", ["compose", "--profile", "share", "up", "--no-deps", "-d", "share"]);
const id = run("docker", ["compose", "ps", "-q", "share"]);
const container = run("docker", ["inspect", "--format", "{{.Name}}", id]).replace(/^\//, "");
const name = "mh-" + container;
if (run("mutagen", ["sync", "list", "--label-selector", "workspace=" + container, "--template", "{{len .}}"]) !== "0") {
  throw new Error("A folder is already shared with this workspace. Inspect it with mutagen sync list.");
}
if (run("docker", ["exec", id, "find", "/workspace", "-mindepth", "1", "-maxdepth", "1", "-print", "-quit"])) {
  throw new Error("Start sharing with an empty workspace volume. Use a separate Compose project for a different source.");
}
run("mutagen", ["sync", "create", "--name", name, "--label", "workspace=" + container, "--mode", "two-way-safe",
  "--symlink-mode", "ignore", "--ignore-vcs", ...ignores.flatMap((p) => ["--ignore", '"' + p.replaceAll('"', '""') + '"']),
  source, "docker://node@" + container + "/workspace"]);
console.log("Sharing " + source + " with /workspace. Check initial synchronization with: mutagen sync monitor " + name);
