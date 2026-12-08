import { useEffect, useState } from "react";
import { api } from "../../api/client";

const adapters = { codex: "Codex", claude: "Claude Code", antigravity: "Antigravity" };
const releaseVersion = /^\d{1,10}\.\d{1,10}\.\d{1,10}$/;
const modes = { native_cli: "Native CLI", desktop: "Desktop", container: "Docker" };

type Build = Awaited<ReturnType<typeof api.buildInfo>>;

export function problemReportUrl(build: Build | null, fallbackVersion: string, installed: ReadonlyArray<string>) {
  const url = new URL("https://github.com/pan2013e/meta-harness/issues/new");
  url.searchParams.set("template", "bug_report.yml");
  const fallback = url.href;
  const version = build?.version ?? fallbackVersion;
  if (releaseVersion.test(version)) url.searchParams.set("version", version);
  if (build?.commit && /^[0-9a-f]{6}$/i.test(build.commit)) url.searchParams.set("build", build.commit);
  if (build?.deployment && Object.hasOwn(modes, build.deployment)) {
    url.searchParams.set("deployment", modes[build.deployment]);
  }
  if (build?.os && /^(windows|macos|linux)$/.test(build.os) &&
      build.arch && /^(x86_64|aarch64)$/.test(build.arch)) {
    url.searchParams.set("platform", `${build.os} ${build.arch}`);
  }
  const versions = Object.values(adapters).flatMap((name, i) =>
    releaseVersion.test(installed[i] ?? "") ? [`${name} ${installed[i]}`] : []);
  if (versions.length) url.searchParams.set("harnesses", versions.join(", "));
  const tooLong = url.href.length > 1800;
  return { href: tooLong ? fallback : url.href, tooLong };
}

export function ProblemReport({ build, fallbackVersion }: { build: Build | null; fallbackVersion: string }) {
  const [installed, setInstalled] = useState<string[] | null>(null);
  useEffect(() => {
    const controller = new AbortController();
    const signal = AbortSignal.any([controller.signal, AbortSignal.timeout(5000)]);
    const reads = Object.keys(adapters).map(async id => {
      const result = await api.installedHarnessVersion(id, signal);
      return result.version.installed ?? "";
    });
    void Promise.allSettled(reads).then(results => {
      if (!controller.signal.aborted) {
        setInstalled(results.map(result => result.status === "fulfilled" ? result.value : ""));
      }
    });
    return () => controller.abort();
  }, []);
  if (!installed) return <button type="button" className="settings-button" disabled>Preparing report…</button>;
  const { href, tooLong } = problemReportUrl(build, fallbackVersion, installed);
  return (
    <>
      <a className="settings-button" href={href} target="_blank" rel="noreferrer">Report a problem</a>
      {tooLong && <p className="w-full text-xs text-ink-muted">Export diagnostics and attach the JSON file to the report.</p>}
    </>
  );
}
