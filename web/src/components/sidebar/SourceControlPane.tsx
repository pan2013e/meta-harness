import { useEffect, useRef, useState } from "react";
import { ArrowDown, ArrowUp, FileCode2, History, RefreshCw, Undo2 } from "lucide-react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { Session } from "../../types/api";
import { openSessionVersions } from "../../sessionVersionActions";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { ApplyChanges, blockedPromotion } from "../common/ApplyChanges";
import { discardFile, hasDraft, workspaceChanged } from "../common/workspaceChanges";
import { Tooltip } from "../common/Tooltip";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { offerSessionBaseUpdates } from "./offerSessionBaseUpdates";

export default function SourceControlPane({ session, projectId, writable, pull, push, onNavigate }: {
  session: Session | null;
  projectId?: string;
  writable: boolean;
  pull?: { pending: boolean; run: () => Promise<boolean> };
  push?: { pending: boolean; run: () => Promise<void> };
  onNavigate?: () => void;
}) {
  const [revision, setRevision] = useState(0);
  const [upstreamStatus, setUpstreamStatus] = useState<{
    projectId: string;
    counts: { ahead: number; behind: number } | null;
  }>();
  const upstreamVersion = useRef(0);
  const upstream = upstreamStatus?.projectId === projectId ? upstreamStatus?.counts : null;
  const branchSummary = useAppStore(state => state.sessionDiffSummary);
  const activeTurns = useAppStore(state => Object.values(state.sessionActivity)
    .filter(activity => activity.project_id === projectId)
    .reduce((sum, activity) => sum + activity.active_turn_count, 0));
  useEffect(() => {
    if (!projectId || document.hidden) return;
    const controller = new AbortController();
    const version = upstreamVersion.current;
    void api.projectUpstream(projectId, controller.signal).then(({ upstream }) => {
      if (!controller.signal.aborted && version === upstreamVersion.current) setUpstreamStatus({ projectId, counts: upstream });
    }).catch(() => undefined);
    return () => controller.abort();
  }, [projectId, revision, pull?.pending, push?.pending, branchSummary, activeTurns]);
  useEffect(() => {
    if (!projectId) return;
    const controller = new AbortController();
    let refreshing = false;
    const refresh = async () => {
      if (document.hidden || refreshing) return;
      refreshing = true;
      try {
        const { upstream } = await api.projectUpstream(projectId, controller.signal, true);
        if (!controller.signal.aborted) {
          upstreamVersion.current += 1;
          setUpstreamStatus({ projectId, counts: upstream });
        }
      } catch { /* Keep the last tracking counts until the next refresh. */ }
      finally { refreshing = false; }
    };
    void refresh();
    const interval = window.setInterval(refresh, 300_000);
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      controller.abort();
      window.clearInterval(interval);
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [projectId]);
  const sessionId = session?.isolation_mode === "worktree_per_member" && !session.side_chat_parent_id ? session.id : undefined;
  const report = useAppStore(state => sessionId ? state.sessionDiff : null);
  const status = useAppStore(state => state.sessionDiffStatus);
  const behind = useAppStore(state => sessionId ? state.sessionBaseBehind[sessionId] : 0);
  const dirty = useAppStore(state => !!sessionId && hasDraft(state.workspaceTabs, sessionId));
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [workingTreeChanges, setWorkingTreeChanges] = useState(false);
  const files = report?.files ?? [];
  const blocked = report && projectId && files.length ? blockedPromotion(report) : null;
  useEffect(() => {
    if (!sessionId) return;
    const refresh = (commit?: string) => {
      const state = useAppStore.getState();
      if (state.activeSession?.id === sessionId) void state.refreshSessionDiff(false, commit);
    };
    const onFocus = () => refresh();
    refresh();
    const unsubscribe = useAppStore.subscribe((state, previous) => {
      if (state.sessionDiffSummary !== previous.sessionDiffSummary && state.sessionDiff === previous.sessionDiff &&
          !state.workspaceTabs.some(tab => tab.kind === "diff" && tab.sessionId === sessionId)) refresh(state.sessionDiffSummary?.commit);
    });
    window.addEventListener("focus", onFocus);
    return () => {
      unsubscribe();
      window.removeEventListener("focus", onFocus);
    };
  }, [sessionId, revision]);

  useEffect(() => {
    if (!sessionId || !writable || !report) return;
    const controller = new AbortController();
    void api.workspaceDirectory(sessionId, "", controller.signal).then(({ entries }) => {
      if (!controller.signal.aborted) setWorkingTreeChanges(entries.some(entry => entry.git_status));
    }).catch(() => undefined);
    return () => controller.abort();
  }, [sessionId, writable, report]);

  const commit = async () => {
    if (!sessionId || busy || dirty) return;
    setBusy(true);
    try {
      const result = await api.commitWorkspaceChanges(sessionId, message.trim() || undefined);
      notifyInApp(result.committed ? "Committed workspace edits." : "No workspace edits to commit.", "info");
      setMessage("");
      setWorkingTreeChanges(false);
      workspaceChanged(sessionId, { commit: result.commit });
    } catch (error) { reportInAppError(error); }
    finally { setBusy(false); }
  };
  const updateBase = async () => {
    if (!sessionId || busy) return;
    setBusy(true);
    try {
      const base = await api.sessionBaseStatus(sessionId);
      if (base.blocked_reason || base.approved_update_waiting) {
        notifyInApp(base.blocked_reason ?? "An approved update is already waiting.", "warning");
      } else if (base.behind) await offerSessionBaseUpdates([base]);
      window.dispatchEvent(new Event("mh-base-changed"));
      setRevision(value => value + 1);
    } catch (error) { reportInAppError(error); }
    finally { setBusy(false); }
  };
  const uncommitted = workingTreeChanges || (report?.review?.state === "unverified" && !report.review.revision);
  return <section aria-label="Source control" className="flex min-h-0 flex-1 flex-col text-xs">
    <div className="space-y-1 border-b border-line p-2">
      <div className="flex items-center gap-1">
        <Tooltip asChild text={report ? `${report.integration_branch} → ${report.base_branch}` : undefined}>
          <span className="min-w-0 flex-1 truncate font-mono text-ink-soft">
            {report ? `${report.integration_branch.replace(/^mh\/s_[^/]+\/integration$/, "integration")} → ${report.base_branch}` : "Project checkout"}
          </span>
        </Tooltip>
        <IconButton size="sm" label="Refresh Git" icon={RefreshCw} disabled={busy}
          onClick={() => { setRevision(value => value + 1); window.dispatchEvent(new Event("mh-base-changed")); }} />
      </div>
      <div className="flex flex-wrap items-center gap-1">
        {pull && <Button variant="ghost" size="sm" icon={ArrowDown} loading={pull.pending}
          aria-label={upstream ? `Pull from upstream · ${upstream.behind} behind` : "Pull from upstream"}
          onClick={() => void pull.run().then(changed => {
            if (changed) { setRevision(value => value + 1); window.dispatchEvent(new Event("mh-base-changed")); }
          })}>Pull {upstream?.behind}</Button>}
        {push && <Button variant="ghost" size="sm" icon={ArrowUp} loading={push.pending}
          aria-label={upstream ? `Push to upstream · ${upstream.ahead} ahead` : "Push to upstream"}
          onClick={() => void push.run()}>Push {upstream?.ahead}</Button>}
      </div>
      {report && <div className="flex flex-wrap items-center gap-2 px-1 text-ink-muted">
        {report.ahead_commits} ahead · {behind ?? 0} behind
        {!!behind && writable && <Button size="sm" disabled={busy || dirty || !!activeTurns} onClick={() => void updateBase()}>Update base</Button>}
      </div>}
      {sessionId && writable && uncommitted && <form className="flex gap-1 pt-1" onSubmit={event => { event.preventDefault(); void commit(); }}>
        <input aria-label="Commit message" placeholder="Commit message" className="mh-input min-w-0 flex-1" value={message}
          onChange={event => setMessage(event.target.value)} disabled={busy} />
        <Button type="submit" size="sm" variant="primary" disabled={dirty || busy || status !== "ready"}>Commit</Button>
      </form>}
    </div>
    <div className="min-h-0 flex-1 overflow-auto p-2">
      {!sessionId ? <p className="p-2 text-ink-muted">
        {session?.isolation_mode === "shared_cwd" && !session.side_chat_parent_id
          ? "This chat edits the shared folder directly. Start a chat with isolated worktrees to review session changes."
          : "Open a Git session to review changes."}
      </p>
        : status === "error" ? <p role="alert" className="p-2 text-neg">Could not load changes. Refresh Git to retry.</p>
        : !files.length ? <p role="status" className="p-2 text-ink-muted">{status === "loading" ? "Loading changes…" : "No file changes."}</p>
        : files.map(file => <div key={file.path} className="group flex items-center rounded-md hover:bg-hover">
          <Button size="sm" variant="ghost" className="min-w-0 flex-1 justify-start px-1" tooltip={file.path}
            aria-label={`Review ${file.path}`} onClick={() => { useAppStore.getState().setDiffModalOpen(true, file.path); onNavigate?.(); }}>
            <span className={file.status === "A" ? "text-pos" : file.status === "D" ? "text-neg" : "text-warn"}>{file.status}</span>
            <span className="truncate" dir="rtl"><bdi>{file.path}</bdi></span>
          </Button>
          <div className="flex pointer-fine:hidden pointer-fine:group-hover:flex pointer-fine:group-focus-within:flex">
            {file.status !== "D" && <IconButton size="sm" label={`Open ${file.path}`} icon={FileCode2}
              onClick={() => { useAppStore.getState().openFileTab(sessionId, file.path); onNavigate?.(); }} />}
            {writable && <IconButton size="sm" label={`Discard ${file.path}`} icon={Undo2} disabled={status !== "ready" || busy}
              onClick={() => void discardFile(sessionId, file, onNavigate)} />}
          </div>
        </div>)}
    </div>
    {blocked && <p className="px-3 py-2 text-warn">{blocked}</p>}
    {sessionId && <footer className="flex flex-wrap items-center justify-between gap-1 border-t border-line p-2">
      <ApplyChanges />
      <IconButton size="sm" label="Saved versions" icon={History} onClick={() => { openSessionVersions(sessionId); onNavigate?.(); }} />
    </footer>}
  </section>;
}
