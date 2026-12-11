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
          <p><code className="select-text [overflow-wrap:anywhere]">{report.reported_commit}</code> · {report.commit_exists ? "Commit available" : "Commit could not be verified"}</p>
        ) : <p>Git could not identify the turn’s commit.</p>}
        {groups ? <ul className="flex flex-wrap gap-x-4 gap-y-1">
          {groups.map(({ label, count, paths }) => <li key={label}>
            {count > 0 ? <details>
              <summary className="cursor-pointer">{label} ({count})</summary>
              <ul className="max-h-32 overflow-auto py-1 font-mono [overflow-wrap:anywhere]">
                {paths.map(path => <li key={path}>{path}</li>)}
                {count > paths.length && <li>{count - paths.length} more</li>}
              </ul>
            </details> : <span>{label} (0)</span>}
          </li>)}
        </ul> : <p>Git could not list the checkout’s changes.</p>}
        {report.recovery_ref && <p>Recovery ref <code className="select-text [overflow-wrap:anywhere]">{report.recovery_ref}</code></p>}
        {message.metadata.forked_history !== true &&
          <Button type="button" variant="secondary" size="sm" onClick={() => setReviewing(true)}>Interrupted Git work</Button>}
      </section>
      {reviewing && <Suspense fallback={null}>
        <InterruptedGitDialog session={message.session_id} archived={archived} focusTurn={message.turn_id ?? undefined} onClose={() => setReviewing(false)} />
      </Suspense>}
    </div>
  );
}
