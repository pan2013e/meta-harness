import { useEffect, useMemo } from "react";
import { ChevronDown, ChevronRight, FileDiff, Loader2, ShieldAlert, Sparkles, Terminal } from "lucide-react";
import { useAppStore } from "../../store/useAppStore";
import type { TrajectoryEvent } from "../../types/api";
import { MarkdownBlock } from "../common/MarkdownBlock";
import { TrajectoryRow } from "../drawer/TrajectoryRow";
import { cleanWorktreePath, groupTrajectoryEvents, questionOutcome, switchToolLabel, type ToolEntry, type TrajectoryEntry } from "../drawer/trajectory";

function thoughtPreview(events: readonly TrajectoryEvent[], event: TrajectoryEvent): string {
  let text = "";
  let truncated = false;
  const start = events.findIndex((item) => item.id === event.id);
  // Consecutive ACP thought events can be fragments of the same update.
  for (let i = start; i >= 0 && text.length < 240; i--) {
    const item = events[i];
    if (item.event_kind !== "thought" || item.payload.kind !== event.payload.kind || typeof item.payload.text !== "string") break;
    truncated ||= item.payload.text.length > 240;
    text = item.payload.text.slice(-240) + text;
    if (event.payload.kind === "narration") break;
  }
  const compact = text.replace(/\s+/g, " ").trim();
  return compact && (truncated || compact.length > 240) ? `…${compact.slice(-240).trimStart()}` : compact;
}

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
  const showDetails = !compact || expanded;
  const events = useAppStore((s) => showDetails ? s.turnEvents[turnId] : undefined);
  const questions = useAppStore((s) => showDetails ? s.turnQuestions[turnId] : undefined);
  const counters = useAppStore((s) => showDetails ? s.turnCounters[turnId] : undefined);
  const snapshotReady = useAppStore((s) => s.turnEventSnapshots[turnId]);
  const snapshotFailed = useAppStore((s) => s.turnEventErrors[turnId]);
  const loadTurnEvents = useAppStore((s) => s.loadTurnEvents);

  useEffect(() => {
    if (expanded && !snapshotReady) {
      void loadTurnEvents(turnId);
    }
  }, [expanded, snapshotReady, turnId, loadTurnEvents]);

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
    entries.length > 0
      ? entries.length + fallbackNotes.length
      : (counters?.tool_calls ?? 0) + (counters?.thoughts ?? 0) + fallbackNotes.length;

  const editsCount =
    counters?.file_edits ??
    entries.reduce((sum, e) => sum + (e.type === "tool" ? e.edits.length : e.type === "event" && e.event.event_kind === "diff" ? 1 : 0), 0);

  const preview = useMemo(() => {
    if (!streaming || compact || expanded) return null;
    let running: ToolEntry | undefined;
    let latest: TrajectoryEntry | undefined;
    for (let i = entries.length - 1; i >= 0; i--) {
      const entry = entries[i];
      if (entry.type === "tool" && entry.exitCode == null && (entry.status === "in_progress" || entry.status === "running")) {
        running = entry;
        break;
      }
      if (!latest && (entry.type !== "event" || ["thought", "diff", "skill"].includes(entry.event.event_kind))) {
        latest = entry;
      }
    }
    const recent = running ?? latest;
    if (!recent) {
      const note = fallbackNotes.at(-1)?.trim();
      return note ? { label: "Progress note", text: note, tool: false } : null;
    }
    if (recent.type === "tool") {
      return {
        label: running ? "Running" : "Tool",
        text: switchToolLabel(recent, actor) ?? cleanWorktreePath(recent.title ?? recent.name ?? "Tool call"),
        tool: true,
      };
    }
    if (recent.type === "question") {
      return { label: "Question", text: questionOutcome(recent.message), tool: false };
    }
    const { event } = recent;
    if (event.event_kind === "thought") {
      const text = thoughtPreview(events ?? [], event);
      const label = event.payload.kind === "network" ? "Connection"
        : event.payload.kind === "narration" ? "Progress note" : "Thinking";
      return text ? { label, text, tool: false } : null;
    }
    if (event.event_kind === "diff" && typeof event.payload.path === "string") {
      return { label: "Edited", text: cleanWorktreePath(event.payload.path), tool: false };
    }
    if (event.event_kind === "skill" && typeof event.payload.skill_name === "string") {
      return { label: "Loaded skill", text: event.payload.skill_name, tool: false };
    }
    return null;
  }, [streaming, compact, expanded, entries, events, fallbackNotes, actor]);

  const summaryLabel = compact ? "Turn steps" : streaming
    ? liveLabel ?? (waitingForApproval ? "Waiting for approval" : "Working")
    : [
        `Worked`,
        totalSteps > 0 ? `${totalSteps} step${totalSteps === 1 ? "" : "s"}` : null,
        editsCount > 0 ? `${editsCount} file edit${editsCount === 1 ? "" : "s"}` : null,
      ]
        .filter(Boolean)
        .join(" · ");

  if (!liveLabel && !compact && streaming && !expanded && totalSteps === 0 && editsCount === 0 && !legacySkills?.length) {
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
        <div className={`space-y-2 overflow-y-auto border-t border-line bg-app/50 p-2.5 ${liveLabel ? "max-h-[28dvh]" : "max-h-96"}`}>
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
