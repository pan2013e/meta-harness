import { technicalInput } from "../common/textInput";
import { Button } from "../common/Button";
import { LoadingRows } from "../common/LoadingRows";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useEffect, useState } from "react";
import { api, type OutboundProxyStatus, type ServiceLatencyReport } from "../../api/client";
import { HelpBubble } from "../common/HelpBubble";
import { Badge } from "../common/Badge";

const SERVICES = { chatgpt: "ChatGPT", gemini: "Gemini", claude: "Claude" } as const;

function ClientLatency() {
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState("");
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!attempt) return;
    const request = new AbortController();
    let mounted = true;
    const timer = window.setTimeout(() => request.abort(), 12000);
    void api.clientLatency(request.signal).then(ms => { if (mounted) setResult(ms + " ms"); })
      .catch(() => { if (mounted) setResult(request.signal.aborted ? "Timed out" : "Unavailable"); })
      .finally(() => { clearTimeout(timer); if (mounted) setBusy(false); });
    return () => { mounted = false; clearTimeout(timer); request.abort(); };
  }, [attempt]);
  return <section className="settings-card flex flex-wrap items-center justify-between gap-3 text-sm">
    <div><div className="flex items-center gap-1">
      <h3 className="settings-heading">Browser to Meta-Harness</h3>
      <HelpBubble topic="Browser to Meta-Harness">The median round-trip time from this browser over three requests.</HelpBubble>
    </div>
      <p role="status" className="mt-1 text-xs tabular-nums text-ink-muted">{busy ? "Measuring…" : result || "Not measured"}</p></div>
    <Button variant="plain" className="settings-button" disabled={busy} onClick={() => { setBusy(true); setAttempt(n => n + 1); }}>Test connection</Button>
  </section>;
}

function ServiceLatency({ generation }: { generation?: number }) {
  const [attempt, setAttempt] = useState(0);
  const [report, setReport] = useState<ServiceLatencyReport | null>(null);
  const [measuring, setMeasuring] = useState(false);
  const canMeasure = attempt > 0;

  useEffect(() => {
    if (!canMeasure) return;
    const request = new AbortController();
    setMeasuring(true);
    void api.serviceLatency(request.signal).then((next) => {
      if (!request.signal.aborted) setReport(next);
    }).catch(() => {
      if (!request.signal.aborted) setReport(null);
    }).finally(() => {
      if (!request.signal.aborted) setMeasuring(false);
    });
    return () => request.abort();
  }, [generation, attempt, canMeasure]);

  const latest = generation === undefined || report?.generation === generation ? report : null;
  return (
    <section className="settings-card space-y-3 text-sm">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="flex items-center gap-1">
          <h3 className="settings-heading">Service latency</h3>
          <HelpBubble topic="Service latency">Time to receive response headers from each service using the server’s current network route.</HelpBubble>
        </div>
        <Button variant="plain" type="button" className="settings-button" disabled={measuring && canMeasure}
          onClick={() => setAttempt((current) => current + 1)}>
          {measuring && canMeasure ? "Measuring…" : "Measure latency"}
        </Button>
      </div>
      <dl className="grid gap-2 sm:grid-cols-3">
        {Object.entries(SERVICES).map(([id, label]) => {
          const result = latest?.measurements.find((item) => item.service === id);
          return <div key={id} className="rounded-lg border border-line bg-elevated/60 px-3 py-2">
            <dt className="text-xs font-medium text-ink-soft">{label}</dt>
            <dd className="mt-0.5 select-text text-sm tabular-nums text-ink">
              {result?.ttfb_ms != null ? <>{result.ttfb_ms} ms</> : measuring && canMeasure ? "Measuring…" : result?.timed_out ? "Timed out" : canMeasure ? "Unavailable" : "Not measured"}
              {result?.http_status != null && <span className="block text-xs text-ink-muted">HTTP {result.http_status}</span>}
            </dd>
          </div>;
        })}
      </dl>
      {latest && <p className="text-xs text-ink-muted">Measured at {new Date(latest.measured_at * 1000).toLocaleTimeString()}</p>}
    </section>
  );
}

export function NetworkSettings() {
  const desktop = window.metaHarnessDesktop;
  const [status, setStatus] = useState<OutboundProxyStatus | null>(null);
  const [value, setValue] = useState("");
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [checking, setChecking] = useState(false);
  const [unreachable, setUnreachable] = useState(false);

  useEffect(() => {
    const abort = new AbortController();
    let pending = false;
    const readStatus = async (initial = false) => {
      if (pending) return;
      pending = true;
      try {
        const next = await api.proxyStatus(abort.signal);
        if (!abort.signal.aborted) {
          setStatus((previous) => previous && (
            previous.generation > next.generation ||
            (previous.generation === next.generation && (previous.checked_at ?? 0) > (next.checked_at ?? 0))
          ) ? previous : next);
        }
      } catch {
        if (initial && !abort.signal.aborted) notifyInApp("Could not read the server proxy status.", "error");
      } finally {
        pending = false;
        if (initial && !abort.signal.aborted) setLoading(false);
      }
    };
    void readStatus(true);
    const timer = window.setInterval(() => void readStatus(), 5000);
    return () => { abort.abort(); window.clearInterval(timer); };
  }, []);

  const check = async () => {
    if (checking) return;
    setChecking(true);
    try {
      setStatus(await (desktop?.checkProxy?.() ?? api.checkProxy()));
    } catch (cause) {
      reportInAppError(cause);
    } finally {
      setChecking(false);
    }
  };

  const save = async (proxy: string | null, allowUnreachable = false) => {
    if (!desktop?.saveProxy || saving) return;
    setSaving(true);
    try {
      const result = await desktop.saveProxy(proxy, allowUnreachable);
      setUnreachable(!result.saved);
      if (result.saved) {
        setStatus(result.status);
        setValue("");
        notifyInApp(proxy ? "Proxy settings saved." : "Automatic proxy settings restored.", "success");
      }
    } catch (cause) {
      reportInAppError(cause);
    } finally {
      setSaving(false);
    }
  };

  const failClosed = status?.fail_closed ? " (fail-closed)" : "";
  const proxyLabel = status?.proxy_not_used ? "Proxy not used"
    : status?.proxy_unreachable ? "Proxy unreachable" + failClosed
      : status?.host ? "Proxy active" + failClosed : "Direct connection";
  const proxyTone = status?.proxy_not_used || status?.proxy_unreachable ? "warn" : status?.host ? "pos" : "neutral";

  return (
    <div className="space-y-4">
    <form className="settings-card space-y-3 text-sm" onSubmit={(event) => { event.preventDefault(); if (value.trim()) void save(value.trim()); }}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1">
          <h3 className="settings-heading">Outbound proxy</h3>
          <HelpBubble topic="Outbound proxy">
            {desktop?.saveProxy ? "Set the outbound HTTP proxy for the desktop app."
              : <>Set a server proxy with <code>meta-harness --proxy &lt;URL&gt;</code> or <code>MH_OUTBOUND_PROXY</code>. Remote containers default to fail-closed when a proxy is set. <code>MH_PROMPT_TIME_ZONE</code> controls prompt timezone alignment.</>}
          </HelpBubble>
        </div>
        {status?.host && <Button size="sm" disabled={checking || saving} onClick={() => void check()}>
          {checking ? "Checking…" : "Check now"}
        </Button>}
      </div>
      {loading && !status ? <LoadingRows label="Reading proxy status" rows={1} /> : !status
        ? <p role="status" className="text-xs text-ink-muted">Proxy status unavailable.</p> : <>
          <div role="status" className="flex flex-wrap items-center gap-2">
            <Badge tone={proxyTone}>{proxyLabel}</Badge>
            {status.desktop_override && <Badge>Custom desktop proxy</Badge>}
          </div>
          <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1.5 text-xs">
            <dt className="text-ink-muted">Proxy host</dt>
            <dd className="break-all">{status.host ?? "None configured"}</dd>
            <dt className="text-ink-muted">Last checked</dt>
            <dd className="tabular-nums">{status.checked_at ? new Date(status.checked_at * 1000).toLocaleTimeString() : "Not checked"}</dd>
            {status.detected_time_zone && !status.proxy_not_used && <>
              <dt className="text-ink-muted">Egress timezone</dt>
              <dd className="break-words">{status.detected_time_zone}</dd>
            </>}
          </dl>
        </>}
      {status?.proxy_not_used && <p className="text-xs text-ink-muted">The proxy check failed. New connections use the direct route.</p>}
      {status?.proxy_unreachable && status.fail_closed && <p className="text-xs text-ink-muted">Direct connections are disabled while the proxy is unreachable.</p>}
      {desktop?.saveProxy && <label className="block space-y-1 text-xs text-ink-soft">
        <span>Proxy URL</span>
        <input type="text" autoComplete="off" {...technicalInput} value={value} maxLength={2048} disabled={saving}
          onChange={(event) => { setValue(event.target.value); setUnreachable(false); }} placeholder="http://proxy.example:8080"
          className="w-full rounded-md border border-line bg-inset px-3 py-2 text-sm text-ink" />
      </label>}
      {desktop?.saveProxy && <div className="flex flex-wrap gap-2 text-xs">
        <Button variant="plain" type="submit" disabled={loading || saving || checking || !value.trim()}
          className="rounded-md bg-brand px-3 py-1.5 font-medium text-on-brand hover:bg-brand-hover disabled:opacity-50">
          {saving ? "Checking proxy…" : "Save proxy"}
        </Button>
        {status?.desktop_override && <Button variant="plain" type="button" className="settings-button" disabled={saving || checking}
          onClick={() => void save(null)}>Restore automatic settings</Button>}
      </div>}
      {unreachable && <div className="flex flex-wrap items-center gap-2 rounded-lg bg-warn-soft px-3 py-2 text-xs text-warn">
        <p role="status" className="flex-1">This proxy failed the internet check. If saved, Meta-Harness will connect directly until the proxy recovers.</p>
        <Button variant="plain" type="button" className="settings-button" disabled={saving || checking}
          onClick={() => void save(value.trim(), true)}>Save anyway</Button>
      </div>}
    </form>
    <ClientLatency />
    <ServiceLatency generation={status?.generation} />
    </div>
  );
}
