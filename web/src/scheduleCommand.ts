import type {
  JobFrequency, JobWeekday, ScheduleDescriptor, ScheduledJobSettings, ScheduledJobTarget,
} from "./types/api";

const weekdays: readonly JobWeekday[] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

function invalidSchedule() {
  return new Error("Use /schedule daily 09:00, weekdays 18:30, weekly mon,thu 09:00, monthly 1 09:00, or hourly 15. Add the job instruction after the schedule.");
}

export function parseScheduleCommand(source: string, timeZone: string, adapters: ReadonlySet<string>): ScheduledJobSettings {
  const match = source.trim().match(/^\/schedule\s+(hourly|daily|weekdays|weekly|monthly)\s+([\s\S]+)$/i);
  if (!match) throw invalidSchedule();
  const frequency = match[1].toLowerCase() as JobFrequency;
  let rest = match[2];
  const descriptor: ScheduleDescriptor = { frequency, time: "00:00", time_zone: timeZone };

  if (frequency === "weekly" || frequency === "monthly") {
    const value = rest.match(/^(\S+)\s+([\s\S]+)$/);
    if (!value) throw invalidSchedule();
    rest = value[2];
    if (frequency === "weekly") {
      const days = value[1].toLowerCase().split(",");
      if (!days.every((day): day is JobWeekday => weekdays.includes(day as JobWeekday))) throw invalidSchedule();
      descriptor.days = [...new Set(days)];
    } else if (value[1].toLowerCase() === "last") {
      descriptor.day_of_month = "last";
    } else {
      const day = Number(value[1]);
      if (!/^\d{1,2}$/.test(value[1]) || day < 1 || day > 28) throw invalidSchedule();
      descriptor.day_of_month = day;
    }
  }

  const timed = rest.match(frequency === "hourly"
    ? /^(\d{1,2})\s+([\s\S]+)$/ : /^(\d{1,2}:\d{2})\s+([\s\S]+)$/);
  if (!timed) throw invalidSchedule();
  const [hours, minutes] = (frequency === "hourly" ? `0:${timed[1]}` : timed[1]).split(":").map(Number);
  if (hours > 23 || minutes > 59) throw invalidSchedule();
  descriptor.time = `${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}`;
  const remainder = timed[2].match(/^(?:(@[a-z0-9_-]+)\s+)?([\s\S]+)$/i);
  const instruction = remainder?.[2].trim();
  if (!instruction || /^@[a-z0-9_-]+$/i.test(instruction)) throw invalidSchedule();
  const handle = remainder?.[1]?.slice(1).toLowerCase();
  const target: ScheduledJobTarget = !handle || handle === "orchestrator" ? { kind: "orchestrator" } :
    adapters.has(handle) ? { kind: "adapter", adapter_id: handle } : { kind: "persona", handle };

  return {
    title: Array.from(instruction.split("\n", 1)[0]).slice(0, 120).join(""),
    instruction,
    schedule: { cron: "", time_zone: timeZone, descriptor, catch_up_minutes: 360 },
    enabled: true, target, approval_timeout_minutes: 480, max_run_minutes: 120, fetch_and_fast_forward: false,
  };
}
