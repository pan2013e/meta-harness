import { useEffect, useState } from "react";
import { api, type PackageStatus } from "../../api/client";
import { Button } from "../common/Button";
import { Search } from "lucide-react";
import { LoadingRows } from "../common/LoadingRows";
import { HelpBubble } from "../common/HelpBubble";

export function PackagesSettings() {
  const [status, setStatus] = useState<PackageStatus | null>(null);
  const [error, setError] = useState("");
  const [pending, setPending] = useState<string | null>(null);
  const [refresh, setRefresh] = useState(0);
  const [search, setSearch] = useState("");
  const term = search.trim().toLowerCase();
  const packages = status?.packages.filter(p => p.name.toLowerCase().includes(term) || p.executable.toLowerCase().includes(term));

  useEffect(() => {
    const controller = new AbortController();
    let timer: number;
    const read = async () => {
      try {
        const next = await api.packageStatus(controller.signal);
        if (controller.signal.aborted) return;
        setStatus(next);
        setError("");
        timer = window.setTimeout(read, next.installing ? 1000 : 15000);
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

  return <section className="settings-card flex min-h-0 flex-1 flex-col gap-3 text-sm">
    <div className="flex items-center gap-1">
      <h3 className="settings-heading">Container tools</h3>
      <HelpBubble topic="Container tools">Installed commands are available to shells and agents and survive container updates.</HelpBubble>
    </div>
    {(error || status?.error) && <p role="alert">{error || status?.error}</p>}
    {error && <Button onClick={() => { setError(""); setRefresh((n) => n + 1); }}>Refresh</Button>}
    <label className="flex items-center gap-2 rounded-lg border border-line bg-inset px-3 focus-within:border-brand">
      <Search size={15} aria-hidden="true" className="text-ink-muted" />
      <input type="search" aria-label="Search packages" placeholder="Search by package or command" value={search}
        onChange={e => setSearch(e.target.value)} className="min-w-0 flex-1 bg-transparent py-2 outline-none" />
    </label>
    {!status && !error && <LoadingRows label="Loading packages" />}
    {status && <div role="region" tabIndex={0} aria-label="Installable packages" className="min-h-0 flex-1 overflow-y-auto overscroll-contain [scrollbar-gutter:stable]">
    {packages?.map((pkg) => {
      const installing = (pending ?? status.installing) === pkg.name;
      return <div key={pkg.name} className="flex items-center justify-between gap-2 border-b border-line py-2 last:border-0">
        <span>{pkg.name}{pkg.executable !== pkg.name && <code className="ml-2 text-xs text-ink-muted">{pkg.executable}</code>}</span>
        <Button disabled={Boolean(pending || status.installing || pkg.installed)}
          aria-label={`${pkg.installed ? "Installed" : "Install"} ${pkg.name}`} onClick={() => void install(pkg.name)}>
          {installing ? "Installing…" : pkg.installed ? "Installed" : "Install"}
        </Button>
      </div>;
    })}
    {packages?.length === 0 && <p role="status" className="py-3 text-ink-muted">{term ? "No matching packages." : "No packages are configured for this container."}</p>}
    </div>}
  </section>;
}
