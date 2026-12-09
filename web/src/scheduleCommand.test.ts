import { expect, test } from "vitest";
import { parseScheduleCommand } from "./scheduleCommand";

test("builds an explicit weekly job without treating the task body as cron", () => {
  const settings = parseScheduleCommand("/schedule weekly mon 03:15 @codex Check dependencies", "Asia/Singapore", new Set(["codex"]));
  expect(settings.schedule.descriptor).toEqual({
    frequency: "weekly", time: "03:15", days: ["mon"], time_zone: "Asia/Singapore",
  });
  expect(settings.target).toEqual({ kind: "adapter", adapter_id: "codex" });
  expect(settings.instruction).toBe("Check dependencies");
  expect(() => parseScheduleCommand("/schedule weekly fri 25:15 @codex Test", "UTC", new Set())).toThrow("Use /schedule");
});

test.each([
  ["daily 9:00", { frequency: "daily", time: "09:00" }],
  ["weekdays 18:30", { frequency: "weekdays", time: "18:30" }],
  ["monthly 1 09:00", { frequency: "monthly", time: "09:00", day_of_month: 1 }],
  ["monthly last 09:00", { frequency: "monthly", time: "09:00", day_of_month: "last" }],
  ["hourly 15", { frequency: "hourly", time: "00:15" }],
])("parses %s", (command, expected) => {
  expect(parseScheduleCommand(`/schedule ${command} Check a build`, "UTC", new Set()).schedule.descriptor)
    .toMatchObject(expected);
});
