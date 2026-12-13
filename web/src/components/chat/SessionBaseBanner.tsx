import type { AgentActionProposal } from "./AgentActionCard";
import { useEffect, useId, useState } from "react";
import { GitMerge, X } from "lucide-react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { SessionBaseStatus } from "../../types/api";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { confirm } from "../common/confirm";
import { Disclosure } from "../common/FormControls";
import { Tooltip } from "../common/Tooltip";

export function SessionBaseBanner({ sessionId, baseline, busy }: {
  sessionId: string;
  baseline?: string | null;
  busy: boolean;
}) {
  const [base, setBase] = useState<SessionBaseStatus>();
  const [showCommits, setShowCommits] = useState(false);
  const [updating, setUpdating] = useState(false);
  const [completed, setCompleted] = useState(false);
  const [error, setError] = useState("");
  const commitsId = useId();
  const phase = useAppStore(state => state.sessionBaseProgress[sessionId]);
  const behind = useAppStore(state => state.sessionBaseBehind[sessionId]);

  const waitingInChat = useAppStore(state => state.messages.some(message => {
    if (message.session_id !== sessionId || message.kind !== "agent_action" || message.metadata.forked_history) return false;
    const proposal = message.metadata.proposal as AgentActionProposal | undefined;
    return proposal?.work?.kind === "update_from_base" && proposal.decision === "waiting";
  }));
  const approvedWaiting = waitingInChat || base?.approved_update_waiting === true;

  useEffect(() => {
    let controller: AbortController | undefined;
    const refresh = () => {
      if (!baseline || document.hidden) return;
      controller?.abort();
      controller = new AbortController();
      const { signal } = controller;
      void api.sessionBaseStatus(sessionId, signal).then(value => {
        if (!signal.aborted) {
          setBase(value);
          useAppStore.setState(state => state.sessionBaseBehind[sessionId] === value.behind ? state : ({
            sessionBaseBehind: { ...state.sessionBaseBehind, [sessionId]: value.behind },
          }));
        }
      }).catch(() => { /* A later refresh retries an unavailable status. */ });
    };
    refresh();
    const timer = window.setInterval(refresh, 30_000);
    window.addEventListener("focus", refresh);
    window.addEventListener("mh-base-changed", refresh);
    return () => {
      controller?.abort();
      window.clearInterval(timer);
      window.removeEventListener("focus", refresh);
      window.removeEventListener("mh-base-changed", refresh);
    };
  }, [baseline, behind, sessionId, waitingInChat]);

  const update = async () => {
    if (!base || updating || approvedWaiting) return;
    const approved = await confirm({
      title: `Update this session from ${base.base_branch}?`,
      body: base.can_fast_forward
        ? "Git can fast-forward this session to the current base. Clean agent worktrees will update now. Worktrees with uncommitted changes will sync when they are clean before a later turn."
        : "Git will merge the base into this session and preserve its commits. Clean agent worktrees will update now. The orchestrator can resolve conflicts if one is available.",
      confirmLabel: "Update session",
      tone: "default",
    });
    if (!approved) return;
    useAppStore.setState(state => ({ sessionBaseProgress: { ...state.sessionBaseProgress, [sessionId]: { step: "integration" } } }));
    setUpdating(true);
    setError("");
    setShowCommits(false);
    try {
      setBase(await api.updateSessionFromBase(sessionId, base.base_head_sha));
      setCompleted(true);
    } catch (error) {
      setError(error instanceof Error ? error.message : "The update failed.");
    } finally {
      setUpdating(false);
    }
  };

  const [dismissed, setDismissed] = useState<string>();
  if (base?.base_head_sha && base.base_head_sha === dismissed && !updating) return null;
  if (!base?.behind && !completed && !updating) return null;
  if (completed && !base?.behind) return (
    <div className="mx-3 mt-3 flex shrink-0 items-center justify-between gap-2 rounded-lg border border-pos/30 bg-pos-soft p-3 text-sm">
      <p role="status">Session updated from {base?.base_branch}.</p>
      <IconButton icon={X} label="Dismiss update confirmation" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" onClick={() => setCompleted(false)} />
    </div>
  );
  const reason = busy ? "Wait for active turns to finish before updating." : base?.blocked_reason;
  return <section aria-label="Base branch update" className={`relative mx-3 mt-3 shrink-0 space-y-2 rounded-lg border p-3 text-sm ${error ? "border-neg/30 bg-neg-soft" : "border-warn/30 bg-warn-soft"}`}>
    <div className="flex flex-wrap items-center gap-2">
      <p className="min-w-40 flex-1"><strong>{base?.base_branch}</strong> has {base?.behind} new {base?.behind === 1 ? "commit" : "commits"} since this session's last base update.</p>
      <Button size="sm" variant="ghost" aria-expanded={showCommits} aria-controls={commitsId}
        onClick={() => setShowCommits(value => !value)}>View commits</Button>
      <Tooltip text={approvedWaiting ? "Cancel the approved update in its chat card." : reason ?? "Review and update this session"}>
        <Button size="sm" variant="primary" icon={GitMerge} loading={updating} disabled={approvedWaiting || !!reason}
          onClick={() => void update()}>{approvedWaiting ? "Update approved · waiting" : "Update session"}</Button>
      </Tooltip>
      {!updating && <IconButton icon={X} label="Dismiss base update" onClick={() => setDismissed(base?.base_head_sha)} />}
    </div>
    {showCommits && <div id={commitsId} className="max-h-48 space-y-2 overflow-auto rounded-lg border border-line bg-panel p-3 text-xs">
      <ul className="space-y-1">{base?.commit_subjects.map((subject, index) => <li key={`${index}-${subject}`} className="break-words">{subject}</li>)}</ul>
      {base && base.behind > base.commit_subjects.length && <p className="text-ink-muted">Showing the latest {base.commit_subjects.length} commits.</p>}
    </div>}
    {updating && <p role="status" className="text-xs text-ink-soft">{phase?.step === "agents" ? (phase.total ? ("Updating " + phase.total + " agent " + (phase.total === 1 ? "worktree" : "worktrees") + "…") : "Finishing update…")
      : phase?.step === "done" ? "Done" : "Updating integration…"}</p>}
    {error && <><p role="alert" className="text-neg">Could not update this session.</p>
      <Disclosure label="Details"><p className="break-words text-xs">{error}</p></Disclosure></>}
  </section>;
}
