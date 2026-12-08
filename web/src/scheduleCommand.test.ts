import { expect, test } from "vitest";
import { parseScheduleCommand } from "./scheduleCommand";

test("builds an explicit weekly job without treating the task body as cron", () => {
  const settings = parseScheduleCommand("/schedule weekly mon 03:15 @codex Check dependencies", "Asia/Singapore", new Set(["codex"]));
  expect(settings.schedule).toEqual({ cron: "15 3 * * MON", time_zone: "Asia/Singapore", catch_up_minutes: 360 });
  expect(settings.target).toEqual({ kind: "adapter", adapter_id: "codex" });
  expect(settings.instruction).toBe("Check dependencies");
  expect(() => parseScheduleCommand("/schedule weekly fri 25:15 @codex Test", "UTC", new Set())).toThrow("Use /schedule");
});
