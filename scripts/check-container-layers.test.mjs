import assert from "node:assert/strict";
import test from "node:test";
import { verifyLayers } from "./check-container-layers.mjs";

const image = (...layers) => ({ schemaVersion: 2, layers: layers.map(ch => ({ digest: "sha256:" + ch.repeat(64) })) });

test("allows a single changed harness layer on the released app and system layers", () => {
  verifyLayers(image("1", "2"), image("1", "2", "3", "4", "6"), image("1", "2", "3", "4", "5"), ["codex", "claude"]);
});

test("rejects changes to the application base or to a harness that was unchanged", () => {
  assert.throws(() => verifyLayers(image("1", "2"), image("1", "8", "3", "4", "6")), /released application base/);
  assert.throws(() => verifyLayers(image("1", "2"), image("1", "2", "3", "7", "6"),
    image("1", "2", "3", "4", "5"), ["codex", "claude"]), /unchanged layer for claude/);
});
