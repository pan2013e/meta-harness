import { useEffect, useRef, useState, type ReactNode } from "react";
import { Activity, Columns2, Download, ExternalLink, Loader2, RefreshCw, Settings2, X } from "lucide-react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { chatAdapterAvailable, useAppStore } from "../../store/useAppStore";
import type { MonitorConfig, MonitorState, StatusRevision } from "../../types/api";
import { saveGeneratedFile } from "../common/FileDownload";
import { Select, Switch } from "../common/FormControls";

type Frame = { src: string; revision: number; expires_at: number };
const timestamp = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
const clock = new Intl.DateTimeFormat(undefined, { timeStyle: "short" });
const relative = new Intl.RelativeTimeFormat(undefined, { numeric: "auto", style: "short" });

function age(time: number) {
  const minutes = Math.min(0, Math.round((time - Date.now()) / 60_000));
  if (minutes > -60) return relative.format(minutes, "minute");
  const hours = Math.round(minutes / 60);
  return hours > -24 ? relative.format(hours, "hour") : relative.format(Math.round(hours / 24), "day");
}

function Action({ label, onClick, children, disabled, showLabel = false }: {
  label: string; onClick: () => void; children: ReactNode; disabled?: boolean; showLabel?: boolean;
}) {
  return <button type="button" className="mh-btn-ghost shrink-0 gap-1 px-1.5" title={label}
    aria-label={label} onClick={onClick} disabled={disabled}>
    {children}{showLabel && <span className="hidden 2xl:inline">{label}</span>}
  </button>;
}

export function StatusPagePane({ sessionId, visible, docked, editable, onSplit, onClose }: {
  sessionId: string; visible: boolean; docked: boolean; editable: boolean;
  onSplit?: () => void; onClose: () => void;
}) {
  const monitor = useAppStore((state) => state.monitors[sessionId]);
  const update = useAppStore((state) => state.statusUpdates[sessionId]);
  const connected = useAppStore((state) => state.wsStatus);
  const [revisions, setRevisions] = useState<StatusRevision[]>();
  const [viewing, setViewing] = useState<number | null>(null);
  const [loaded, setLoaded] = useState<Frame | null>(null);
  const [incoming, setIncoming] = useState<Frame | null>(null);
  const [settings, setSettings] = useState(false);
  const [errorDetails, setErrorDetails] = useState(false);
  const [error, setError] = useState("");
  const [request, setRequest] = useState(0);
  const [pending, setPending] = useState(false);
  const popover = useRef<HTMLDivElement>(null);
  const newest = [update, revisions?.[0]].reduce<StatusRevision | undefined>((best, item) =>
    item && (!best || item.revision > best.revision) ? item : best, undefined);
  const items = newest && !revisions?.some((item) => item.revision === newest.revision)
    ? [newest, ...(revisions ?? [])].slice(0, 50) : revisions ?? [];
  const current = items.find((item) => item.revision === viewing) ?? newest;
  const currentRev = current?.revision;
  const historical = Boolean(current && newest && current.revision < newest.revision);
  const updating = pending || monitor?.phase === "updating";

  useEffect(() => {
    if (!visible) return;
    const controller = new AbortController();
    const load = useAppStore.getState().loadMonitor(sessionId, controller.signal);
    void Promise.all([load, api.statusRevisions(sessionId, controller.signal)]).then(([, result]) => {
      if (controller.signal.aborted) return;
      setRevisions(result.revisions);
    }).catch((cause: Error) => { if (!controller.signal.aborted) setError(cause.message); });
    return () => controller.abort();
  }, [sessionId, visible, connected, update, request]);

  useEffect(() => {
    if (!visible || currentRev == null) return;
    const controller = new AbortController();
    setIncoming(null);
    void api.openStatusPage(sessionId, currentRev, controller.signal).then((result) => {
      if (!controller.signal.aborted) setIncoming(result);
    }).catch((cause: Error) => { if (!controller.signal.aborted) setError(cause.message); });
    return () => controller.abort();
  }, [sessionId, currentRev, visible, request]);

  useEffect(() => {
    if (!visible || !loaded) return;
    const timer = window.setTimeout(() => setRequest((count) => count + 1), Math.max(1000, loaded.expires_at - Date.now() - 10_000));
    return () => window.clearTimeout(timer);
  }, [loaded, visible]);

  useEffect(() => {
    if (!settings) return;
    const onPointer = (event: PointerEvent) => {
      if (event.target instanceof Node && !popover.current?.contains(event.target)
        && !(event.target instanceof Element && event.target.closest('[role="listbox"]'))) {
        setSettings(false);
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) setSettings(false);
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [settings]);

  const refresh = async () => {
    setError("");
    setPending(true);
    try {
      if (editable && monitor?.config.enabled) await api.refreshMonitor(sessionId);
      setRequest((count) => count + 1);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setPending(false);
    }
  };
  const save = async (config: MonitorConfig) => {
    const before = useAppStore.getState().monitors[sessionId];
    const result = await api.setMonitor(sessionId, config);
    useAppStore.setState((state) => state.monitors[sessionId] === before
      ? { monitors: { ...state.monitors, [sessionId]: result } } : {});
    setSettings(false);
  };
  const open = () => {
    if (loaded?.revision === currentRev && loaded && loaded.expires_at > Date.now()) {
      window.open(loaded.src, "_blank", "noopener,noreferrer");
    }
  };
  const download = () => {
    if (!current) return;
    const ext = current.files.some((file) => file.binary) ? "zip" : "html";
    void saveGeneratedFile(`status-rev-${current.revision}.${ext}`, () =>
      api.exportStatusPage(sessionId, current.revision)).catch(reportInAppError);
  };
  const frames = loaded ? [loaded, ...(incoming && incoming.src !== loaded.src ? [incoming] : [])]
    : incoming ? [incoming] : [];

  return <div className="flex h-full min-h-0 flex-col bg-panel">
    <div className="h-10 shrink-0 px-3 border-b border-line bg-panel flex items-center justify-between gap-2">
      <div className="flex min-w-0 items-center gap-1.5">
        {updating ? <span role="status" className="flex h-6 shrink-0 items-center gap-1.5 rounded-full bg-warn-soft px-2 text-[11px] font-medium text-warn">
          <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-warn" />Updating…
        </span> : monitor?.phase === "error" ? <button type="button" onClick={() => setErrorDetails(!errorDetails)}
          aria-expanded={errorDetails} className="h-6 shrink-0 rounded-full bg-neg-soft px-2 text-[11px] font-medium text-neg">Error</button>
        : monitor?.phase === "idle" ? <span title={newest ? timestamp.format(newest.created_at) : undefined}
          className="h-6 shrink-0 rounded-full bg-pos-soft px-2 text-[11px] font-medium leading-6 text-pos">
          Live{newest && <span className="hidden xl:inline"> · updated {age(newest.created_at)}</span>}
        </span> : <span className="h-6 shrink-0 rounded-full bg-elevated px-2 text-[11px] font-medium leading-6 text-ink-muted">Paused</span>}
        {newest && <Select size="sm" className="min-w-0 font-mono" ariaLabel="Status page revision"
          value={historical ? String(currentRev) : "latest"} onChange={(value) => setViewing(value === "latest" ? null : Number(value))}
          options={[{ value: "latest", label: `Rev ${newest.revision} (Latest)` },
            ...items.filter((entry) => entry.revision !== newest.revision)
              .map((entry) => ({ value: String(entry.revision), label: `Rev ${entry.revision} · ${clock.format(entry.created_at)}` }))]} />}
      </div>
      <div className="flex shrink-0 items-center gap-0.5">
        <Action label="Refresh" showLabel onClick={() => void refresh()} disabled={updating}>
          <RefreshCw className={`h-3.5 w-3.5 ${updating ? "animate-spin" : ""}`} />
        </Action>
        <Action label="Open in new tab" onClick={open} disabled={!loaded || loaded.revision !== currentRev}><ExternalLink className="h-3.5 w-3.5" /></Action>
        <Action label="Export HTML" onClick={download} disabled={!current}><Download className="h-3.5 w-3.5" /></Action>
        {editable && <div className="relative" ref={popover}>
          <Action label="Monitor settings" onClick={() => setSettings(!settings)}><Settings2 className="h-3.5 w-3.5" /></Action>
          {settings && monitor && <div role="dialog" aria-label="Monitor settings"
            className="absolute right-0 top-full z-20 mt-2 max-h-[calc(100dvh-6rem)] max-w-[calc(100vw-5rem)] w-80 overflow-y-auto rounded-[10px] border border-line-strong bg-panel p-3.5 shadow-xl">
            <MonitorFields initial={monitor.config} onSave={save} />
          </div>}
        </div>}
        {onSplit && <Action label={docked ? "Open full tab" : "Split beside chat"} onClick={onSplit}><Columns2 className="h-3.5 w-3.5" /></Action>}
        <Action label="Close Status Page" onClick={onClose}><X className="h-3.5 w-3.5" /></Action>
      </div>
    </div>
    {historical && current && <div className="shrink-0 border-b border-line bg-warn-soft/50 px-3 py-1.5 flex items-center justify-between gap-2 text-xs text-ink-soft">
      <span>Viewing Revision #{current.revision} ({timestamp.format(current.created_at)})</span>
      <button type="button" className="mh-btn-ghost shrink-0" onClick={() => setViewing(null)}>Return to latest</button>
    </div>}
    {(error || (errorDetails && monitor?.error)) && <div role="alert" className="shrink-0 bg-neg-soft px-3 py-1.5 text-xs text-neg">
      {error || monitor?.error}
    </div>}
    <div className="flex-1 min-h-0 flex flex-col relative">
      {frames.map((frame) => {
        const hidden = loaded !== frame;
        return <iframe key={frame.src} src={frame.src} title="Status Page preview"
          sandbox="allow-scripts" referrerPolicy="no-referrer" aria-hidden={hidden || undefined} tabIndex={hidden ? -1 : undefined}
          onLoad={() => {
            if (incoming === frame) { setLoaded(frame); setIncoming(null); }
          }}
          className={`min-h-0 w-full flex-1 border-0 bg-panel ${hidden ? "pointer-events-none invisible absolute inset-0 h-full" : ""}`} />;
      })}
      {!loaded && !current && monitor?.config.enabled && <div className="mx-auto my-auto p-4 text-center text-xs text-ink-muted">
        {monitor.phase !== "error" && monitor.phase !== "paused" && <Loader2 className="mx-auto mb-2 h-4 w-4 animate-spin text-brand-ink" />}
        <p className="font-medium text-ink">{monitor.phase === "error" ? "Status page generation failed." : monitor.phase === "paused"
          ? "Progress monitor paused" : "Generating initial status page…"}</p>
        <p className="mt-1">{monitor.phase === "error" ? monitor.error : monitor.phase === "paused"
          ? "Use Refresh to run the monitor again." : updating ? "Reviewing the session and preparing a revision." : "Waiting for the monitor to start."}</p>
      </div>}
      {!loaded && !current && monitor && !monitor.config.enabled && <div className="settings-card max-w-md mx-auto my-auto space-y-4">
        <div className="w-9 h-9 rounded-lg bg-brand-soft text-brand-ink flex items-center justify-center"><Activity className="h-4 w-4" /></div>
        <h2 className="text-sm font-semibold text-ink">Background Progress Monitor</h2>
        <p className="text-xs text-ink-muted">Silently observes this group chat and maintains a live static status webpage without touching your Git workspace.</p>
        {editable ? <MonitorFields initial={monitor.config} onSave={save} onboarding /> : <p className="text-xs text-ink-muted">Restore this chat to enable its monitor.</p>}
      </div>}
      {!loaded && (current || !monitor) && !error && <div role="status" className="m-auto flex items-center gap-2 text-xs text-ink-muted">
        <Loader2 className="h-4 w-4 animate-spin" /> Opening Status Page…
      </div>}
    </div>
  </div>;
}

function MonitorFields({ initial, onSave, onboarding = false }: {
  initial: MonitorState["config"]; onSave: (config: MonitorConfig) => Promise<void>; onboarding?: boolean;
}) {
  const adapters = useAppStore((state) => state.adapters);
  const catalogs = useAppStore((state) => state.adapterCatalogs);
  const probes = useAppStore((state) => state.probes);
  const remote = useAppStore((state) => state.remoteAccess);
  const available = Object.entries(adapters).filter(([id, adapter]) => adapter.enabled &&
    probes.some((probe) => probe.adapter_id === id && chatAdapterAvailable(probe, remote)));
  const [draft, setDraft] = useState({ ...initial,
    adapter_id: available.some(([id]) => id === initial.adapter_id) ? initial.adapter_id : available[0]?.[0] ?? initial.adapter_id });
  const [cooldown, setCooldown] = useState(String(initial.cooldown_secs));
  const [heartbeat, setHeartbeat] = useState(String(initial.heartbeat_secs));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const catalog = catalogs[draft.adapter_id];
  const efforts = catalog?.model_details?.find((entry) => entry.value === draft.model)?.supported_efforts ?? catalog?.efforts ?? [];
  const options = available.map(([value, adapter]) => ({ value, label: adapter.display_name }));
  if (!options.some((option) => option.value === draft.adapter_id)) {
    options.push({ value: draft.adapter_id, label: adapters[draft.adapter_id]?.display_name ?? draft.adapter_id });
  }
  return <form className="space-y-3" onSubmit={(event) => {
    event.preventDefault();
    setSaving(true);
    setError("");
    void onSave({ ...draft, enabled: onboarding || draft.enabled, cooldown_secs: Number(cooldown), heartbeat_secs: Number(heartbeat) })
      .catch((cause: Error) => setError(cause.message)).finally(() => setSaving(false));
  }}>
    {!onboarding && <label className="flex items-center justify-between gap-2 text-xs text-ink">
      Monitor enabled <Switch checked={draft.enabled} ariaLabel="Monitor enabled" onChange={(enabled) => setDraft({ ...draft, enabled })} />
    </label>}
    <div className={onboarding ? "grid grid-cols-2 gap-2" : "space-y-2"}>
      <div className="space-y-1">
        <span className="settings-group-label block">Adapter</span>
        <Select ariaLabel="Monitor adapter" size="sm" value={draft.adapter_id} className="w-full"
          options={options} onChange={(adapter_id) => setDraft({ ...draft, adapter_id, model: null, reasoning_effort: null })} />
      </div>
      <div className="space-y-1">
        <span className="settings-group-label block">Model</span>
        <Select ariaLabel="Monitor model" size="sm" value={draft.model ?? ""} className="w-full"
          options={[{ value: "", label: "Harness default" }, ...(catalog?.models ?? [])]}
          onChange={(model) => setDraft({ ...draft, model: model || null, reasoning_effort: null })} />
      </div>
      {!onboarding && <div className="space-y-1"><span className="settings-group-label block">Reasoning effort</span>
        <Select ariaLabel="Monitor reasoning effort" size="sm" value={draft.reasoning_effort ?? ""} className="w-full"
          options={[{ value: "", label: "Harness default" }, ...efforts]}
          onChange={(reasoning_effort) => setDraft({ ...draft, reasoning_effort: reasoning_effort || null })} />
      </div>}
    </div>
    {!onboarding && <div className="grid grid-cols-2 gap-2">
      <label className="space-y-1 text-xs text-ink-soft">Cooldown (sec)
        <input type="number" className="mh-input w-full" min={0} max={86400} required
          value={cooldown} onChange={(event) => setCooldown(event.currentTarget.value)} />
      </label>
      <label className="space-y-1 text-xs text-ink-soft">Heartbeat (sec)
        <input type="number" className="mh-input w-full" min={1} max={86400} required
          value={heartbeat} onChange={(event) => setHeartbeat(event.currentTarget.value)} />
      </label>
    </div>}
    <label className="block space-y-1 text-xs text-ink-soft">Focus instructions (optional)
      <textarea className="mh-textarea w-full" rows={onboarding ? 2 : 3} maxLength={8000}
        placeholder="e.g., Track crate migration progress, highlight failing tests and blockers"
        value={draft.custom_instructions ?? ""} onChange={(event) => setDraft({ ...draft, custom_instructions: event.currentTarget.value || null })} />
    </label>
    {error && <p role="alert" className="text-xs text-neg">{error}</p>}
    <button type="submit" className="mh-btn-primary w-full" disabled={saving}>
      {saving && <Loader2 className="h-3.5 w-3.5 animate-spin" />} {onboarding ? "Enable Monitor" : "Apply"}
    </button>
  </form>;
}
