import { execFileSync } from "node:child_process";
import { readFileSync, realpathSync, renameSync, statSync, unlinkSync, writeFileSync, openSync, closeSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createHash, randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";

const repository = "ghcr.io/pan2013e/meta-harness";
const imageId = /^sha256:[a-f0-9]{64}$/;

function runDocker(dir, args, { tag, capture = false } = {}) {
  return execFileSync("docker", args, {
    cwd: dir, encoding: "utf8", env: tag ? { ...process.env, MH_IMAGE: tag } : process.env,
    stdio: ["ignore", capture ? "pipe" : "inherit", "inherit"], windowsHide: true,
  })?.trim() ?? "";
}

function preflight(docker, image) {
  docker(["run", "--rm", "--network", "none", "--read-only", "--cap-drop", "ALL",
    "--security-opt", "no-new-privileges", "--entrypoint", "meta-harness", image, "container-preflight"]);
}

export async function updateContainer(dir, version, docker = (args, options) => runDocker(dir, args, options)) {
  if (!/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version ?? "")) {
    throw new Error("Usage: node scripts/update-container.mjs X.Y.Z (on the Docker host)");
  }
  dir = realpathSync(dir);
  const envPath = join(dir, ".env");
  const lock = join(dir, ".meta-harness-update.lock");
  const image = repository + ":" + version;

  async function replace() {
    const original = readFileSync(envPath, "utf8");
    const id = docker(["compose", "ps", "--status", "running", "-q", "app"], { capture: true });
    if (!id) throw new Error("Start the existing Compose deployment before updating it.");
    const [current] = JSON.parse(docker(["inspect", "--type", "container", id], { capture: true }));
    const labels = current.Config.Labels;
    if (realpathSync(labels["com.docker.compose.project.working_dir"]) !== dir) throw new Error("Run the helper from the active deployment.");
    const previous = current.Config.Image;
    const previousId = current.Image;
    if (!previous.startsWith(repository + ":") && !previous.startsWith(repository + "@")) {
      throw new Error("The running service uses a custom image. Update it with its original Compose settings.");
    }
    if (!imageId.test(previousId)) throw new Error("Docker returned an invalid running image ID.");
    const compose = ["compose", "--project-directory", dir, "-p", labels["com.docker.compose.project"]];
    // Reuse the running app's files, including its loopback or Tailscale override.
    for (const path of labels["com.docker.compose.project.config_files"].split(",")) compose.push("-f", realpathSync(path));
    compose.push("--profile", "*");
    const running = docker([...compose, "ps", "--status", "running", "--services"], { capture: true }).split(/\r?\n/);
    const services = running.includes("share") ? ["app", "share"] : ["app"];
    const recreate = tag => docker([...compose, "up", "--no-build", "--no-deps", "--pull", "never", "--force-recreate", "-d", ...services], { tag });
    const localId = tag => docker(["image", "inspect", "--format", "{{.Id}}", tag], { capture: true });
    const runningId = tag => {
      const container = docker([...compose, "ps", "--status", "running", "-q", "app"], { tag, capture: true });
      return docker(["inspect", "--type", "container", "--format", "{{.Image}}", container], { capture: true });
    };

    docker(["pull", image]);
    const nextId = localId(image);
    if (!imageId.test(nextId)) throw new Error("Docker returned an invalid pulled image ID.");
    const changed = previousId !== nextId;
    if (docker(["run", "--rm", "--network", "none", "--entrypoint", "meta-harness", nextId, "--version"], { capture: true }) !== "meta-harness " + version) {
      throw new Error("Image version check failed before replacement.");
    }
    preflight(docker, nextId);
    // Pulling a mutable tag moves it away from the previous image. Keep one
    // local rollback reference per deployment instead of relying on that tag.
    const project = createHash("sha256").update(dir).digest("hex").slice(0, 24);
    const rollback = repository + ":local-rollback-" + project;
    if (changed) docker(["image", "tag", previousId, rollback]);

    const staged = envPath + "." + randomUUID();
    const assignment = /^MH_IMAGE=[^\r\n]*$/m;
    const updated = assignment.test(original) ? original.replace(assignment, "MH_IMAGE=" + image)
      : original.trimEnd() + "\nMH_IMAGE=" + image + "\n";
    writeFileSync(staged, updated, { flag: "wx", mode: statSync(envPath).mode & 0o777 });
    try {
      if (changed) recreate(image);
      // Check authenticated-mode startup on the container loopback, independent of published host ports.
      const probe = `const tls=process.env.MH_REMOTE_TRANSPORT==="published-https";
        const req=require(tls?"https":"http").get({host:"127.0.0.1",port:4410,path:"/api/auth/status",rejectUnauthorized:false,timeout:2000},r=>{
          let b="";r.on("data",s=>b+=s);r.on("end",()=>{const s=JSON.parse(b);process.exit(r.statusCode===200&&s.remote&&s.required?0:1)})});
        req.on("error",()=>process.exit(1));req.on("timeout",()=>req.destroy());`;
      for (let attempt = 1; ; attempt++) {
        try { docker([...compose, "exec", "-T", "app", "node", "-e", probe], { tag: image, capture: true }); break; }
        catch (error) { if (attempt >= 30) throw error; await delay(1000); }
      }
      if (runningId(image) !== nextId) throw new Error("The running container does not match the verified image.");
      if (readFileSync(envPath, "utf8") !== original) throw new Error("Deployment settings changed during update.");
      renameSync(staged, envPath);
    } catch (error) {
      if (changed) {
        console.error("Replacement failed. Restoring " + previousId);
        try {
          recreate(rollback);
          if (runningId(rollback) !== previousId) throw new Error("The previous image did not start.");
        } catch (restoreError) {
          throw new AggregateError([error, restoreError], "Replacement and rollback failed.");
        }
      }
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
}

if (import.meta.main ?? (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url))) {
  if (process.argv.length !== 3) throw new Error("Usage: node scripts/update-container.mjs preflight|X.Y.Z (on the Docker host)");
  const dir = fileURLToPath(new URL("../", import.meta.url));
  if (process.argv[2] === "preflight") {
    const docker = (args, options) => runDocker(dir, args, options);
    const config = JSON.parse(docker(["compose", "config", "--format", "json"], { capture: true }));
    const image = config.services?.app?.image;
    if (!image) throw new Error("Compose does not specify an image for the app service.");
    preflight(docker, image);
  } else {
    await updateContainer(dir, process.argv[2]);
  }
}
