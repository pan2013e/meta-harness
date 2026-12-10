import { Button } from "../common/Button";
import { RotateCcw, User, Bot, History } from "lucide-react";
import type { WhiteboardRevisionEntry } from "../../types/api";

function formatRelativeTime(timestampMs: number): string {
  const diffSec = Math.max(0, Math.floor((Date.now() - timestampMs) / 1000));
  if (diffSec < 60) return "just now";
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h ago`;
  const diffDays = Math.floor(diffHr / 24);
  return `${diffDays}d ago`;
}

export function HistoryPopover({
  revisions,
  currentRevision,
  floating = true,
  loading,
  onRestore,
  onClose,
}: {
  revisions: WhiteboardRevisionEntry[];
  currentRevision: number;
  floating?: boolean;
  loading?: boolean;
  onRestore: (revision: number) => void;
  onClose: () => void;
}) {
  const seen = new Set<number>();
  const edits = revisions.filter((entry) => {
    if (entry.id === 0 || entry.summary === "no changes" || seen.has(entry.revision)) return false;
    seen.add(entry.revision);
    return true;
  });
  return (
    <div
      role={floating ? "dialog" : undefined}
      aria-label={floating ? "Sketchboard revision history" : undefined}
      className={floating ? "absolute right-0 top-full z-40 mt-2 w-[min(25rem,calc(100cqw-1rem))] overflow-hidden rounded-menu border border-line bg-panel shadow-xl" : undefined}
    >
      <div className="flex items-center justify-between border-b border-line px-3 py-2">
        <span className="flex items-center gap-1.5 text-xs font-semibold text-ink">
          <History className="h-3.5 w-3.5 text-brand-ink" />
          Revision History
        </span>
        <button
          type="button"
          onClick={onClose}
          className="rounded-md px-1.5 py-0.5 text-xs text-ink-muted hover:bg-hover hover:text-ink"
        >
          Close
        </button>
      </div>
      <div className="max-h-72 overflow-y-auto divide-y divide-line">
        {loading && edits.length === 0 && (
          <p className="p-4 text-center text-xs text-ink-muted">Loading revisions…</p>
        )}
        {!loading && edits.length === 0 && (
          <p className="p-4 text-center text-xs text-ink-muted">No recorded revisions yet.</p>
        )}
        {edits.map((entry) => {
          const isCurrent = entry.revision === currentRevision;
          const isAgent = entry.actor_kind === "agent";
          return (
            <div key={entry.id || entry.revision} className="flex items-start justify-between gap-2 px-3 py-2 hover:bg-hover/40">
              <div className="min-w-0 flex-1 space-y-0.5">
                <div className="flex items-center gap-1.5 text-xs">
                  <span className="font-semibold tabular-nums text-ink">Rev {entry.revision}</span>
                  <span className={`inline-flex items-center gap-1 rounded-sm px-1.5 py-0.5 text-2xs ${
                    isAgent ? "bg-brand-soft text-brand-ink" : "bg-elevated text-ink-soft"
                  }`}>
                    {isAgent ? <Bot className="h-2.5 w-2.5" /> : <User className="h-2.5 w-2.5" />}
                    {isAgent ? `@${entry.actor_id}` : entry.actor_id}
                  </span>
                  <span className="text-ink-muted">{formatRelativeTime(entry.created_at)}</span>
                </div>
                <p className="break-words text-xs leading-relaxed text-ink-soft">{entry.summary || "Updated Sketchboard"}</p>
              </div>
              {isCurrent ? (
                <span className="shrink-0 rounded-md bg-pos-soft px-1.5 py-0.5 text-2xs font-medium text-pos">
                  Current
                </span>
              ) : (
                <Button variant="plain"
                  type="button"
                  tooltip={`Restore revision ${entry.revision}`}
                  onClick={() => onRestore(entry.revision)}
                  className="inline-flex shrink-0 items-center gap-1 rounded-md border border-line bg-elevated px-2 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
                >
                  <RotateCcw className="h-3 w-3" />
                  Restore
                </Button>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
