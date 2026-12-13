import { NumberStepper } from "../common/NumberStepper";
import { technicalInput } from "../common/textInput";
import { useEffect, useId, useMemo, useState } from "react";
import { api } from "../../api/client";
import type { JobFrequency, JobWeekday, ScheduleDescriptor, SchedulePreview, ScheduledJobSettings } from "../../types/api";
import { AdvancedSettings } from "../common/AdvancedSettings";
import { Button } from "../common/Button";
import { Checkbox, SearchInput, Select, Switch } from "../common/FormControls";
import { HelpBubble } from "../common/HelpBubble";
import { LoadingRows } from "../common/LoadingRows";
import { ModalDialog } from "./ModalDialog";

const frequencies: readonly [JobFrequency, string][] = [
  ["once", "Once"], ["hourly", "Hourly"], ["daily", "Daily"], ["weekdays", "Weekdays"], ["weekly", "Weekly"], ["monthly", "Monthly"],
];
const weekdays: readonly JobWeekday[] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

export function initialJobSettings(): ScheduledJobSettings {
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  return {
    title: "", instruction: "", enabled: true, target: { kind: "orchestrator" },
    schedule: { cron: "", time_zone: zone, catch_up_minutes: 360,
      descriptor: { frequency: "daily", time: "09:00", time_zone: zone } },
    approval_timeout_minutes: 480, max_run_minutes: 120, fetch_and_fast_forward: false,
  };
}

function localDateTime(value: string) {
  const time = new Date(value);
  return new Date(time.getTime() - time.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}

export function formatJobTime(value: string, zone?: string, includeWeekday = true) {
  const time = new Date(value);
  const options: Intl.DateTimeFormatOptions = { weekday: includeWeekday ? "short" : undefined, month: "short", day: "numeric", hour: "numeric", minute: "2-digit" };
  try { return time.toLocaleString([], { ...options, timeZone: zone }); }
  catch { return time.toLocaleString([], { ...options, timeZone: "UTC", timeZoneName: "short" }); }
}

export function jobZoneLabel(zone: string) {
  try {
    return new Intl.DateTimeFormat(undefined, { timeZone: zone, timeZoneName: "longGeneric" })
      .formatToParts(new Date()).find(({ type }) => type === "timeZoneName")?.value ?? zone;
  } catch {
    return zone;
  }
}

interface Choice { value: string; label: string }

export function JobEditor({ initial, editing, targets, harnesses, saving, error, onCancel, onSave }: {
  initial: ScheduledJobSettings;
  editing: boolean;
  targets: Choice[];
  harnesses: Choice[];
  saving: boolean;
  error: string;
  onCancel: () => void;
  onSave: (value: ScheduledJobSettings) => void;
}) {
  const [settings, setSettings] = useState(initial);
  const [titleEdited, setTitleEdited] = useState(!!initial.title.trim());
  const [advanced, setAdvanced] = useState(() => !initial.schedule.descriptor);
  const [custom, setCustom] = useState(!initial.schedule.descriptor);
  const [rawCron, setRawCron] = useState(initial.schedule.descriptor ? "" : initial.schedule.cron);
  const [zoneQuery, setZoneQuery] = useState("");
  const [descriptor, setDescriptor] = useState<ScheduleDescriptor>(() => initial.schedule.descriptor ?? {
    frequency: "daily", time: "09:00", time_zone: initial.schedule.time_zone,
  });
  const initialRunAt = initial.schedule.descriptor?.run_at;
  const [date, setDate] = useState(() => initialRunAt ? localDateTime(initialRunAt).slice(0, 10) : "");
  const [time, setTime] = useState(() => initialRunAt ? localDateTime(initialRunAt).slice(11) : "");
  const [preview, setPreview] = useState<SchedulePreview>();
  const [previewError, setPreviewError] = useState("");
  const enabledId = useId();
  const timeZoneId = useId();
  const once = !custom && descriptor.frequency === "once";
  const followUp = settings.target.kind === "follow_up" ? settings.target : undefined;
  const zone = once ? Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC" : descriptor.time_zone;
  const localInput = `${date}T${time}`;
  const instant = new Date(localInput);
  const runAt = !date || !time || !Number.isFinite(instant.getTime()) ? undefined
    : initialRunAt && localDateTime(initialRunAt) === localInput ? initialRunAt
    : localDateTime(instant.toISOString()) === localInput ? instant.toISOString() : undefined;
  const pastRun = once && settings.enabled && !!runAt && Date.parse(runAt) <= Date.now();
  const schedule = useMemo(() => ({
    cron: custom ? rawCron : "",
    catch_up_minutes: settings.schedule.catch_up_minutes,
    time_zone: zone,
    ...(custom ? {} : { descriptor: once
      ? { frequency: "once" as const, time: "", run_at: runAt, time_zone: zone }
      : descriptor }),
  }), [custom, rawCron, descriptor, settings.schedule.catch_up_minutes, once, runAt, zone]);

  useEffect(() => {
    const controller = new AbortController();
    setPreview(undefined);
    setPreviewError("");
    if (once && !runAt) return;
    const timer = window.setTimeout(() => void api.previewJobSchedule(schedule, controller.signal).then((result) => {
      if (!controller.signal.aborted) setPreview(result);
    }).catch((failure: unknown) => {
      if (!controller.signal.aborted) setPreviewError(failure instanceof Error ? failure.message : "The schedule is unavailable.");
    }), 220);
    return () => { window.clearTimeout(timer); controller.abort(); };
  }, [schedule, once, runAt]);

  const field = <K extends keyof ScheduledJobSettings,>(key: K, value: ScheduledJobSettings[K]) =>
    setSettings(previous => ({ ...previous, [key]: value }));
  const easy = (patch: Partial<ScheduleDescriptor>) => {
    setDescriptor(previous => ({ ...previous, ...patch }));
    setCustom(false);
  };
  const chooseDay = (day: JobWeekday) => {
    const selected = descriptor.days ?? [];
    easy({ days: selected.includes(day) ? selected.filter(value => value !== day) : [...selected, day] });
  };
  const target = settings.target.kind === "adapter" ? "adapter:" + settings.target.adapter_id
    : settings.target.kind === "persona" ? "persona:" + settings.target.handle : settings.target.kind === "memory_tidy" ? "memory_tidy" : "";
  const zoneOptions = [...new Set([descriptor.time_zone, ...(Intl.supportedValuesOf?.("timeZone") ?? [])])]
    .filter(zone => zone === descriptor.time_zone || zone.toLowerCase().includes(zoneQuery.trim().toLowerCase()))
    .map(zone => ({ label: zone.replaceAll("_", " "), value: zone }));

  return <ModalDialog label={editing ? "Edit scheduled job" : "New scheduled job"} onClose={onCancel}
    presentation="mobile-sheet" className="max-w-2xl overflow-hidden border border-line-strong bg-panel shadow-xl">
    <form className="flex max-h-[inherit] flex-col" onSubmit={event => {
      event.preventDefault();
      if (preview && !pastRun && settings.title.trim() && settings.instruction.trim()) onSave({ ...settings, schedule });
    }}>
      <h2 className="shrink-0 border-b border-line px-4 py-3 text-lg font-semibold">{editing ? "Edit job" : "New job"}</h2>
      <div className="min-h-0 flex-1 overflow-y-auto">
      <fieldset disabled={saving} className="min-w-0 space-y-4 p-4 text-sm sm:space-y-6">
        <label className="grid gap-2">
          What should happen?
          <textarea {...technicalInput} rows={2} required className="mh-textarea" placeholder="e.g. Update dependencies and open a draft PR if tests pass"
            value={settings.instruction} onChange={event => {
              const instruction = event.target.value;
              setSettings(previous => ({ ...previous, instruction,
                title: titleEdited ? previous.title : Array.from(instruction.trim().split("\n", 1)[0]).slice(0, 120).join(""),
              }));
            }} />
        </label>
        <label className="grid gap-2">Title
          <input type="text" required maxLength={120} className="mh-input" value={settings.title}
            onChange={event => { setTitleEdited(true); field("title", event.target.value); }} />
        </label>
        <section className="space-y-2">
          <h3 className="font-medium">How often?</h3>
          {custom && <p className="text-xs text-ink-muted">This job uses a custom schedule.</p>}
          <div role="group" aria-label="How often?" className="flex flex-wrap gap-1 sm:gap-2">
            {frequencies.filter(([value]) => !followUp || value === "once").map(([value, label]) => <Button key={value} aria-pressed={!custom && descriptor.frequency === value}
              variant="ghost" className={`border px-2 pointer-coarse:min-h-11 ${!custom && descriptor.frequency === value
                ? "border-brand bg-brand-soft text-brand-ink" : "border-line"}`}
              onClick={() => easy({ frequency: value, time: descriptor.time || "09:00", ...(value === "weekly" && !descriptor.days?.length ? { days: ["mon"] } : {}),
                ...(value === "monthly" && !descriptor.day_of_month ? { day_of_month: 1 } : {}),
              })}>{label}</Button>)}
          </div>
          {!custom && descriptor.frequency === "weekly" && <div role="group" aria-label="Days of the week" className="flex flex-wrap gap-2">
            {weekdays.map(day => <label key={day} className="inline-flex min-h-10 items-center gap-2 rounded-md border border-line px-2">
              <Checkbox checked={descriptor.days?.includes(day) ?? false} onChange={() => chooseDay(day)} />
              <span className="capitalize">{day}</span>
            </label>)}
          </div>}
          {!custom && descriptor.frequency === "monthly" && <div className="flex flex-wrap items-center gap-3">
            <div className="space-y-1">
              <label htmlFor="scheduled-month-day" className="text-sm font-medium">Day of the month</label>
              <NumberStepper id="scheduled-month-day" label="Day of the month" value={typeof descriptor.day_of_month === "number" ? descriptor.day_of_month : 1}
                min={1} max={28} disabled={descriptor.day_of_month === "last"} onChange={day_of_month => easy({ day_of_month })} />
            </div>
            <label className="flex min-h-11 items-center gap-2">
              <Checkbox checked={descriptor.day_of_month === "last"} onChange={checked => easy({ day_of_month: checked ? "last" : 1 })} />
              Last day of the month
            </label>
          </div>}
          {once && <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <label className="grid min-w-0 gap-2">Date
              <input type="date" required className="mh-input min-w-0 pointer-coarse:min-h-11" value={date}
                onChange={event => setDate(event.target.value)} />
            </label>
            <label className="grid min-w-0 gap-2">Time
              <input type="time" required className="mh-input min-w-0 pointer-coarse:min-h-11" value={time}
                onChange={event => setTime(event.target.value)} />
            </label>
          </div>}
          {!custom && !once && (descriptor.frequency === "hourly" ? <label className="grid max-w-32 gap-2">At minute
            <input type="number" min={0} max={59} className="mh-input" value={Number(descriptor.time.split(":")[1])}
              onChange={event => easy({ time: `00:${String(Number(event.target.value)).padStart(2, "0")}` })} />
          </label> : <label className="grid max-w-44 gap-2">At what time?
            <input type="time" required className="mh-input" value={descriptor.time} onChange={event => easy({ time: event.target.value })} />
          </label>)}
          <div className="flex flex-wrap items-center gap-2 text-xs text-ink-muted">
            <span>{jobZoneLabel(zone)} ({zone})</span>
            {!once && <Button size="sm" variant="ghost" onClick={() => {
              setAdvanced(true);
              window.requestAnimationFrame(() => document.getElementById(timeZoneId)?.focus());
            }}>Change time zone</Button>}
          </div>
        </section>
        <section className="space-y-2">
          <h3 className="font-medium">Who runs it?</h3>
          {followUp ? <p className="text-sm text-ink-soft">@{followUp.handle} in the originating chat</p> : <Select ariaLabel="Who runs it?" value={target} options={[{ value: "", label: "Orchestrator decides" }, ...targets, { value: "memory_tidy", label: "Memory tidy" }]}
            onChange={value => field("target", value === "memory_tidy" ? { kind: "memory_tidy" } : value.startsWith("adapter:") ? { kind: "adapter", adapter_id: value.slice(8) }
              : value.startsWith("persona:") ? { kind: "persona", handle: value.slice(8) } : { kind: "orchestrator" })} />}
          <div className="flex items-center justify-between gap-2"><label htmlFor={enabledId}>Enable this job</label>
            <Switch id={enabledId} checked={settings.enabled} className="pointer-coarse:min-h-11 pointer-coarse:min-w-11"
              onChange={value => field("enabled", value)} /></div>
        </section>
        <AdvancedSettings open={advanced} onOpenChange={setAdvanced}
          changed={Number(custom) + Number(settings.schedule.catch_up_minutes !== 360) + Number(settings.approval_timeout_minutes !== 480)
            + Number(settings.max_run_minutes !== 120) + Number(settings.fetch_and_fast_forward) + Number(!!settings.draft_pull_request)
            + Number(Object.values(settings.quota_reserve_percent ?? {}).some(value => value > 0))}
          reveal={!!previewError && custom} reset={() => {
            const defaults = initialJobSettings();
            setCustom(false); setRawCron("");
            setSettings(previous => ({ ...previous, approval_timeout_minutes: defaults.approval_timeout_minutes,
              max_run_minutes: defaults.max_run_minutes, quota_reserve_percent: {}, fetch_and_fast_forward: false,
              draft_pull_request: false, schedule: { ...previous.schedule, catch_up_minutes: defaults.schedule.catch_up_minutes } }));
            setDescriptor(previous => ({ ...previous, time_zone: defaults.schedule.time_zone }));
          }}>
          <div className="space-y-4">
            {!once && <><label className="grid gap-2"><span>Cron <HelpBubble topic="Cron">Use five fields for minute, hour, day, month, and weekday. For example, <code>0 9 * * MON-FRI</code> runs every weekday at 9 AM.</HelpBubble></span>
              <input {...technicalInput} className="mh-input font-mono pointer-coarse:min-h-10" value={custom ? rawCron : preview?.cron ?? ""} placeholder="e.g. 0 9 * * MON-FRI"
                onChange={event => { setRawCron(event.target.value); setCustom(!!event.target.value.trim()); }} /></label>
            <div className="space-y-2">
              <SearchInput ariaLabel="Search time zones" value={zoneQuery} onChange={setZoneQuery} placeholder="Search time zones" />
              <Select id={timeZoneId} ariaLabel="Time zone" value={descriptor.time_zone} options={zoneOptions}
                onChange={value => setDescriptor(previous => ({ ...previous, time_zone: value }))} />
            </div></>}
            <label className="grid gap-2"><span>Catch-up window <HelpBubble topic="Catch-up window">If the app was closed at the scheduled time, still run the job if it reopens within this many minutes. Use zero to skip missed runs.</HelpBubble></span>
              <input type="number" className="mh-input" required min={0} max={1440} value={settings.schedule.catch_up_minutes}
                onChange={event => field("schedule", { ...settings.schedule, catch_up_minutes: Number(event.target.value) })} /></label>
            {!followUp && <label className="grid gap-2"><span>Approval timeout <HelpBubble topic="Approval timeout">How many minutes a run waits for your approval before timing out.</HelpBubble></span>
              <input type="number" required className="mh-input" min={1} max={1440} value={settings.approval_timeout_minutes}
                onChange={event => field("approval_timeout_minutes", Number(event.target.value))} /></label>}
            <label className="space-y-1">Max run time (minutes)
              <input type="number" required className="mh-input" min={1} max={1440} value={settings.max_run_minutes}
                onChange={event => field("max_run_minutes", Number(event.target.value))} />
              <span className="block text-xs text-ink-muted">Stop agent work when a run exceeds this limit.</span>
            </label>
            {!followUp && <><div className="flex items-center justify-between gap-2"><span>Fetch and fast-forward <HelpBubble topic="Fetch and fast-forward">Fetch changes and update the base branch when Git can fast-forward it before the run.</HelpBubble></span>
              <Switch ariaLabel="Fetch and fast-forward" checked={settings.fetch_and_fast_forward} onChange={value => field("fetch_and_fast_forward", value)} /></div>
            <div className="flex items-center justify-between gap-2"><span>Open draft PR <HelpBubble topic="Open draft PR">Open a draft GitHub pull request for completed work when the project and sign-in support it.</HelpBubble></span>
              <Switch ariaLabel="Open draft PR" checked={settings.draft_pull_request ?? false} onChange={value => field("draft_pull_request", value)} /></div></>}
            {harnesses.length > 0 && <section className="space-y-2">
              <h3>Minimum remaining quota <HelpBubble topic="Minimum remaining quota">Wait for quota if this harness has less than this percentage of its plan left.</HelpBubble></h3>
              {harnesses.map(harness => <label className="flex items-center justify-between gap-2" key={harness.value}>{harness.label}
                <input type="number" className="mh-input w-24" min={0} max={100} value={settings.quota_reserve_percent?.[harness.value] ?? 0}
                  onChange={event => field("quota_reserve_percent", {
                    ...settings.quota_reserve_percent, [harness.value]: Number(event.target.value),
                  })} />
              </label>)}
            </section>}
          </div>
        </AdvancedSettings>
        {error && <p role="alert" className="text-neg">{error}</p>}
      </fieldset>
      </div>
      <footer className="shrink-0 space-y-2 border-t border-line bg-panel p-3 sm:p-4">
        <div className="space-y-1 rounded-md bg-inset p-3 text-xs" aria-live="polite">
          {preview && <p className="font-medium">{preview.description} · {once && runAt
            ? formatJobTime(runAt, zone, false) : jobZoneLabel(zone)}</p>}
          {preview && !once && <p className="text-ink-muted">Next {preview.next_runs.map(value => formatJobTime(value, zone)).join(" · ")}</p>}
          {previewError && <p className="text-neg">{previewError}</p>}
          {pastRun && <p className="text-neg">Choose a future date and time.</p>}
          {once && !runAt ? <p className="text-ink-soft">{date && time
            ? "That time is unavailable in your time zone." : "Choose a date and time."}</p>
            : !preview && !previewError && <LoadingRows label="Checking schedule" rows={2} />}
        </div>
        <div className="dialog-actions flex justify-end gap-2">
          <Button size="lg" className="pointer-coarse:min-h-11" onClick={onCancel}>Cancel</Button>
          <Button size="lg" className="pointer-coarse:min-h-11" type="submit" variant="primary" disabled={!preview || pastRun} loading={saving}>
            {editing ? "Save job" : "Create job"}
          </Button>
        </div>
      </footer>
    </form>
  </ModalDialog>;
}
