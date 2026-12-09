import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { Button } from "../common/Button";
import { confirm } from "../common/confirm";
import { Disclosure } from "../common/FormControls";
import { LoadingRows } from "../common/LoadingRows";
import { reportInAppError } from "../../inAppNotifications";

export function BuildOutputSettings({ formatBytes, onCleaned }: {
  formatBytes: (value: number) => string;
  onCleaned: () => void;
}) {
  const [inventory, setInventory] = useState<Awaited<ReturnType<typeof api.buildOutputs>>>();
  const [error, setError] = useState(false);
  const [cleaning, setCleaning] = useState(false);
  const [refresh, setRefresh] = useState(0);
  useEffect(() => {
    const request = new AbortController();
    setError(false);
    void api.buildOutputs(request.signal).then(result => {
      if (!request.signal.aborted) setInventory(result);
    }).catch(() => { if (!request.signal.aborted) setError(true); });
    return () => request.abort();
  }, [refresh]);
  const clean = async (worktrees: NonNullable<typeof inventory>["worktrees"]) => {
    const bytes = worktrees.reduce((sum, worktree) => sum + worktree.bytes, 0);
    const approved = await confirm({
      title: "Clean build outputs?",
      body: "Remove " + formatBytes(bytes) + " of Git-ignored build outputs in " +
        worktrees.length + (worktrees.length === 1 ? " worktree." : " worktrees.") +
        " The affected chats’ idle agent processes and background services will stop.",
      confirmLabel: "Clean build outputs",
      tone: "default",
    });
    if (!approved) return;
    setCleaning(true);
    try {
      for (const worktree of worktrees) {
        try { await api.cleanBuildOutputs(worktree.session_id, worktree.member); }
        catch (error) { reportInAppError(error); }
      }
    } finally {
      setCleaning(false);
      setRefresh(value => value + 1);
      onCleaned();
    }
  };
  const worktrees = inventory?.worktrees ?? [];
  const bytes = worktrees.reduce((sum, worktree) => sum + worktree.bytes, 0);
  return <section aria-label="Build outputs" className="space-y-2">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <span>Build outputs{inventory && (" · " + formatBytes(bytes) + " in " + worktrees.length + (worktrees.length === 1 ? " worktree" : " worktrees"))}</span>
      <Button size="sm" loading={cleaning} disabled={!worktrees.length || error}
        onClick={() => void clean(worktrees)}>Clean build outputs</Button>
    </div>
    {error && <p role="alert">Could not scan build outputs. <Button size="sm" onClick={() => setRefresh(value => value + 1)}>Retry</Button></p>}
    {inventory?.incomplete && <p className="text-ink-muted">Some worktrees could not be scanned.</p>}
    {!inventory && !error && <LoadingRows label="Scanning build outputs" rows={1} />}
    {worktrees.length > 0 && <Disclosure label="Build outputs by worktree">
      <ul className="divide-y divide-line">
        {worktrees.map(worktree => <li key={worktree.session_id + "/" + worktree.member} className="flex flex-wrap items-center justify-between gap-2 py-2">
          <div className="min-w-0">
            <p>{worktree.session_title} · {worktree.member ? "@" + worktree.member : "Integration"}</p>
            <p className="break-words text-ink-muted">{worktree.outputs.map(output => output.directory + " · " + formatBytes(output.bytes)).join(", ")}</p>
          </div>
          <Button size="sm" disabled={cleaning} onClick={() => void clean([worktree])}>Clean worktree</Button>
        </li>)}
      </ul>
    </Disclosure>}
  </section>;
}
