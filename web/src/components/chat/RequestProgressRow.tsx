import { Fragment, memo } from "react";
import { ArrowUpRight, ChevronRight, ListChecks } from "lucide-react";
import { useAppStore } from "../../store/useAppStore";
import { useChatStore } from "../../store/chatStore";
import { reportInAppError } from "../../inAppNotifications";
import type { ChatMessage, SketchboardPlanRun } from "../../types/api";
import type { ProgressEntry, RequestProgress } from "./requestProgress";
import { settledPlanTasks } from "../whiteboard/planProgress";
import { Button } from "../common/Button";


const rowClass = "mx-auto my-1 max-w-[48rem] px-4 sm:px-6";
const panelClass = "group/progress rounded-lg border border-line bg-elevated/60 text-xs";
const summaryClass = "flex cursor-pointer list-none items-center gap-2 select-none rounded-lg px-3 py-2 pointer-coarse:min-h-11 [&::-webkit-details-marker]:hidden text-ink hover:bg-hover focus-visible:outline-2 focus-visible:outline-brand-ink";

const jumpClass = "inline-flex min-h-7 items-center gap-1.5 rounded-md px-1.5 py-0.5 text-left hover:bg-hover hover:text-ink pointer-coarse:min-h-11";

type Jump = (message: ChatMessage) => void;

function Entries({ entries, onJump }: { entries: ProgressEntry[]; onJump: Jump }) {
  return <ul className="space-y-1">
    {entries.map(entry => <li key={entry.id}>
      <Button variant="plain" onClick={() => onJump(entry.message)}
        className={`${jumpClass} ${entry.issue ? "text-warn" : "text-ink-soft"}`}>
        <ArrowUpRight aria-hidden="true" className="size-3.5 shrink-0 text-ink-muted" />
        {entry.label}
      </Button>
    </li>)}
  </ul>;
}

export const RequestProgressRow = memo(function RequestProgressRow({ progress, trace, onJump, expanded, onExpandedChange }: {
  progress?: RequestProgress; trace: ChatMessage[]; onJump: Jump; expanded: boolean; onExpandedChange: (expanded: boolean) => void;
}) {
  const issueCount = progress?.outcomes.filter(entry => entry.issue).length ?? 0;
  const turns = useChatStore(state => state.requestTurns);
  const helpers = new Set(trace.flatMap(message =>
    message.turn_id && turns[message.turn_id]?.helper ? [message.turn_id] : []));
  const working = [...helpers].filter(id => turns[id].status === "running").length;
  const count = working || helpers.size;
  const helperLabel = count ? `${count} helper${count === 1 ? "" : "s"}${working ? " working" : ""}` : "";
  const handles = progress ? [...progress.agents.keys()] : [];
  const states = progress ? [...progress.agents.values()] : [];
  const active = states.filter(label => ["Starting", "Working", "Running tool", "Consulting"].includes(label)).length;
  const waiting = states.filter(label => label.startsWith("Waiting for") || label === "Awaiting confirmation").length;
  const merged = trace.some(message => message.metadata.merged_sha) ||
    progress?.outcomes.some(entry => entry.message.metadata.merged_sha);
  const checkPassed = trace.some(message => message.metadata.kind === "post_merge_check_passed" ||
    message.metadata.kind === "workflow_check_passed");
  const detail = progress?.disagreements.length ? "Review disagreement"
    : issueCount ? `${issueCount} recorded ${issueCount === 1 ? "issue" : "issues"}`
    : waiting ? `${waiting} waiting`
    : progress?.checkRunning ? "Check running"
    : active ? `${active} active`
    : checkPassed ? "Check passed"
    : helperLabel || (merged ? "Changes integrated"
    : trace.length ? `${trace.length} routine ${trace.length === 1 ? "update" : "updates"}` : "");
  return <section className={rowClass} aria-label="Request progress">
    <Button variant="plain" aria-expanded={expanded} onClick={() => onExpandedChange(!expanded)}
      className="flex min-h-7 max-w-full items-center gap-1.5 text-left text-xs text-ink-muted hover:text-ink pointer-coarse:min-h-11">
      <ChevronRight aria-hidden="true" className={`size-3.5 shrink-0 ${expanded ? "rotate-90" : ""}`} />
      {progress && <>
        <span className="shrink-0">{handles.length} {handles.length === 1 ? "agent" : "agents"}</span>
        <span aria-hidden="true">·</span>
        <span className="flex min-w-0 items-center gap-1.5 overflow-hidden">
          {handles.map((handle, index) => <Fragment key={handle}>
            {index > 0 && <span aria-hidden="true">·</span>}
            <span className="truncate">@{handle}</span>
          </Fragment>)}
        </span>
      </>}
      {detail && <>
        {progress && <span aria-hidden="true">·</span>}
        <span className={`shrink-0 ${waiting || issueCount || progress?.disagreements.length ? "text-warn" : ""}`}>{detail}</span>
      </>}
    </Button>
    {expanded && progress && <div className="ml-1.5 space-y-0.5 border-l border-line pl-2 text-xs">
        <ul aria-label="Agent states" className="flex flex-wrap gap-x-4 gap-y-1 px-1.5">
          {[...progress.agents].map(([handle, label]) => <li key={handle} className="inline-flex max-w-full items-center gap-1 py-0.5 text-ink-muted [overflow-wrap:anywhere]">
            <span className="text-ink-soft">@{handle}</span><span aria-hidden="true">·</span><span>{label}</span>
          </li>)}
        </ul>
        {!!progress.assignments.length && <Entries entries={progress.assignments} onJump={onJump} />}
        {progress.disagreements.map(group => <div key={group.revision} className="space-y-1">
          <h3 className="font-medium text-warn">Review disagreement on {group.revision.slice(0, 12)}</h3>
          <Entries entries={group.verdicts} onJump={onJump} />
        </div>)}
        {!!progress.outcomes.length && <div className="space-y-1">
          <h3 className="px-1.5 text-2xs font-medium text-ink-muted">Recorded outcomes</h3>
          <Entries entries={progress.outcomes} onJump={onJump} />
        </div>}
      </div>}
  </section>;
});

export function ChatPlanProgress({ plan, replies, onJump }: {
  plan: SketchboardPlanRun; replies: Map<string, { message: ChatMessage }>; onJump: Jump;
}) {
  const titles = new Map(plan.tasks.map(task => [task.card_id, task.title]));
  return <section className={`${rowClass} w-full shrink-0`} aria-label="Sketchboard plan progress">
    <details className={panelClass}>
      <summary className={summaryClass}>
        <ChevronRight aria-hidden="true" className="size-3.5 shrink-0 group-open/progress:rotate-90" />
        <span className="inline-flex flex-wrap items-center gap-x-2 gap-y-1">
          <ListChecks aria-hidden="true" className="size-3.5 text-brand-ink" />
          <span className="font-medium">Sketchboard plan</span>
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
        <Button type="button" variant="ghost" size="sm" onClick={() => {
          void useAppStore.getState().openWhiteboard({ boardId: plan.board_id }).catch(reportInAppError);
        }}>Open Sketchboard</Button>
      </div>
    </details>
  </section>;
}
