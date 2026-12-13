import { Tooltip } from "../common/Tooltip";
import { Button } from "../common/Button";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useChatStore } from "../../store/chatStore";
import { useMemo } from "react";
import { ChevronDown, ChevronRight, FileDiff, Loader2, ShieldAlert, Sparkles, Square, Terminal } from "lucide-react";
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
  quiet = false,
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
  quiet?: boolean;
  liveLabel?: string;
}) {
  const expansionKey = turnId;
  const expanded = useChatStore((state) => state.expandedTurnSteps[expansionKey] === true);
  const setTurnStepsExpanded = useChatStore((s) => s.setTurnStepsExpanded);
  const events = useChatStore((s) => expanded ? s.turnEvents[turnId] : undefined);
  const questions = useChatStore((s) => expanded ? s.turnQuestions[turnId] : undefined);
  const counters = useChatStore((s) => !compact || expanded ? s.turnCounters[turnId] : undefined);
  const turn = useChatStore((s) => s.trajectories.find((turn) => turn.turn_id === turnId));
  const activeHandle = useChatStore((s) => Object.entries(s.memberStatuses).find(([, value]) => value.turnId === turnId)?.[0]);
  const elapsed = turn?.finished_at ? Math.max(0, Math.round((turn.finished_at - turn.started_at) / 1000)) : null;
  const latestActivity = useChatStore((s) =>
    s.turnCounters[turnId]?.latest_activity ?? s.trajectories.find((turn) => turn.turn_id === turnId)?.latest_activity);
  const hasQuestion = useChatStore((s) => Boolean(s.turnQuestions[turnId]?.length) ||
    s.messages.some((message) => message.kind === "user_question" && message.turn_id === turnId));
  const snapshotReady = useChatStore((s) => s.turnEventSnapshots[turnId]);
  const snapshotFailed = useChatStore((s) => s.turnEventErrors[turnId]);
  const loadTurnEvents = useChatStore((s) => s.loadTurnEvents);
  const loadEarlierTurnEvents = useChatStore((s) => s.loadEarlierTurnEvents);
  const window = useChatStore((s) => s.turnEventWindows[turnId]);
  const loading = useChatStore((s) => s.turnEventLoading[turnId] === true);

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
    if (!streaming || compact || quiet || expanded) return null;
    if (latestActivity) {
      const tool = latestActivity.kind === "tool_call" || latestActivity.kind === "terminal";
      const toolLabel = tool ? switchToolLabel({ title: latestActivity.text }, actor) : undefined;
      return { label: latestActivity.label, text: toolLabel ?? cleanWorktreePath(latestActivity.text), tool };
    }
    const note = fallbackNotes.at(-1)?.trim();
    return note ? { label: "Progress note", text: Array.from(note).slice(0, 160).join(""), tool: false } : null;
  }, [streaming, compact, quiet, expanded, latestActivity, fallbackNotes, actor]);

  const summaryLabel = compact ? "Turn steps" : streaming
    ? liveLabel ?? (waitingForApproval ? "Waiting for approval" : "Working")
    : [
        elapsed === null ? "Worked" : `Worked ${elapsed}s`,
        totalSteps > 0 ? `${totalSteps} step${totalSteps === 1 ? "" : "s"}` : null,
        editsCount > 0 ? `${editsCount} file edit${editsCount === 1 ? "" : "s"}` : null,
      ]
        .filter(Boolean)
        .join(" · ");

  if (!compact && !streaming && totalSteps === 0 && editsCount === 0 && !latestActivity &&
      !legacySkills?.length && !hasQuestion && !snapshotFailed && !loading && !window?.hasOlder) {
    return null;
  }
  if (!liveLabel && !compact && streaming && !expanded && !preview && totalSteps === 0 && editsCount === 0 && !legacySkills?.length) {
    return <WaitingForTurn waitingForApproval={waitingForApproval} />;
  }

  const StepChevron = expanded ? ChevronDown : ChevronRight;

  return (
    <div className={`my-1 rounded-lg border border-line bg-elevated/45 overflow-hidden text-xs ${compact && !expanded ? "w-fit" : ""}`}>
      <div className="flex items-stretch">
        <button
          type="button"
          onClick={() => setTurnStepsExpanded(expansionKey, !expanded)}
          aria-expanded={expanded}
          className="flex min-w-0 flex-1 items-center justify-between gap-2 px-3 py-1.5 text-left text-ink-muted transition-colors hover:bg-hover/60 hover:text-ink focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-brand-ink max-sm:min-h-8 max-sm:text-sm"
        >
          <span className="flex min-w-0 items-center gap-2">
            {waitingForApproval && streaming ? (
              <ShieldAlert aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-warn" />
            ) : streaming ? (
              <Loader2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0 animate-spin text-brand-ink motion-reduce:animate-none" />
            ) : (
              <StepChevron aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
            )}
            <span className="truncate font-medium">{summaryLabel}</span>
            {streaming && <StepChevron aria-hidden="true" className="h-3 w-3 shrink-0" />}
          </span>
          {editsCount > 0 ? (
            <span className="inline-flex shrink-0 items-center gap-1 font-mono text-xs text-pos">
              <FileDiff aria-hidden="true" className="h-3 w-3" />
              {editsCount}
            </span>
          ) : !streaming && (counters?.tool_calls ?? 0) > 0 && (
            <span className="inline-flex shrink-0 items-center gap-1 font-mono text-xs">
              <Terminal aria-hidden="true" className="h-3 w-3" />
              {counters?.tool_calls}
            </span>
          )}
        </button>
        {streaming && activeHandle && (
          <Button variant="plain"
            type="button"
            aria-label={`Stop @${activeHandle}`}
            className="m-0.5 mr-1 inline-flex min-h-6 shrink-0 items-center gap-1.5 rounded-md px-2 font-medium text-ink-soft transition-colors hover:bg-neg-soft hover:text-neg focus-visible:outline-2 focus-visible:outline-brand-ink max-sm:min-h-8"
            onClick={() => void api.cancelSession(sessionId, activeHandle).catch(reportInAppError)}
          >
            <Square aria-hidden="true" className="h-2.5 w-2.5 fill-current" />
            Stop
          </Button>
        )}
      </div>

      {preview && (
        <div className="flex items-start gap-2 border-t border-line bg-app/35 px-3 py-2 text-xs text-ink-soft">
          {preview.tool
            ? <Terminal aria-hidden="true" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-brand-ink" />
            : <Sparkles aria-hidden="true" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-brand-ink" />}
          <span className="shrink-0 font-medium text-ink-muted">{preview.label}</span>
          <Tooltip asChild text={preview.text}><span className="min-w-0 line-clamp-2 break-words" >{preview.text}</span></Tooltip>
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
              <div className="flex items-center gap-1.5 text-2xs uppercase tracking-wider text-ink-muted mb-1">
                <Sparkles className="w-3 h-3 text-brand-ink" />
                <span>Progress note</span>
              </div>
              <MarkdownBlock content={note.trim()} sessionId={sessionId} />
            </div>
          ))}

          {entries.length > 0 && <ol className="ml-2 space-y-2 border-l border-line-strong pl-3">
            {entries.map((entry) => (
              <li key={entry.key} className="relative">
                <span aria-hidden="true" className="absolute -left-[16px] top-3 h-1.5 w-1.5 rounded-full bg-brand/60" />
                <TrajectoryRow entry={entry} sessionId={sessionId} actor={actor} />
              </li>
            ))}
          </ol>}

          {entries.length === 0 && fallbackNotes.length === 0 && !legacySkills?.length && (
            <div className="py-3 text-center text-xs text-ink-muted">
              {snapshotReady ? (streaming ? "Waiting for the first step…" : "No steps recorded.") : snapshotFailed ? <button type="button" className="settings-button" onClick={() => void loadTurnEvents(turnId)}>Retry loading steps</button> : "Loading steps…"}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
