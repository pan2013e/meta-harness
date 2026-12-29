import { ChevronUp, Loader2, ShieldAlert, Square } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useChatStore } from "../../store/chatStore";
import type { MemberStatus } from "../../types/api";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { cleanWorktreePath, switchToolLabel } from "../drawer/trajectory";
import { liveLabels } from "./requestProgress";
import { TurnActivityTimeline } from "./TurnActivityTimeline";

export function activeAgents(members: Record<string, { status: MemberStatus; turnId: string | null }>) {
  return Object.entries(members).flatMap(([handle, { status, turnId }]) => {
    const label = liveLabels[status];
    return label ? [{ handle, status, turnId, label }] : [];
  });
}

function LiveStep({ turnId, actor, quiet }: { turnId: string; actor: string; quiet: boolean }) {
  const activity = useChatStore(state => state.turnCounters[turnId]?.latest_activity ??
    state.trajectories.find(turn => turn.turn_id === turnId)?.latest_activity);
  if (!activity) return null;
  if (quiet) return <span className="min-w-0 truncate text-ink-muted">{activity.label}</span>;
  const tool = activity.kind === "tool_call" || activity.kind === "terminal";
  const text = tool ? switchToolLabel({ title: activity.text }, actor) ?? cleanWorktreePath(activity.text) : activity.text;
  return <span className="min-w-0 truncate text-ink-muted">
    <span>{activity.label}</span>{text && <> · <span>{text}</span></>}
  </span>;
}

export function LiveAgentStrip({ agents, sessionId, orchestrator, legacySkills, quiet }: {
  agents: ReturnType<typeof activeAgents>;
  sessionId: string;
  orchestrator?: string | null;
  legacySkills: Map<string, string[]>;
  quiet: boolean;
}) {
  const expanded = useChatStore(state => state.expandedTurnSteps);
  const setExpanded = useChatStore(state => state.setTurnStepsExpanded);
  const selected = agents.find(agent => agent.turnId && expanded[agent.turnId]);
  const [openList, setOpenList] = useState(false);
  const strip = useRef<HTMLElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const multiple = agents.length > 1;
  useEffect(() => {
    setOpenList(false);
  }, [multiple, sessionId]);
  useEffect(() => {
    if (!openList) return;
    const outside = (event: PointerEvent) => {
      if (!strip.current?.contains(event.target as Node)) setOpenList(false);
    };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [openList]);
  const actor = (handle: string) => handle === orchestrator ? "Orchestrator" : `@${handle}`;
  if (!agents.length) return null;
  return <section ref={strip} aria-label="Live agent activity"
    onKeyDown={event => {
      if (event.key === "Escape" && selected?.turnId) {
        event.stopPropagation();
        setExpanded(selected.turnId, false);
      } else if (event.key === "Escape" && openList) {
        event.stopPropagation();
        setOpenList(false);
        trigger.current?.focus();
      }
    }}
    className="relative mx-auto w-full max-w-[48rem] shrink-0 px-4 text-xs sm:px-6">
    {multiple && <Button ref={trigger} variant="plain" aria-expanded={openList}
      className="inline-flex min-h-11 items-center gap-2 px-1 text-ink-soft sm:hidden"
      onClick={() => setOpenList(!openList)}>
      <Loader2 size={14} className="text-brand-ink motion-safe:animate-spin" aria-hidden="true" />
      {agents.length} agents active
      <ChevronUp size={14} aria-hidden="true" className={openList ? "rotate-180" : undefined} />
    </Button>}
    <div className={multiple ? `${openList ? "block" : "hidden"} absolute inset-x-4 bottom-full z-20 rounded-menu bg-panel p-1 shadow-lg ring-1 ring-line-strong sm:contents` : "contents"}>
    {selected?.turnId && <div className="absolute inset-x-4 bottom-full z-20 rounded-menu bg-panel px-3 py-2 shadow-lg ring-1 ring-line-strong sm:inset-x-6">
      <div className="font-medium text-ink-soft">@{selected.handle} · Steps</div>
      <TurnActivityTimeline key={selected.turnId} turnId={selected.turnId} sessionId={sessionId} streaming
        waitingForApproval={selected.status === "waiting_permission"} intermediateNotes={[]}
        actor={actor(selected.handle)} legacySkills={legacySkills.get(selected.turnId)} livePeek />
    </div>}
    <div className="flex max-h-[35dvh] min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1 overflow-y-auto overscroll-contain sm:max-h-none sm:gap-x-3 sm:overflow-visible">
      {agents.map(({ handle, turnId, status, label }) => {
        const open = !!turnId && selected?.turnId === turnId;
        return <div key={handle} className="flex min-w-0 max-w-full items-center rounded-full bg-panel/70 px-1">
          <Button variant="plain" disabled={!turnId} aria-expanded={open}
            className="inline-flex min-h-7 min-w-0 max-w-72 items-center gap-1.5 px-1 text-ink-soft hover:bg-hover aria-expanded:bg-hover pointer-coarse:min-h-11"
            onClick={() => {
              if (!turnId) return;
              if (selected?.turnId && !open) setExpanded(selected.turnId, false);
              setExpanded(turnId, !open);
            }}>
            {status === "waiting_permission" ? <ShieldAlert size={14} aria-hidden="true" className="shrink-0 text-warn" /> :
              <Loader2 size={14} aria-hidden="true" className="shrink-0 text-brand-ink motion-safe:animate-spin" />}
            <span className="truncate">{label} @{handle}</span>
            {turnId && !open && (status === "thinking" || status === "running_tool") &&
              <LiveStep turnId={turnId} actor={actor(handle)} quiet={quiet} />}
          </Button>
          <IconButton size="sm" icon={Square} label={`Stop @${handle}`} className="shrink-0 text-ink-muted hover:text-neg"
            onClick={() => void api.cancelSession(sessionId, handle).catch(reportInAppError)} />
        </div>;
      })}
    </div>
    </div>
  </section>;
}
