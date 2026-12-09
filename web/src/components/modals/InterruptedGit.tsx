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

export function InterruptedGit({ session, archived = false, onNavigate }: { session: string; archived?: boolean; onNavigate?: () => void }) {
  const [entries, setEntries] = useState<InterruptedGitStage[]>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    const signal = new AbortController();
    void api.interruptedGit(session, signal.signal).then(result => {
      if (!signal.signal.aborted) setEntries(result);
    }).catch((cause: unknown) => {
      if (!signal.signal.aborted) setError(cause instanceof Error ? cause.message : String(cause));
    });
    return () => signal.abort();
  }, [session, revision]);
  const recover = async (entry: InterruptedGitStage, action: "apply" | "save_branch" | "discard") => {
    if (action !== "save_branch" && !await confirm({
      title: action === "discard" ? "Discard interrupted Git work?" : "Apply interrupted Git work?",
      body: action === "discard" ? "This removes the retained private commits and index for this turn. Files in the checkout remain available. Any background agents in this chat are stopped first."
        : "This advances the integration branch and restores the index if the checkout still matches the interrupted turn. Any background agents in this chat are stopped first.",
      confirmLabel: action === "discard" ? "Discard work" : "Apply work",
      tone: action === "discard" ? "danger" : "default",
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
    {entries?.map(entry => {
      const pointer = entry.message;
      return <article key={entry.turn_id} className="space-y-2 border-t border-line pt-3">
      <div className="flex flex-wrap items-center gap-2"><History size={16} aria-hidden="true" />
        <strong>{entry.member ? "@" + entry.member : "Interrupted turn"}</strong>
        {entry.started_at && <time className="text-xs text-ink-muted">{new Date(entry.started_at).toLocaleString()}</time>}
        <span className="font-mono text-xs text-ink-muted">{entry.head.slice(0, 10)}</span>
        {!archived && pointer && <Button variant="ghost" size="sm" onClick={() => void showTurn(pointer)}>View turn in chat</Button>}
      </div>
      {entry.readable === false ? <p className="text-ink-muted">Git could not read this stage. Deleting the chat saves its raw files for recovery.</p> : <>
      <Disclosure label="View commits">
        <pre className="max-h-44 overflow-auto whitespace-pre-wrap break-words rounded-code bg-inset p-2 text-xs">{entry.commits || "No new commits."}</pre>
        {entry.changes && <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-code bg-inset p-2 text-xs">{entry.changes}</pre>}
        {entry.index_changed && <p className="text-xs text-ink-muted">This turn also changed the Git index.</p>}
      </Disclosure>
      {!archived && <div className="flex flex-wrap gap-2">
        {entry.can_apply && <Button variant="primary" disabled={busy} onClick={() => void recover(entry, "apply")}>Apply to session</Button>}
        <Button disabled={busy} onClick={() => void recover(entry, "save_branch")}>Save as branch</Button>
        <Button variant="danger" disabled={busy} onClick={() => void recover(entry, "discard")}>Discard</Button>
      </div>}
      </>}
      </article>;
    })}
  </div>;
}
