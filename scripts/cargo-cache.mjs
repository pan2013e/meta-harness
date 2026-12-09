import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const checkout = fileURLToPath(new URL("../", import.meta.url));
const args = process.argv.slice(2);
if (args.length === 0 || args[0] === "--help") {
  console.log("Usage: node scripts/cargo-cache.mjs <cargo arguments | --show-stats | --stop-server>");
  process.exit(args.length === 0 ? 2 : 0);
}

// The first record is the main worktree. A source archive has no Git worktrees.
const worktrees = spawnSync("git", ["worktree", "list", "--porcelain", "-z"], {
  cwd: checkout,
  encoding: "utf8",
  windowsHide: true,
});
if (worktrees.error) throw worktrees.error;
const first = worktrees.stdout.split("\0", 1)[0];
const primary = worktrees.status === 0 && first.startsWith("worktree ") ? first.slice(9) : checkout;
const cacheDir = join(realpathSync.native(primary), ".sccache", "shared");
const cacheId = createHash("sha256").update(cacheDir).digest("hex").slice(0, 16);
const env = {
  ...process.env,
  CARGO_INCREMENTAL: "0",
  RUSTC_WRAPPER: "sccache",
  SCCACHE_DIR: cacheDir,
  SCCACHE_CACHE_SIZE: process.env.SCCACHE_CACHE_SIZE ?? "10G",
  SCCACHE_SERVER_PORT: String(49152 + (Number.parseInt(cacheId.slice(0, 4), 16) % 16384)),
};

// A separate server keeps a previously started global sccache from selecting its own cache.
if (process.platform === "linux") {
  env.SCCACHE_SERVER_UDS = `\\x00mh-sccache-${process.getuid()}-${cacheId}`;
} else if (process.platform === "darwin") {
  env.SCCACHE_SERVER_UDS = join(tmpdir(), `mh-sccache-${cacheId}.sock`);
}

const command = ["--show-stats", "--stop-server"].includes(args[0]) ? "sccache" : "cargo";
const result = spawnSync(command, args, { cwd: checkout, env, stdio: "inherit", windowsHide: true });
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
