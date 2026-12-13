import { lazy, memo, Suspense } from "react";
import { ChevronRight, GitBranch, ListChecks } from "lucide-react";
import { useAppStore } from "../../store/useAppStore";
import { reportInAppError } from "../../inAppNotifications";
import type { ChatMessage, SketchboardPlanRun } from "../../types/api";
import type { ProgressEntry, RequestProgress } from "./requestProgress";
import { settledPlanTasks } from "../whiteboard/planProgress";
import { workflowTitles } from "./workflowTemplates";
import { Button } from "../common/Button";

const WorkflowControls = lazy(() => import("./WorkflowControls").then(module => ({ default: module.WorkflowControls })));

const rowClass = "mx-auto my-1 max-w-[48rem] px-4 sm:px-6";
const panelClass = "group/progress rounded-lg border border-line bg-elevated/60 text-xs";
const summaryClass = "flex cursor-pointer list-none items-center gap-2 select-none rounded-lg px-3 py-2 pointer-coarse:min-h-11 [&::-webkit-details-marker]:hidden text-ink hover:bg-hover focus-visible:outline-2 focus-visible:outline-brand-ink";

const jumpClass = "inline-flex items-center text-left underline-offset-2 hover:underline pointer-coarse:min-h-11";

type Jump = (message: ChatMessage) => void;

function Entries({ entries, onJump }: { entries: ProgressEntry[]; onJump: Jump }) {
  return <ul className="space-y-1">
    {entries.map(entry => <li key={entry.id}>
      <button type="button" onClick={() => onJump(entry.message)}
        className={`${jumpClass} ${entry.issue ? "text-warn" : "text-brand-ink"}`}>
        {entry.label}
      </button>
    </li>)}
  </ul>;
}

export const RequestProgressRow = memo(function RequestProgressRow({ progress, onJump, expanded, onExpandedChange }: {
  progress: RequestProgress; onJump: Jump; expanded: boolean; onExpandedChange: (expanded: boolean) => void;
}) {
  const issueCount = progress.outcomes.filter(entry => entry.issue).length;
  const states = [...progress.agents.values()];
  const active = states.filter(label => ["Starting", "Working", "Consulting"].includes(label)).length;
  const waiting = states.filter(label => label.startsWith("Waiting for") || label === "Awaiting confirmation").length;
  return <section className={rowClass} aria-label="Request progress">
    <details className={panelClass} open={expanded} onToggle={event => onExpandedChange(event.currentTarget.open)}>
      <summary className={summaryClass}>
        <ChevronRight aria-hidden="true" className="size-3.5 shrink-0 group-open/progress:rotate-90" />
        <span className="inline-flex flex-wrap items-center gap-x-2 gap-y-1">
          <GitBranch aria-hidden="true" className="size-3.5 text-brand-ink" />
          <span className="font-medium">Parallel work</span>
          <span className="text-ink-muted">{progress.agents.size} agents</span>
          {!!active && <span className="text-ink-soft">{active} active</span>}
          {!!waiting && <span className="text-warn">{waiting} waiting</span>}
          {!!progress.dispatchTasks && <span className="text-ink-muted">
            {progress.dispatchTasks} dispatch {progress.dispatchTasks === 1 ? "task" : "tasks"}
          </span>}
          {progress.checkRunning && <span className="text-ink-soft">Check running</span>}
          {!!issueCount && <span className="text-warn">{issueCount} recorded {issueCount === 1 ? "issue" : "issues"}</span>}
          {!!progress.disagreements.length && <span className="text-warn">Review disagreement</span>}
        </span>
      </summary>
      {expanded && <div className="max-h-72 space-y-3 overflow-auto border-t border-line px-3 py-2">
        <ul aria-label="Agent states" className="flex flex-wrap gap-1.5">
          {[...progress.agents].map(([handle, label]) => <li key={handle} className="rounded-md bg-panel px-2 py-1">
            <span className="font-medium text-ink">@{handle}</span> <span className="text-ink-soft">· {label}</span>
          </li>)}
        </ul>
        {!!progress.assignments.length && <div className="space-y-1">
          <h3 className="font-medium text-ink">Coordination</h3>
          <Entries entries={progress.assignments} onJump={onJump} />
        </div>}
        {progress.disagreements.map(group => <div key={group.revision} className="space-y-1">
          <h3 className="font-medium text-warn">Review disagreement on {group.revision.slice(0, 12)}</h3>
          <Entries entries={group.verdicts} onJump={onJump} />
        </div>)}
        {!!progress.outcomes.length && <div className="space-y-1">
          <h3 className="font-medium text-ink">Recorded outcomes</h3>
          <Entries entries={progress.outcomes} onJump={onJump} />
        </div>}
      </div>}
    </details>
  </section>;
});

export function ChatPlanProgress({ plan, replies, onJump }: {
  plan: SketchboardPlanRun; replies: Map<string, { message: ChatMessage }>; onJump: Jump;
}) {
  const titles = new Map(plan.tasks.map(task => [task.card_id, task.title]));
  return <section className={`${rowClass} w-full shrink-0`} aria-label={plan.workflow ? "Workflow progress" : "Sketchboard plan progress"}>
    <details className={panelClass}>
      <summary className={summaryClass}>
        <ChevronRight aria-hidden="true" className="size-3.5 shrink-0 group-open/progress:rotate-90" />
        <span className="inline-flex flex-wrap items-center gap-x-2 gap-y-1">
          <ListChecks aria-hidden="true" className="size-3.5 text-brand-ink" />
          <span className="font-medium">{plan.workflow ? workflowTitles[plan.workflow.template] : "Sketchboard plan"}</span>
          <span className="text-ink-muted">{settledPlanTasks(plan)} of {plan.tasks.length} settled</span>
          <span className="capitalize text-ink-soft">{plan.status}</span>
        </span>
      </summary>
      <div className="max-h-72 space-y-2 overflow-auto border-t border-line px-3 py-2">
        <ul className="space-y-2">
          {plan.tasks.map(task => {
            const reply = task.turn_id ? replies.get(task.turn_id)?.message : undefined;
            return <li key={task.card_id}>
              <p><span className="font-medium text-ink">{task.title}</span>
                {task.assignee && <span className="text-ink-muted"> · @{task.assignee}</span>}
                <span className="capitalize text-ink-soft"> · {task.status}</span>
              </p>
              {!!task.dependencies.length && <p className="text-ink-muted">
                After {task.dependencies.map(id => titles.get(id) ?? id).join(", ")}
              </p>}
              {task.outcome && <p className={task.status === "failed" ? "text-warn" : "text-ink-soft"}>{task.outcome}</p>}
              {reply && <button type="button" className={`${jumpClass} text-brand-ink`} onClick={() => onJump(reply)}>View reply</button>}
            </li>;
          })}
        </ul>
        {plan.workflow ? <Suspense fallback={null}><WorkflowControls plan={plan} /></Suspense> : <Button type="button" variant="ghost" size="sm" onClick={() => {
          void useAppStore.getState().openWhiteboard({ boardId: plan.board_id }).catch(reportInAppError);
        }}>Open Sketchboard</Button>}
      </div>
    </details>
  </section>;
}
