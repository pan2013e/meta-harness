import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { constants, copyFileSync, createReadStream, mkdtempDisposableSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";

const installerName = "meta-harness-desktop-macos-arm64.dmg";
const prefix = "meta-harness-update-macos-arm64-";
const maxImageSize = 512 * 1024 * 1024;
// Match the updater's 30-bit Zstandard window limit for verified delta images.
const deltaMemory = "--memory=1GiB";
const semver = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
const [version, filename] = process.argv.slice(2);
if (process.argv.length !== 4 || !semver.test(version) || basename(filename ?? "") !== installerName) {
  throw new Error("Usage: node scripts/prepare-macos-update.mjs X.Y.Z " + installerName);
}
const installer = resolve(filename);
const output = dirname(installer);
const repo = process.env.GITHUB_REPOSITORY ?? "pan2013e/meta-harness";

function run(program, args, capture = false) {
  return execFileSync(program, args, {
    encoding: "utf8", stdio: ["ignore", capture ? "pipe" : "ignore", "ignore"],
    timeout: program === "gh" ? 180_000 : 300_000,
  });
}

async function sha256(filename) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(filename)) hash.update(chunk);
  return hash.digest("hex");
}

function priorVersion(tag) {
  const prior = tag?.startsWith("v") ? tag.slice(1) : "";
  if (!semver.test(prior)) return null;
  const target = version.split(".").map(BigInt);
  for (const [index, part] of prior.split(".").map(BigInt).entries()) {
    if (part !== target[index]) return part < target[index] ? prior : null;
  }
  return null;
}

async function prepareDelta(scratch, target, fullSize, imageHash) {
  const previous = JSON.parse(run("gh", [
    "release", "view", "--repo", repo, "--json", "tagName,isDraft,isPrerelease,assets",
  ], true));
  const sourceVersion = priorVersion(previous.tagName);
  if (!sourceVersion || previous.isDraft || previous.isPrerelease) return;
  const fullName = /^meta-harness-update-macos-arm64-full-([1-9]\d{0,8})-([a-f0-9]{64})\.zst$/;
  const candidates = previous.assets.filter(asset => fullName.test(asset.name));
  if (candidates.length !== 1) return;
  const [asset] = candidates;
  const [, size, digest] = fullName.exec(asset.name);
  if (Number(size) > maxImageSize || !/^sha256:[a-f0-9]{64}$/.test(asset.digest)
      || asset.size <= 0 || asset.size > maxImageSize) return;

  run("gh", ["release", "download", previous.tagName, "--repo", repo, "--pattern", asset.name, "--dir", scratch]);
  const archive = join(scratch, asset.name);
  if (statSync(archive).size !== asset.size || "sha256:" + await sha256(archive) !== asset.digest) {
    throw new Error("The previous update archive did not match GitHub.");
  }
  const source = join(scratch, "previous.dmg");
  run("zstd", ["-qd", archive, "-o", source]);
  if (statSync(source).size !== Number(size) || await sha256(source) !== digest) {
    throw new Error("The previous installer did not match its release.");
  }
  const name = prefix + "from-" + sourceVersion + "-" + digest + ".zst";
  const delta = join(scratch, name);
  run("zstd", ["-q", "-6", deltaMemory, "--patch-from=" + source, target, "-o", delta]);
  if (statSync(delta).size > fullSize * 0.8) return;
  const reconstructed = join(scratch, "reconstructed.dmg");
  run("zstd", ["-qd", deltaMemory, "--patch-from=" + source, delta, "-o", reconstructed]);
  if (await sha256(reconstructed) !== imageHash) throw new Error("Delta verification failed.");
  copyFileSync(delta, join(output, name), constants.COPYFILE_EXCL);
  console.log("Prepared a verified macOS update delta from " + sourceVersion + ".");
}

using scratch = mkdtempDisposableSync(join(tmpdir(), "mh-macos-update-"));
try {
  // DMGs compress internal disk blocks, making patches to the published bytes large.
  // Patch the uncompressed, mountable image and compress the full download separately.
  const image = join(scratch.path, "installer.dmg");
  run("hdiutil", ["convert", installer, "-format", "UDRO", "-o", image]);
  const imageSize = statSync(image).size;
  if (!(imageSize > 0 && imageSize <= maxImageSize)) throw new Error("Installer image is too large.");
  const imageHash = await sha256(image);
  const name = prefix + "full-" + imageSize + "-" + imageHash + ".zst";
  const archive = join(scratch.path, name);
  run("zstd", ["-q", "-9", image, "-o", archive]);
  run("zstd", ["-q", "-t", archive]);
  const fullSize = statSync(archive).size;
  if (fullSize > maxImageSize) throw new Error("Update archive is too large.");
  copyFileSync(archive, join(output, name), constants.COPYFILE_EXCL);
  console.log("Prepared the full macOS update archive.");
  try {
    await prepareDelta(scratch.path, image, fullSize, imageHash);
  } catch {
    console.log("Could not generate a verified delta from the previous release. Keeping the full update archive.");
  }
} catch {
  console.log("Could not prepare macOS update archives. Keeping the standard DMG.");
}
