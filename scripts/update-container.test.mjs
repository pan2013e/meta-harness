import assert from "node:assert/strict";
import { mkdtempDisposableSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { updateContainer } from "./update-container.mjs";

const image = "ghcr.io/pan2013e/meta-harness:1.4.0";
const previousId = "sha256:" + "1".repeat(64);
const candidateId = "sha256:" + "2".repeat(64);

function fixture(path, { next = candidateId, fail = false, abiTooOld = false } = {}) {
  const env = join(path, ".env");
  const settings = "MH_IMAGE=" + image + "\nMH_REMOTE_PORT=4411\n";
  writeFileSync(join(path, "compose.yaml"), "name: fixture\n");
  writeFileSync(env, settings);
  let running = previousId;
  let tagId = previousId;
  const pinned = new Map();
  const recreated = [];
  const docker = (args, { tag } = {}) => {
    if (args[0] === "inspect") {
      if (args.includes("--format")) return running;
      return JSON.stringify([{
        Image: previousId,
        Config: { Image: image, Labels: {
          "com.docker.compose.project.working_dir": realpathSync(path),
          "com.docker.compose.project.config_files": join(path, "compose.yaml"),
          "com.docker.compose.project": "fixture",
        } },
      }]);
    }
    if (args[0] === "pull") { tagId = next; return ""; }
    if (args[0] === "run") {
      assert.equal(args[args.length - 2], next);
      if (args.at(-1) === "container-preflight") {
        if (abiTooOld) throw new Error("Landlock ABI 6 is required");
        return "";
      }
      return "meta-harness 1.4.0";
    }
    if (args[0] === "image" && args[1] === "inspect") return tagId;
    if (args[0] === "image" && args[1] === "tag") {
      pinned.set(args[3], args[2]);
      return "";
    }
    if (args[0] === "compose") {
      if (args.includes("--services")) return "app\nshare";
      if (args.includes("ps")) return "app-container";
      if (args.includes("exec")) return "";
      if (args.includes("up")) {
        assert.deepEqual(args.slice(-2), ["app", "share"]);
        recreated.push(tag);
        running = tag === image ? tagId : pinned.get(tag);
        if (fail && tag === image) throw new Error("Candidate failed to start");
        return "";
      }
    }
    throw new Error("Unexpected Docker command: " + args.join(" "));
  };
  return { docker, recreated, pinned, running: () => running, tagId: () => tagId,
    assertSettings: () => assert.equal(readFileSync(env, "utf8"), settings) };
}

test("recreates the app and share helper when a pull changes an existing tag", async () => {
  using folder = mkdtempDisposableSync(join(tmpdir(), "mh-update-test-"));
  const run = fixture(folder.path);
  await updateContainer(folder.path, "1.4.0", run.docker);
  assert.deepEqual(run.recreated, [image]);
  assert.equal(run.running(), candidateId);
  run.assertSettings();
});

test("leaves the running services alone when the pulled image ID matches", async () => {
  using folder = mkdtempDisposableSync(join(tmpdir(), "mh-update-test-"));
  const run = fixture(folder.path, { next: previousId });
  await updateContainer(folder.path, "1.4.0", run.docker);
  assert.deepEqual(run.recreated, []);
  assert.equal(run.pinned.size, 0);
});

test("rollback restores the exact previous image while the version tag stays on the new image", async () => {
  using folder = mkdtempDisposableSync(join(tmpdir(), "mh-update-test-"));
  const run = fixture(folder.path, { fail: true });
  await assert.rejects(updateContainer(folder.path, "1.4.0", run.docker), /Candidate failed/);
  assert.equal(run.recreated.length, 2);
  assert.equal(run.pinned.get(run.recreated[1]), previousId);
  assert.equal(run.running(), previousId);
  assert.equal(run.tagId(), candidateId);
  run.assertSettings();
});

test("an unsupported Landlock ABI stops the update before replacement", async () => {
  using folder = mkdtempDisposableSync(join(tmpdir(), "mh-update-test-"));
  const run = fixture(folder.path, { abiTooOld: true });
  await assert.rejects(updateContainer(folder.path, "1.4.0", run.docker), /Landlock ABI 6 is required/);
  assert.deepEqual(run.recreated, []);
  assert.equal(run.pinned.size, 0);
  assert.equal(run.running(), previousId);
  run.assertSettings();
});
