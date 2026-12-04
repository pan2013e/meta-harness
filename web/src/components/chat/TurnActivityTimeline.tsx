import { useMemo } from "react";
import { ChevronDown, ChevronRight, FileDiff, Loader2, ShieldAlert, Sparkles, Terminal } from "lucide-react";
import { useAppStore } from "../../store/useAppStore";
import { MarkdownBlock } from "../common/MarkdownBlock";
import { TrajectoryRow } from "../drawer/TrajectoryRow";
import { cleanWorktreePath, groupTrajectoryEvents, switchToolLabel } from "../drawer/trajectory";

export function WaitingForTurn({ waitingForApproval = false }: { waitingForApproval?: boolean }) {
  return (
    <div role="status" className="flex w-fit items-center gap-2 rounded-lg bg-elevated/45 px-2.5 py-1.5 text-xs font-medium text-ink-muted">
      {waitingForApproval
        ? <ShieldAlert aria-hidden="true" className="h-3.5 w-3.5 text-warn" />
        : <Loader2 aria-hidden="true" className="h-3.5 w-3.5 animate-spin text-brand-ink motion-reduce:animate-none" />}
      {waitingForApproval ? "Waiting for approval" : "Working…"}
    </div>
  );
}

export function TurnActivityTimeline({
  turnId,
  sessionId,
  streaming,
  waitingForApproval,
  intermediateNotes,
  actor,
  legacySkills,
  compact = false,
  liveLabel,
}: {
  turnId: string;
  sessionId: string;
  streaming: boolean;
  waitingForApproval: boolean;
  intermediateNotes: string[];
  actor: string;
  legacySkills?: string[];
  compact?: boolean;
  liveLabel?: string;
}) {
  const expansionKey = compact ? `compact:${turnId}` : turnId;
  const expanded = useAppStore((state) => state.expandedTurnSteps[expansionKey] === true);
  const setTurnStepsExpanded = useAppStore((s) => s.setTurnStepsExpanded);
  const events = useAppStore((s) => expanded ? s.turnEvents[turnId] : undefined);
  const questions = useAppStore((s) => expanded ? s.turnQuestions[turnId] : undefined);
  const counters = useAppStore((s) => !compact || expanded ? s.turnCounters[turnId] : undefined);
  const latestActivity = useAppStore((s) =>
    s.turnCounters[turnId]?.latest_activity ?? s.trajectories.find((turn) => turn.turn_id === turnId)?.latest_activity);
  const snapshotReady = useAppStore((s) => s.turnEventSnapshots[turnId]);
  const snapshotFailed = useAppStore((s) => s.turnEventErrors[turnId]);
  const loadTurnEvents = useAppStore((s) => s.loadTurnEvents);
  const loadEarlierTurnEvents = useAppStore((s) => s.loadEarlierTurnEvents);
  const window = useAppStore((s) => s.turnEventWindows[turnId]);
  const loading = useAppStore((s) => s.turnEventLoading[turnId] === true);

  const entries = useMemo(() => groupTrajectoryEvents(events ?? [], questions), [events, questions]);

  const hasNarrationInEvents = useMemo(
    () =>
      (events ?? []).some(
        (ev) => ev.event_kind === "thought" && ev.payload.kind === "narration"
      ),
    [events]
  );

  const fallbackNotes = hasNarrationInEvents ? [] : intermediateNotes;

  const totalSteps =
    entries.length > 0 && !window?.hasOlder && !window?.historical
      ? entries.length + fallbackNotes.length
      : (counters?.tool_calls ?? 0) + (counters?.thoughts ?? 0) + fallbackNotes.length;

  const editsCount =
    counters?.file_edits ??
    entries.reduce((sum, e) => sum + (e.type === "tool" ? e.edits.length : e.type === "event" && e.event.event_kind === "diff" ? 1 : 0), 0);

  const preview = useMemo(() => {
    if (!streaming || compact || expanded) return null;
    if (latestActivity) {
      const tool = latestActivity.kind === "tool_call" || latestActivity.kind === "terminal";
      const toolLabel = tool ? switchToolLabel({ title: latestActivity.text }, actor) : undefined;
      return { label: latestActivity.label, text: toolLabel ?? cleanWorktreePath(latestActivity.text), tool };
    }
    const note = fallbackNotes.at(-1)?.trim();
    return note ? { label: "Progress note", text: Array.from(note).slice(0, 160).join(""), tool: false } : null;
  }, [streaming, compact, expanded, latestActivity, fallbackNotes, actor]);

  const summaryLabel = compact ? "Turn steps" : streaming
    ? liveLabel ?? (waitingForApproval ? "Waiting for approval" : "Working")
    : [
        `Worked`,
        totalSteps > 0 ? `${totalSteps} step${totalSteps === 1 ? "" : "s"}` : null,
        editsCount > 0 ? `${editsCount} file edit${editsCount === 1 ? "" : "s"}` : null,
      ]
        .filter(Boolean)
        .join(" · ");

  if (!liveLabel && !compact && streaming && !expanded && !preview && totalSteps === 0 && editsCount === 0 && !legacySkills?.length) {
    return <WaitingForTurn waitingForApproval={waitingForApproval} />;
  }

  return (
    <div className={`my-1 rounded-xl border border-line bg-elevated/45 overflow-hidden text-xs ${compact && !expanded ? "w-fit" : ""}`}>
      <button
        type="button"
        onClick={() => {
          setTurnStepsExpanded(expansionKey, !expanded);
        }}
        aria-expanded={expanded}
        className="w-full px-3 py-1.5 max-sm:min-h-8 max-sm:text-[13px] flex items-center justify-between gap-2 text-left text-ink-muted hover:text-ink hover:bg-hover/60 transition-colors"
      >
        <span className="flex items-center gap-2 min-w-0">
          {waitingForApproval && streaming ? (
            <ShieldAlert aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-warn" />
          ) : streaming ? (
            <Loader2 aria-hidden="true" className="w-3.5 h-3.5 animate-spin text-brand-ink shrink-0 motion-reduce:animate-none" />
          ) : expanded ? (
            <ChevronDown className="w-3.5 h-3.5 shrink-0" />
          ) : (
            <ChevronRight className="w-3.5 h-3.5 shrink-0" />
          )}
          <span className="truncate font-medium">{summaryLabel}</span>
        </span>
        <span className="flex items-center gap-2 text-[10.5px] font-mono shrink-0">
          {editsCount > 0 && (
            <span className="inline-flex items-center gap-1 text-pos">
              <FileDiff className="w-3 h-3" />
              {editsCount}
            </span>
          )}
          {!streaming && (counters?.tool_calls ?? 0) > 0 && editsCount === 0 && (
            <span className="inline-flex items-center gap-1">
              <Terminal className="w-3 h-3" />
              {counters?.tool_calls}
            </span>
          )}
          {(!compact || expanded) && <span>{expanded ? "Hide" : "Steps"}</span>}
        </span>
      </button>

      {preview && (
        <div className="flex items-start gap-2 border-t border-line bg-app/35 px-3 py-2 text-xs text-ink-soft">
          {preview.tool
            ? <Terminal aria-hidden="true" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-brand-ink" />
            : <Sparkles aria-hidden="true" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-brand-ink" />}
          <span className="shrink-0 font-medium text-ink-muted">{preview.label}</span>
          <span className="min-w-0 line-clamp-2 break-words" title={preview.text}>{preview.text}</span>
        </div>
      )}

      {expanded && (
        <div aria-busy={loading || undefined} className={`space-y-2 overflow-y-auto border-t border-line bg-app/50 p-2.5 ${liveLabel ? "max-h-[28dvh]" : "max-h-96"}`}>
          {(window?.hasOlder || window?.historical) && (
            <div className="flex flex-wrap items-center gap-2">
              {window.hasOlder && <button type="button" className="settings-button" disabled={loading}
                onClick={() => void loadEarlierTurnEvents(turnId)}>Load earlier steps</button>}
              {window.historical && <button type="button" className="settings-button" disabled={loading}
                onClick={() => void loadTurnEvents(turnId)}>Latest steps</button>}
            </div>
          )}
          {legacySkills?.map((skill) => (
            <div key={skill} className="flex items-center gap-2 px-3 py-1 text-ink-soft">
              <Sparkles aria-hidden="true" className="h-3.5 w-3.5 text-brand-ink" />
              Loaded skill {skill}
            </div>
          ))}
          {fallbackNotes.map((note, idx) => (
            <div
              key={`note-${idx}`}
              className="rounded-lg border border-line bg-panel/70 px-3 py-2 text-xs text-ink-soft whitespace-pre-wrap"
            >
              <div className="flex items-center gap-1.5 text-[10px] uppercase tracking-wider text-ink-muted mb-1">
                <Sparkles className="w-3 h-3 text-brand-ink" />
                <span>Progress note</span>
              </div>
              <MarkdownBlock content={note.trim()} sessionId={sessionId} />
            </div>
          ))}

          {entries.map((entry) => (
            <TrajectoryRow key={entry.key} entry={entry} sessionId={sessionId} actor={actor} />
          ))}

          {entries.length === 0 && fallbackNotes.length === 0 && !legacySkills?.length && (
            <div className="py-3 text-center text-[11px] text-ink-muted">
              {snapshotReady ? (streaming ? "Waiting for the first step…" : "No steps recorded.") : snapshotFailed ? <button type="button" className="settings-button" onClick={() => void loadTurnEvents(turnId)}>Retry loading steps</button> : "Loading steps…"}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
