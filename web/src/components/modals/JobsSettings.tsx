import { useCallback, useEffect, useRef, useState } from "react";
import { CalendarClock, Copy, MoreHorizontal, Pencil, Plus, Trash2 } from "lucide-react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { ScheduledJob, ScheduledJobRun, ScheduledJobSettings } from "../../types/api";
import { Badge, type BadgeTone } from "../common/Badge";
import { Button } from "../common/Button";
import { ConfirmDialog } from "../common/ConfirmDialog";
import { contextMenuLocation, useContextMenu } from "../common/ContextMenu";
import { EmptyState } from "../common/EmptyState";
import { Switch } from "../common/FormControls";
import { IconButton } from "../common/IconButton";
import { LoadingRows } from "../common/LoadingRows";
import { JobEditor, formatJobTime, initialJobSettings, jobZoneLabel } from "./JobEditor";

const runLabels: Record<ScheduledJobRun["status"], { label: string; tone: BadgeTone }> = {
  queued: { label: "Queued", tone: "neutral" },
  waiting_for_quota: { label: "Waiting for quota", tone: "warn" },
  running: { label: "Running", tone: "info" },
  needs_review: { label: "Ready for review", tone: "warn" },
  completed: { label: "Completed", tone: "pos" },
  failed: { label: "Failed", tone: "neg" },
  timed_out: { label: "Timed out", tone: "neg" },
  cancelled: { label: "Cancelled", tone: "neutral" },
  skipped: { label: "Skipped", tone: "neutral" },
};

const active = (run: ScheduledJobRun) => ["queued", "waiting_for_quota", "running"].includes(run.status);
function duration(run: ScheduledJobRun) {
  if (!run.started_at || !run.finished_at) return null;
  const seconds = Math.max(0, Math.round((Date.parse(run.finished_at) - Date.parse(run.started_at)) / 1000));
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
}

export function JobsSettings({ project, remote }: { project: string | null; remote: boolean }) {
  const adapters = useAppStore(state => state.adapters);
  const personas = useAppStore(state => state.globalPersonas);
  const [jobs, setJobs] = useState<ScheduledJob[]>();
  const [historyJob, setHistoryJob] = useState<string>();
  const [history, setHistory] = useState<ScheduledJobRun[]>([]);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [editor, setEditor] = useState<{ id?: string; settings: ScheduledJobSettings }>();
  const [deleting, setDeleting] = useState<ScheduledJob>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = useRef(0);
  const { openMenu, contextMenu } = useContextMenu("Job options");

  const refresh = useCallback(async (signal?: AbortSignal) => {
    if (!project) return;
    const sequence = ++request.current;
    try {
      const rows = await api.scheduledJobs(project, signal);
      if (signal?.aborted || request.current !== sequence) return;
      setJobs(rows);
      const runs = historyJob ? await api.scheduledRuns(project, historyJob, signal) : [];
      if (!signal?.aborted && request.current === sequence) setHistory(runs);
    } catch (cause) {
      if (!signal?.aborted && request.current === sequence) {
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      if (!signal?.aborted && request.current === sequence) setHistoryLoading(false);
    }
  }, [project, historyJob]);

  useEffect(() => {
    const controller = new AbortController();
    void refresh(controller.signal);
    const interval = window.setInterval(() => void refresh(controller.signal), 5000);
    return () => { window.clearInterval(interval); controller.abort(); };
  }, [refresh]);

  if (!project) return <EmptyState icon={CalendarClock} title="Choose a project" hint="Scheduled jobs need a Git project." />;
  const harnesses = Object.entries(adapters).filter(([, adapter]) => adapter.enabled)
    .map(([id, adapter]) => ({ value: id, label: adapter.display_name }));
  const targets = [...harnesses.map(({ value, label }) => ({ value: `adapter:${value}`, label })),
    ...personas.map(persona => ({ value: `persona:${persona.handle}`, label: persona.display_name || `@${persona.handle}` }))];
  const action = async (execute: () => Promise<unknown>) => {
    setBusy(true);
    setError("");
    try { await execute(); await refresh(); }
    catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setBusy(false); }
  };

  return (
    <section className="space-y-6 text-sm">
      <div className="settings-card flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1 space-y-1">
          <h3 className="settings-heading">Scheduled jobs</h3>
          <p className="text-xs text-ink-muted">Run an instruction on a schedule. Jobs run {remote ? "in the background" : "while Meta-Harness is open"}.</p>
        </div>
        <Button variant="primary" icon={Plus} disabled={busy} onClick={() => {
          setError(""); setEditor({ settings: initialJobSettings() });
        }}>New job</Button>
      </div>
      {error && !editor && <p role="alert" className="text-neg">{error}</p>}
      {!jobs ? <div className="settings-card"><LoadingRows label="Loading scheduled jobs" /></div>
        : jobs.length === 0 ? <EmptyState icon={CalendarClock} title="No scheduled jobs yet"
          hint="Ask an agent to schedule something, or create a job." /> : (
          <div className="space-y-3">
            {jobs.map(job => {
              const last = job.last_run;
              const zone = job.settings.schedule.time_zone;
              const runAt = job.settings.schedule.descriptor?.run_at;
              const followUp = job.settings.target.kind === "follow_up" ? job.settings.target : undefined;
              const status = last ? runLabels[last.status] : null;
              return (
                <article key={job.id} className="space-y-3 rounded-card border border-line bg-panel p-3 sm:p-4">
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0 space-y-1">
                      <h3 className="text-sm font-medium [overflow-wrap:anywhere]">{job.settings.title}</h3>
                      <p className="text-xs text-ink-soft">{runAt
                        ? <>Runs once · <time dateTime={runAt}>{formatJobTime(runAt, undefined, false)}</time></>
                        : <>{job.preview?.description ?? "Custom schedule"} · {jobZoneLabel(zone)}</>}</p>
                      {followUp && <p className="text-xs text-ink-soft">Follow-up for @{followUp.handle}</p>}
                      {job.problem && <p role="alert" className="text-xs text-neg">{job.problem}</p>}
                      {job.settings.enabled && !runAt && <p className="text-xs text-ink-muted">Next run {formatJobTime(job.next_at, zone)}</p>}
                      {status && <Badge tone={status.tone}>{status.label}</Badge>}
                    </div>
                    <Switch ariaLabel={`Schedule ${job.settings.title}`} checked={job.settings.enabled}
                      disabled={busy || !!job.problem || !!runAt && !job.settings.enabled && Date.parse(runAt) <= Date.now()}
                      className="pointer-coarse:min-h-11 pointer-coarse:min-w-11"
                      onChange={enabled => void action(() => api.saveScheduledJob(project, { ...job.settings, enabled }, job.id))} />
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    {!runAt && <Button size="sm" disabled={busy || !!job.problem || !!last && (active(last) || last.status === "needs_review")}
                      onClick={() => void action(() => api.runScheduledJob(project, job.id))}>Run now</Button>}
                    <Button size="sm" variant="ghost" className="pointer-coarse:min-h-11" onClick={() => {
                      const next = historyJob === job.id ? undefined : job.id;
                      setHistory([]);
                      setHistoryLoading(!!next);
                      setHistoryJob(next);
                    }}>{historyJob === job.id ? "Hide history" : "View history"}</Button>
                    <IconButton size="sm" icon={MoreHorizontal} label={`Options for ${job.settings.title}`} aria-haspopup="menu"
                      className="pointer-coarse:min-h-11 pointer-coarse:min-w-11"
                      onClick={event => openMenu(contextMenuLocation(event, event.currentTarget), [
                        { label: "Edit", icon: Pencil, action: () => {
                          setError("");
                          setEditor({ id: job.id, settings: { ...job.settings,
                            schedule: { ...job.settings.schedule, descriptor: job.preview?.descriptor ?? job.settings.schedule.descriptor } } });
                        }},
                        { label: "Duplicate", icon: Copy, disabled: !!job.problem, action: () => {
                          setError("");
                          setEditor({ settings: { ...job.settings, title: `${job.settings.title} copy`.slice(0, 120),
                            schedule: { ...job.settings.schedule, descriptor: job.preview?.descriptor ?? job.settings.schedule.descriptor },
                          } });
                        }},
                        { label: "Delete", icon: Trash2, tone: "danger", action: () => setDeleting(job) },
                      ])} />
                  </div>
                  {historyJob === job.id && <ul className="divide-y divide-line border-t border-line text-xs">
                    {history.map(run => {
                      const state = runLabels[run.status];
                      const elapsed = duration(run);
                      return <li key={run.id} className="space-y-1 py-2">
                        <div className="flex flex-wrap items-center gap-2">
                          <Badge tone={state.tone}>{state.label}</Badge>
                          <time dateTime={run.scheduled_at}>{formatJobTime(run.started_at ?? run.scheduled_at, runAt ? undefined : zone)}</time>
                          {elapsed && <span className="whitespace-nowrap tabular-nums">{elapsed}</span>}
                          {run.session_id && <Button size="sm" variant="ghost" onClick={() => {
                            void useAppStore.getState().selectSession(run.session_id!);
                            useAppStore.getState().setSettingsOpen(false);
                          }}>Open chat</Button>}
                          {active(run) && <Button size="sm" disabled={busy}
                            onClick={() => void action(() => api.cancelScheduledRun(project, job.id, run.id))}>Cancel run</Button>}
                          {run.status === "needs_review" && <Button size="sm" disabled={busy}
                            onClick={() => void action(() => api.reviewScheduledRun(project, job.id, run.id))}>Mark reviewed</Button>}
                        </div>
                        {run.detail && <p className="text-ink-muted">{run.detail}</p>}
                      </li>;
                    })}
                    {historyLoading ? <li className="pt-2"><LoadingRows label="Loading run history" rows={2} /></li>
                      : !history.length && <li className="pt-2 text-ink-muted">This job has no runs yet.</li>}
                  </ul>}
                </article>
              );
            })}
          </div>
        )}
      {contextMenu}
      {editor && <JobEditor initial={editor.settings} editing={!!editor.id} targets={targets} harnesses={harnesses}
        saving={busy} error={error} onCancel={() => setEditor(undefined)}
        onSave={settings => void action(async () => {
          await api.saveScheduledJob(project, settings, editor.id);
          setEditor(undefined);
        })} />}
      {deleting && <ConfirmDialog title="Delete this scheduled job?"
        body={`This removes “${deleting.settings.title}” and its run history.`} confirmLabel="Delete job" tone="danger"
        onDecide={approved => {
          const id = deleting.id;
          setDeleting(undefined);
          if (approved) void action(() => api.deleteScheduledJob(project, id));
        }} />}
    </section>
  );
}
