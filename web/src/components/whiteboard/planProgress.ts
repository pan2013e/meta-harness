import type { SketchboardPlanRun } from "../../types/api";

export function settledPlanTasks(plan: SketchboardPlanRun): number {
  return plan.tasks.filter(task => task.status === "done" || task.status === "skipped").length;
}
