import { execFileSync } from "node:child_process";
import { readFileSync, realpathSync, renameSync, statSync, unlinkSync, writeFileSync, openSync, closeSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";

const version = process.argv[2];
if (process.argv.length !== 3 || !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version ?? "")) {
  throw new Error("Usage: node scripts/update-container.mjs X.Y.Z (on the Docker host)");
}
const dir = realpathSync(fileURLToPath(new URL("../", import.meta.url)));
const envPath = join(dir, ".env");
const lock = join(dir, ".meta-harness-update.lock");
const image = "ghcr.io/pan2013e/meta-harness:" + version;

function docker(args, { tag, capture = false } = {}) {
  return execFileSync("docker", args, {
    cwd: dir, encoding: "utf8", env: tag ? { ...process.env, MH_IMAGE: tag } : process.env,
    stdio: ["ignore", capture ? "pipe" : "inherit", "inherit"], windowsHide: true,
  })?.trim() ?? "";
}

async function replace() {
  const original = readFileSync(envPath, "utf8");
  const id = docker(["compose", "ps", "--status", "running", "-q", "app"], { capture: true });
  if (!id) throw new Error("Start the existing Compose deployment before updating it.");
  const [current] = JSON.parse(docker(["inspect", id], { capture: true }));
  const labels = current.Config.Labels;
  if (realpathSync(labels["com.docker.compose.project.working_dir"]) !== dir) throw new Error("Run the helper from the active deployment.");
  const previous = current.Config.Image;
  if (!previous.startsWith("ghcr.io/pan2013e/meta-harness:")) throw new Error("The running service uses a custom image. Update it with its original Compose settings.");
  const compose = ["compose", "--project-directory", dir, "-p", labels["com.docker.compose.project"]];
  // Reuse the running app's files, including its loopback or Tailscale override.
  for (const path of labels["com.docker.compose.project.config_files"].split(",")) compose.push("-f", realpathSync(path));
  compose.push("--profile", "*");
  const running = docker([...compose, "ps", "--status", "running", "--services"], { capture: true }).split(/\r?\n/);
  const services = running.includes("share") ? ["app", "share"] : ["app"];
  const recreate = tag => docker([...compose, "up", "--no-build", "--no-deps", "--pull", "never", "--force-recreate", "-d", ...services], { tag });
  docker(["pull", image]);
  if (docker(["run", "--rm", "--network", "none", "--entrypoint", "meta-harness", image, "--version"], { capture: true }) !== "meta-harness " + version) {
    throw new Error("Image version check failed before replacement.");
  }
  const staged = envPath + "." + randomUUID();
  const assignment = /^MH_IMAGE=[^\r\n]*$/m;
  const updated = assignment.test(original) ? original.replace(assignment, "MH_IMAGE=" + image)
    : original.trimEnd() + "\nMH_IMAGE=" + image + "\n";
  writeFileSync(staged, updated, { flag: "wx", mode: statSync(envPath).mode & 0o777 });
  try {
    if (previous !== image) recreate(image);
    // Check authenticated-mode startup on the container loopback, independent of published host ports.
    const probe = `const tls=process.env.MH_REMOTE_TRANSPORT==="published-https";
      const req=require(tls?"https":"http").get({host:"127.0.0.1",port:4410,path:"/api/auth/status",rejectUnauthorized:false,timeout:2000},r=>{
        let b="";r.on("data",s=>b+=s);r.on("end",()=>{const s=JSON.parse(b);process.exit(r.statusCode===200&&s.remote&&s.required?0:1)})});
      req.on("error",()=>process.exit(1));req.on("timeout",()=>req.destroy());`;
    for (let attempt = 1; ; attempt++) {
      try { docker([...compose, "exec", "-T", "app", "node", "-e", probe], { tag: image, capture: true }); break; }
      catch (error) { if (attempt >= 30) throw error; await delay(1000); }
    }
    if (readFileSync(envPath, "utf8") !== original) throw new Error("Deployment settings changed during update.");
    renameSync(staged, envPath);
  } catch (error) {
    console.error("Replacement failed. Restoring " + previous);
    if (previous !== image) recreate(previous);
    throw error;
  } finally {
    try { unlinkSync(staged); } catch (error) { if (error.code !== "ENOENT") throw error; }
  }
  console.log("Running " + image + ". Check your browser-facing URL.");
}

let descriptor;
try {
  descriptor = openSync(lock, "wx", 0o600);
  await replace();
} finally {
  if (descriptor !== undefined) { closeSync(descriptor); unlinkSync(lock); }
}
