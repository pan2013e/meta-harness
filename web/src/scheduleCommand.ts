import type { ScheduledJobSettings, ScheduledJobTarget } from "./types/api";

export function parseScheduleCommand(source: string, timeZone: string, adapters: ReadonlySet<string>): ScheduledJobSettings {
  const match = source.trim().match(/^\/schedule\s+weekly\s+(mon|tue|wed|thu|fri|sat|sun)\s+(\d{1,2}):(\d{2})\s+(?:(@[a-z0-9_-]+)\s+)?([\s\S]+)$/i);
  if (!match || Number(match[2]) > 23 || Number(match[3]) > 59 || !match[5].trim()) {
    throw new Error("Use /schedule weekly mon 03:00 @codex followed by the job instruction.");
  }
  const handle = match[4]?.slice(1).toLowerCase();
  const target: ScheduledJobTarget = !handle || handle === "orchestrator" ? { kind: "orchestrator" } :
    adapters.has(handle) ? { kind: "adapter", adapter_id: handle } : { kind: "persona", handle };
  const instruction = match[5].trim();
  return {
    title: instruction.split("\n", 1)[0].slice(0, 120),
    instruction,
    schedule: { cron: `${Number(match[3])} ${Number(match[2])} * * ${match[1].toUpperCase()}`, time_zone: timeZone, catch_up_minutes: 360 },
    enabled: true, target, approval_timeout_minutes: 480, fetch_and_fast_forward: false,
  };
}
