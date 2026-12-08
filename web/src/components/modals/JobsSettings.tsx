import { useCallback, useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { ScheduledJob, ScheduledJobRun, ScheduledJobSettings } from "../../types/api";
import { Checkbox, Select, Switch } from "../common/FormControls";

function initialSettings(): ScheduledJobSettings {
  return {
    title: "", instruction: "", enabled: true, target: { kind: "orchestrator" },
    schedule: { cron: "0 3 * * MON", time_zone: Intl.DateTimeFormat().resolvedOptions().timeZone, catch_up_minutes: 360 },
    approval_timeout_minutes: 480, fetch_and_fast_forward: false,
  };
}

export function JobsSettings({ project, remote }: { project: string | null; remote: boolean }) {
  const adapters = useAppStore(state => state.adapters);
  const personas = useAppStore(state => state.globalPersonas);
  const [jobs, setJobs] = useState<ScheduledJob[]>([]);
  const [history, setHistory] = useState<ScheduledJobRun[]>([]);
  const [selection, setSelection] = useState<string | undefined>();
  const [settings, setSettings] = useState(initialSettings);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const refresh = useCallback(async (signal?: AbortSignal) => {
    if (!project) return;
    try {
      const rows = await api.scheduledJobs(project, signal);
      if (signal?.aborted) return;
      setJobs(rows);
      if (selection) {
        const runs = await api.scheduledRuns(project, selection, signal);
        if (!signal?.aborted) setHistory(runs);
      } else {
        setHistory([]);
      }
    } catch (cause) {
      if (!signal?.aborted) setError(cause instanceof Error ? cause.message : String(cause));
    }
  }, [project, selection]);

  useEffect(() => {
    const controller = new AbortController();
    void refresh(controller.signal);
    const timer = setInterval(() => void refresh(controller.signal), 5000);
    return () => { clearInterval(timer); controller.abort(); };
  }, [refresh]);

  if (!project) return <p className="text-xs text-ink-soft">Choose a Git project to schedule a job.</p>;

  const runAction = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setError("");
    try {
      await action();
      await refresh();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };
  const field = <K extends keyof ScheduledJobSettings,>(key: K, value: ScheduledJobSettings[K]) =>
    setSettings(previous => ({ ...previous, [key]: value }));
  const target = settings.target.kind === "adapter" ? "adapter:" + settings.target.adapter_id :
    settings.target.kind === "persona" ? "persona:" + settings.target.handle : "orchestrator";

  return (
    <section className="space-y-4 text-xs">
      {!remote && <p className="text-ink-soft">Scheduled jobs run while Meta-Harness is open.</p>}
      <div className="flex flex-wrap items-center gap-2">
        <Select ariaLabel="Scheduled job" disabled={busy} value={selection ?? ""} options={[
          { value: "", label: "New job" }, ...jobs.map(job => ({ value: job.id, label: job.settings.title })),
        ]} onChange={id => {
          setSelection(id || undefined);
          setSettings(jobs.find(job => job.id === id)?.settings ?? initialSettings());
          setError("");
        }} />
        {selection && <button type="button" className="settings-button" disabled={busy}
          onClick={() => void runAction(async () => {
            await api.deleteScheduledJob(project, selection);
            setSelection(undefined);
            setSettings(initialSettings());
          })}>Delete job</button>}
      </div>
      <form className="settings-card grid gap-3" onSubmit={event => {
        event.preventDefault();
        void runAction(async () => {
          const saved = await api.saveScheduledJob(project, settings, selection);
          setSelection(saved.id);
          setSettings(saved.settings);
        });
      }}>
        <fieldset disabled={busy} className="grid gap-3">
        <label className="grid gap-1">Title
          <input className="mh-input" required maxLength={120} value={settings.title} onChange={event => field("title", event.target.value)} />
        </label>
        <label className="grid gap-1">Instruction
          <textarea className="mh-textarea" required rows={3} value={settings.instruction} onChange={event => field("instruction", event.target.value)} />
        </label>
        <div className="grid gap-2 sm:grid-cols-2">
          <label className="grid gap-1">Cron schedule
            <input className="mh-input font-mono" required value={settings.schedule.cron}
              onChange={event => field("schedule", { ...settings.schedule, cron: event.target.value })} />
          </label>
          <label className="grid gap-1">IANA time zone
            <input className="mh-input" required value={settings.schedule.time_zone}
              onChange={event => field("schedule", { ...settings.schedule, time_zone: event.target.value })} />
          </label>
          <label className="grid gap-1">Catch-up window (minutes)
            <input className="mh-input" type="number" min={0} max={1440} value={settings.schedule.catch_up_minutes}
              onChange={event => field("schedule", { ...settings.schedule, catch_up_minutes: event.target.valueAsNumber })} />
          </label>
          <label className="grid gap-1">Approval timeout (minutes)
            <input className="mh-input" type="number" min={1} max={1440} value={settings.approval_timeout_minutes}
              onChange={event => field("approval_timeout_minutes", event.target.valueAsNumber)} />
          </label>
        </div>
        <Select ariaLabel="Run the job with" disabled={busy} value={target} options={[
          { value: "orchestrator", label: "Orchestrator decides" },
          ...Object.keys(adapters).map(id => ({ value: "adapter:" + id, label: id })),
          ...personas.map(persona => ({ value: "persona:" + persona.handle, label: "@" + persona.handle })),
        ]} onChange={value => field("target", value.startsWith("adapter:") ? { kind: "adapter", adapter_id: value.slice(8) } :
          value.startsWith("persona:") ? { kind: "persona", handle: value.slice(8) } : { kind: "orchestrator" })} />
        <label className="flex gap-2">
          <Checkbox checked={settings.fetch_and_fast_forward} onChange={value => field("fetch_and_fast_forward", value)} />
          Fetch and fast-forward before running
        </label>
        <label className="flex gap-2">
          <Checkbox checked={settings.draft_pull_request ?? false} onChange={value => field("draft_pull_request", value)} />
          Open a GitHub draft pull request after a successful run
        </label>
        <fieldset className="grid gap-2">
          <legend>Minimum remaining quota (%)</legend>
          {Object.keys(adapters).map(id => <label key={id} className="grid grid-cols-[1fr_6rem] items-center">
            {id}
            <input className="mh-input" type="number" min={0} max={100}
              value={settings.quota_reserve_percent?.[id] ?? 0}
              onChange={event => field("quota_reserve_percent", { ...settings.quota_reserve_percent, [id]: event.target.valueAsNumber })} />
          </label>)}
        </fieldset>
        <div className="flex items-center justify-between">
          <span>Enabled</span><Switch ariaLabel="Job enabled" checked={settings.enabled} onChange={value => field("enabled", value)} />
        </div>
        <button type="submit" disabled={busy} className="mh-btn-primary justify-self-end">{selection ? "Save job" : "Create job"}</button>
        </fieldset>
      </form>
      {error && <p role="alert" className="text-neg">{error}</p>}
      {selection && <div>
        <h3 className="settings-group-label">Run history</h3>
        {history.length ? <ul className="divide-y divide-line">
          {history.map(run => <li key={run.id} className="space-y-1 py-2">
            <div className="flex flex-wrap items-center gap-2">
              <time dateTime={run.scheduled_at}>{new Date(run.scheduled_at).toLocaleString()}</time>
              <span className="capitalize text-ink-soft">{run.status.replaceAll("_", " ")}</span>
              {run.session_id && <button className="settings-button" type="button" onClick={() => {
                const state = useAppStore.getState();
                void state.selectSession(run.session_id!);
                state.setSettingsOpen(false);
              }}>Open chat</button>}
              {run.status === "needs_review" && <button type="button" className="settings-button" disabled={busy}
                onClick={() => void runAction(() => api.reviewScheduledRun(project, selection, run.id))}>Mark reviewed</button>}
            </div>
            {run.detail && <p className="text-ink-muted">{run.detail}</p>}
          </li>)}
        </ul> : <p className="text-ink-muted">This job has no runs yet.</p>}
      </div>}
    </section>
  );
}
