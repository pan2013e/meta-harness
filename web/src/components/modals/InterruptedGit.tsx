import { useEffect, useState } from "react";
import { History } from "lucide-react";
import { api } from "../../api/client";
import type { InterruptedGitStage } from "../../types/api";
import { Button } from "../common/Button";
import { Disclosure } from "../common/FormControls";
import { confirm } from "../common/confirm";
import { LoadingRows } from "../common/LoadingRows";
import { notifyInApp } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";

export function InterruptedGit({ session, archived = false, focusTurn, onNavigate }: { session: string; archived?: boolean; focusTurn?: string; onNavigate?: () => void }) {
  const [entries, setEntries] = useState<InterruptedGitStage[]>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const busyMember = useAppStore(state => state.activeSession?.id === session
    ? Object.entries(state.memberStatuses).find(([, { turnId }]) => turnId)?.[0]
    : undefined);
  const turnRunning = useAppStore(state => (state.sessionActivity[session]?.active_turn_count ?? 0) > 0);
  const waiting = !archived && (busyMember != null || turnRunning);
  useEffect(() => {
    const signal = new AbortController();
    void api.interruptedGit(session, signal.signal).then(result => {
      if (!signal.signal.aborted) {
        setEntries(focusTurn ? result.sort((a, b) => Number(b.turn_id === focusTurn) - Number(a.turn_id === focusTurn)) : result);
        setError("");
      }
    }).catch((cause: unknown) => {
      if (!signal.signal.aborted) setError(cause instanceof Error ? cause.message : String(cause));
    });
    return () => signal.abort();
  }, [session, revision, waiting, focusTurn]);
  const recover = async (entry: InterruptedGitStage, action: "apply" | "save_branch" | "discard") => {
    const confirmation = {
      discard: {
        title: "Discard interrupted Git work?",
        body: "This removes the retained private commits and index for this turn. Files in the checkout remain available.",
        confirmLabel: "Discard work",
        tone: "danger",
      },
      apply: {
        title: "Apply interrupted Git work?",
        body: "This advances the integration branch and restores the index if the checkout still matches the interrupted turn.",
        confirmLabel: "Apply work",
        tone: "default",
      },
      save_branch: {
        title: "Save interrupted Git work as a branch?",
        body: `This saves the retained commit on ${entry.recovery_branch} for review.`,
        confirmLabel: "Save as branch",
        tone: "default",
      },
    } as const;
    if (!await confirm({
      ...confirmation[action],
      body: confirmation[action].body + " Idle agents and their background processes in this chat will stop first.",
    })) return;
    setError("");
    setBusy(true);
    try {
      const result = await api.recoverInterruptedGit(session, entry.turn_id, action);
      notifyInApp(result.branch ? ("Saved as " + result.branch + ".") : action === "apply" ? "Interrupted Git work applied." : "Interrupted Git work discarded.", "success");
      setRevision(value => value + 1);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally { setBusy(false); }
  };
  const showTurn = async (pointer: NonNullable<InterruptedGitStage["message"]>) => {
    try {
      const reference = await api.sessionReference(session);
      await useAppStore.getState().openReferencedChat(reference.project_id, session, undefined, {
        sessionId: session, messageId: pointer.id, seq: pointer.seq,
      });
      onNavigate?.();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  };
  return <div className="space-y-3 text-sm">
    {error && <p role="alert" className="text-neg">{error} <Button size="sm" onClick={() => { setError(""); setRevision(value => value + 1); }}>Retry</Button></p>}
    {!error && !entries && <LoadingRows label="Loading interrupted Git work" rows={2} />}
    {entries?.length === 0 && <p className="text-ink-muted">No interrupted Git work in this chat.</p>}
    {archived && !!entries?.length && <p className="text-ink-muted">Restore the chat before recovering a turn.</p>}
    {waiting && !!entries?.length && <p role="status" className="text-ink-muted">
      {busyMember ? `Waiting for @${busyMember} to finish.` : "Waiting for active turns to finish."}
    </p>}
    {entries?.map(entry => {
      const pointer = entry.message;
      return <article key={entry.turn_id} className="space-y-2 border-t border-line pt-3">
      <div className="flex flex-wrap items-center gap-2"><History size={16} aria-hidden="true" />
        <strong>{entry.member ? "@" + entry.member : "Interrupted turn"}</strong>
        {entry.started_at && <time className="text-xs text-ink-muted">{new Date(entry.started_at).toLocaleString()}</time>}
        {entry.head && <span className="font-mono text-xs text-ink-muted">{entry.head.slice(0, 10)}</span>}
        {!archived && pointer && <Button variant="ghost" size="sm" onClick={() => void showTurn(pointer)}>View turn in chat</Button>}
      </div>
      {entry.readable === false ? <p className="text-ink-muted">{entry.error || "Git could not read this stage."} Delete attempts to save a recovery bundle first. If preservation fails, the checkout stays in place.</p> : <>
      <Disclosure label="View commits" contentClassName="mt-2 space-y-2">
        <pre role="region" tabIndex={0} aria-label="Retained commits" className="max-h-44 overflow-auto whitespace-pre-wrap break-words rounded-code bg-inset p-2 text-xs">{entry.commits || "No new commits."}</pre>
        {entry.changes && <pre role="region" tabIndex={0} aria-label="Changed files" className="max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-code bg-inset p-2 text-xs">{entry.changes}</pre>}
        {entry.index_changed && <p className="text-xs text-ink-muted">This turn also changed the Git index.</p>}
      </Disclosure>
      {!archived && <div className="flex flex-wrap items-center gap-2">
        {entry.can_apply && <Button variant="primary" disabled={busy || waiting} onClick={() => void recover(entry, "apply")}>Apply to session</Button>}
        <Button variant={entry.can_apply ? "secondary" : "primary"} disabled={busy || waiting} onClick={() => void recover(entry, "save_branch")}>Save as branch</Button>
        <Button variant="secondary" disabled={busy || waiting} onClick={() => void recover(entry, "discard")}>Discard</Button>
      </div>}
      </>}
      </article>;
    })}
  </div>;
}
