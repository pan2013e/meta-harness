import { readFileSync, writeFileSync } from "node:fs";
import { relative, sep } from "node:path";
import weights from "./browser-seconds.json" with { type: "json" };

// Give every OS its platform cases, then fill the remaining time with general cases.
export function distribute(cases, hosts, perHost) {
  if (![hosts, perHost].every(n => Number.isSafeInteger(n) && n > 0)) throw new Error("Invalid shard count");
  const shards = Array.from({ length: hosts * perHost }, () => ({ names: [], seconds: 0 }));
  const seen = new Set();
  function add(test, candidates) {
    const next = candidates.reduce((a, b) => a.seconds <= b.seconds ? a : b);
    next.names.push(test.name);
    next.seconds += test.seconds;
  }
  // Use the same tie break across operating systems, regardless of the runner locale.
  const ordered = [...cases].sort((a, b) => Number(b.platform) - Number(a.platform) ||
    b.seconds - a.seconds || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  for (const item of ordered) {
    if (!item.name || /[\r\n]/.test(item.name) || seen.has(item.name)) throw new Error("Ambiguous case " + item.name);
    seen.add(item.name);
    if (item.platform) {
      for (let i = 0; i < shards.length; i += perHost) add(item, shards.slice(i, i + perHost));
    } else add(item, shards);
  }
  if (shards.some(s => !s.names.length)) throw new Error("Empty browser shard");
  return shards;
}

// Allocate the same cases to each host regardless of its worker count. Only
// repartition that host's cases when its runner count differs from the plan.
export function planHost(cases, hosts, index, parts) {
  if (!Number.isSafeInteger(index) || index < 0 || index >= hosts) throw new Error("Invalid browser host");
  if (hosts === 1) return distribute(cases, 1, parts);
  const assigned = distribute(cases, hosts, 2).slice(2 * index, 2 * index + 2);
  if (parts === assigned.length) return assigned;
  const names = new Set(assigned.flatMap(shard => shard.names));
  return distribute(cases.filter(item => names.has(item.name)), 1, parts);
}

function asCase(config, test) {
  const file = relative(config.rootDir, test.location.file).split(sep).join("/");
  const [, project, , ...titles] = test.titlePath();
  if (titles.some(t => t.trim() !== t || t.includes("›"))) throw new Error("Unrepresentable Playwright test title");
  return {
    name: ["[" + project + "]", file, ...titles].join(" › "),
    seconds: weights[file] ?? 6,
    platform: test.tags.includes("@platform") || titles.some(title => title.includes("@platform")),
  };
}

export default class BrowserShards {
  onBegin(config, suite) {
    this.valid = false;
    const cases = suite.allTests().map(test => asCase(config, test));
    const path = process.env.BROWSER_LIST;
    if (process.env.PLAN_BROWSER_TESTS === "1") {
      const shards = planHost(cases, Number(process.env.BROWSER_HOSTS), Number(process.env.OS_INDEX),
        Number(process.env.SHARDS_PER_HOST));
      const shard = shards[Number(process.env.BROWSER_SHARD)];
      console.log("Planned browser cases and estimated worker seconds", shards.map(s => [s.names.length, Math.round(s.seconds)]));
      writeFileSync(path, shard.names.join("\n") + "\n", { flag: "wx" });
    } else {
      const expected = readFileSync(path, "utf8").trim().split("\n").sort();
      const loaded = cases.map(c => c.name).sort();
      if (!loaded.length || JSON.stringify(expected) !== JSON.stringify(loaded)) throw new Error("Browser shard differs from the plan");
    }
    this.valid = true;
  }

  onTestEnd(test, result) {
    if (result.retry > 0 || result.status !== "passed") {
      const reason = result.retry > 0 ? "unreliable (retry)" : result.status;
      console.error(`Browser test ${reason}: ${test.titlePath().join(" › ")}`);
      this.valid = false;
    }
  }

  onEnd() {
    if (!this.valid) return { status: "failed" };
  }
}
