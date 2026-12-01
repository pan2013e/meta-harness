import { useEffect, useState } from "react";
import { api, type PackageStatus } from "../../api/client";

export function PackagesSettings() {
  const [status, setStatus] = useState<PackageStatus | null>(null);
  const [error, setError] = useState("");
  const [pending, setPending] = useState<string | null>(null);
  const [refresh, setRefresh] = useState(0);

  useEffect(() => {
    const controller = new AbortController();
    let timer: number;
    const read = async () => {
      try {
        const next = await api.packageStatus(controller.signal);
        if (controller.signal.aborted) return;
        setStatus(next);
        if (next.installing) timer = window.setTimeout(read, 1000);
      } catch (cause) {
        if (!controller.signal.aborted) setError(String(cause));
      }
    };
    void read();
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, [refresh]);

  const install = async (name: string) => {
    setPending(name);
    setError("");
    try { await api.installPackage(name); }
    catch (cause) { setError(String(cause)); }
    finally { setPending(null); setRefresh((n) => n + 1); }
  };

  return <section className="settings-card space-y-3 text-sm">
    <h2 className="settings-heading">Container tools</h2>
    <p className="text-xs text-ink-muted">Installed commands are available to shells and agents and survive container updates.</p>
    {(error || status?.error) && <p role="alert">{error || status?.error}</p>}
    {error && <button className="settings-button" onClick={() => { setError(""); setRefresh((n) => n + 1); }}>Refresh</button>}
    {!status && !error && <p role="status">Loading packages…</p>}
    {status?.packages.map((pkg) => {
      const installing = (pending ?? status.installing) === pkg.name;
      return <div key={pkg.name} className="flex items-center justify-between gap-2 border-t border-line pt-2">
        <span>{pkg.name}{pkg.executable !== pkg.name && <code className="ml-2 text-xs text-ink-muted">{pkg.executable}</code>}</span>
        <button className="settings-button" disabled={Boolean(pending || status.installing || pkg.installed)}
          aria-label={`${pkg.installed ? "Installed" : "Install"} ${pkg.name}`} onClick={() => void install(pkg.name)}>
          {installing ? "Installing…" : pkg.installed ? "Installed" : "Install"}
        </button>
      </div>;
    })}
    {status?.packages.length === 0 && <p>No packages are configured for this container.</p>}
  </section>;
}
