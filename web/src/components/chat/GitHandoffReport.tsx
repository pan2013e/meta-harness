import { ChevronRight } from "lucide-react";
import { Tooltip } from "../common/Tooltip";
import { lazy, Suspense, useState } from "react";
import { useChatStore } from "../../store/chatStore";
import { Button } from "../common/Button";
import type { ChatMessage } from "../../types/api";

const InterruptedGitDialog = lazy(() => import("../modals/InterruptedGitDialog").then(module => ({
  default: module.InterruptedGitDialog,
})));

interface ChangedPaths {
  count: number;
  paths: string[];
}

interface HandoffReport {
  reported_commit: string | null;
  commit_exists: boolean;
  changes: { staged: ChangedPaths; unstaged: ChangedPaths; untracked: ChangedPaths } | null;
  recovery_ref: string | null;
}

export function GitHandoffReport({ message }: { message: ChatMessage }) {
  const report = message.metadata.git_handoff_report as HandoffReport;
  const [reviewing, setReviewing] = useState(false);
  const archived = useChatStore(state => state.activeSession?.archived_at != null);
  const groups = report.changes && [
    { label: "Staged", ...report.changes.staged },
    { label: "Unstaged", ...report.changes.unstaged },
    { label: "Untracked", ...report.changes.untracked },
  ];

  return (
    <div className="px-4 py-2 sm:px-6">
      <section aria-label="What survived" className="mx-auto max-w-[48rem] space-y-2 rounded-lg border border-warn/30 bg-warn-soft px-3 py-2 text-xs text-ink">
        <h3 className="font-semibold">What survived</h3>
        {report.reported_commit ? (
          <p className="flex flex-wrap items-center gap-2">
            <Tooltip asChild text={report.reported_commit}>
              <code tabIndex={0} className="select-text rounded-md bg-panel px-1.5 py-0.5 font-mono">
                {report.reported_commit.slice(0, 7)}
              </code>
            </Tooltip>
            <span>{report.commit_exists ? "Commit available" : "Commit could not be verified"}</span>
          </p>
        ) : <p>Git could not identify the turn’s commit.</p>}
        {groups ? <ul className="flex flex-wrap items-start gap-1.5">
          {groups.map(({ label, count, paths }) => <li key={label} className="min-w-0 max-w-full">
            {count > 0 ? <details className="group/paths">
              <summary className="flex min-h-7 cursor-pointer list-none items-center gap-1 rounded-md bg-panel px-2 text-ink hover:bg-hover pointer-coarse:min-h-11 [&::-webkit-details-marker]:hidden">
                <ChevronRight aria-hidden="true" className="size-3.5 text-ink-muted motion-safe:transition-transform group-open/paths:rotate-90" />
                {label} {count}
              </summary>
              <ul className="max-h-32 overflow-auto px-1.5 py-1 font-mono [overflow-wrap:anywhere]">
                {paths.map(path => <li key={path}>{path}</li>)}
                {count > paths.length && <li>{count - paths.length} more</li>}
              </ul>
            </details> : <span className="inline-flex min-h-7 items-center px-1 text-ink-soft pointer-coarse:min-h-11">{label} 0</span>}
          </li>)}
        </ul> : <p>Git could not list the checkout’s changes.</p>}
        {report.recovery_ref && <p className="flex items-center gap-2 text-ink-soft">
          <span className="shrink-0">Recovery ref</span>
          <Tooltip asChild text={report.recovery_ref}>
            <code tabIndex={0} className="min-w-0 select-all overflow-x-auto whitespace-nowrap rounded-md bg-panel px-1.5 py-1 font-mono text-2xs text-ink">{report.recovery_ref}</code>
          </Tooltip>
        </p>}
        {message.metadata.forked_history !== true &&
          <Button type="button" variant="secondary" size="sm" className="ring-1 ring-line-strong" onClick={() => setReviewing(true)}>Interrupted Git work</Button>}
      </section>
      {reviewing && <Suspense fallback={null}>
        <InterruptedGitDialog session={message.session_id} archived={archived} focusTurn={message.turn_id ?? undefined} onClose={() => setReviewing(false)} />
      </Suspense>}
    </div>
  );
}
