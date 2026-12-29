import assert from "node:assert/strict";
import test from "node:test";
import BrowserShards, { distribute } from "./browser-shards.mjs";

const cases = Array.from({ length: 70 }, (_, i) => ({
  name: "[desktop-chromium] › sample.spec.ts › test " + i,
  seconds: i === 0 ? 55 : 5,
  platform: i % 7 === 0,
}));

test("runs each general test once and every platform test once per OS", () => {
  const shards = distribute(cases, 3, 2);
  assert.equal(shards.length, 6);
  for (const item of cases) {
    const indices = shards.flatMap((shard, i) => shard.names.includes(item.name) ? [i] : []);
    if (item.platform) assert.deepEqual(indices.map(index => Math.floor(index / 2)), [0, 1, 2]);
    else assert.equal(indices.length, 1);
  }
  assert.deepEqual(distribute([...cases].reverse(), 3, 2), shards);
});

test("balances by elapsed time and supports a full suite per OS", () => {
  const work = cases.map((item, i) => ({ ...item, seconds: i < 6 ? 45 : 4, platform: false }));
  const shards = distribute(work, 3, 2);
  for (const shard of shards) assert.ok(Math.abs(shard.seconds - 526 / 6) <= 4);
  const full = distribute(work, 1, 4);
  assert.deepEqual(full.flatMap(shard => shard.names).sort(), work.map(item => item.name).sort());
});

test("rejects ambiguous names, duplicate cases and invalid plans", () => {
  assert.throws(() => distribute([...cases, cases[1]], 3, 2));
  assert.throws(() => distribute([{ ...cases[1], name: "title\nline" }], 1, 1));
  assert.throws(() => distribute(cases, 0, 1));
  assert.throws(() => distribute(cases, 1, 0));
  assert.throws(() => distribute([], 3, 2));
});

test("a full run in three pairs of macOS shards covers every case once", () => {
  const full = distribute(cases, 1, 6);
  const waves = [0, 2, 4].map(start => full.slice(start, start + 2));
  assert.ok(waves.every(pair => pair.length === 2));
  assert.deepEqual(waves.flat(2).flatMap(shard => shard.names).sort(), cases.map(test => test.name).sort());
});

test("requires a first-attempt pass for every planned case", t => {
  const record = t.mock.method(console, "error", () => {});
  for (const [status, retry] of [["skipped", 0], ["passed", 1], ["interrupted", 0], ["passed", 0]]) {
    const reporter = new BrowserShards();
    reporter.valid = true;
    reporter.onTestEnd({ titlePath: () => ["sample"] }, { status, retry });
    if (retry === 0 && status === "passed") assert.equal(reporter.onEnd(), undefined);
    else assert.equal(reporter.onEnd().status, "failed");
  }
  assert.equal(record.mock.callCount(), 3);
});
