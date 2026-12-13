import { Checkbox } from "../common/FormControls";
import { Tooltip } from "../common/Tooltip";
import { Button } from "../common/Button";
import { FileDiffPanel } from "./FileDiffPanel";
import { useShallow } from "zustand/react/shallow";
import { ModalDialog } from "./ModalDialog";
import { useEffect, useMemo, useState } from "react";
import {
  ChevronDown,
  CircleAlert,
  ExternalLink,
  FileCode2,
  FileImage,
  GitMerge,
  Loader2,
  RefreshCw,
  X,
} from "lucide-react";
import { api } from "../../api/client";
import { notifyInApp } from "../../inAppNotifications";
import { useProjectPush } from "../../projectPush";
import { SessionFileLink } from "../common/SessionFileLink";
import { useAppStore } from "../../store/useAppStore";
import type { PromoteMode, SessionDiffReport, WorkflowPromotion } from "../../types/api";
import { DiffViewer, parseUnifiedDiff } from "../common/DiffViewer";

export function DiffReviewModal({ onClose, docked = false, visible = true }: { onClose: () => void; docked?: boolean; visible?: boolean }) {
  const {
    activeSession,
    sessionDiff,
    sessionDiffStatus,
    refreshSessionDiff,
  } = useAppStore(useShallow((state) => ({
    activeSession: state.activeSession,
    sessionDiff: state.sessionDiff,
    sessionDiffStatus: state.sessionDiffStatus,
    refreshSessionDiff: state.refreshSessionDiff,
  })));

  const [selectedFile, setSelectedFile] = useState<string | null>(null);
  const [promotionReview, setPromotionReview] = useState<SessionDiffReport | null>(null);
  const [promotionError, setPromotionError] = useState<string | null>(null);
  const [workflowPromotion, setWorkflowPromotion] = useState<WorkflowPromotion | null>(null);
  const [acknowledgedWorkflow, setAcknowledgedWorkflow] = useState(false);
  const [promoting, setPromoting] = useState(false);
  const [marking, setMarking] = useState(false);
  const [reviewError, setReviewError] = useState("");
  const [fixRequestedFor, setFixRequestedFor] = useState<string>();

  const sections = useMemo(
    () => parseUnifiedDiff(sessionDiff?.unified_diff ?? ""),
    [sessionDiff?.unified_diff]
  );
  useEffect(() => {
    if (!visible) return;
    const onFocus = () => {
      if (!promoting && useAppStore.getState().sessionDiffStatus !== "loading") void refreshSessionDiff();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [refreshSessionDiff, promoting, visible]);

  const promotionSession = activeSession?.id;
  useEffect(() => {
    setWorkflowPromotion(null);
    setAcknowledgedWorkflow(false);
    if (!visible || !promotionSession || sessionDiffStatus !== "ready") return;
    const controller = new AbortController();
    void api.workflowPromotion(promotionSession, controller.signal).then(result => {
      if (!controller.signal.aborted) setWorkflowPromotion(result);
    }).catch(() => undefined);
    return () => controller.abort();
  }, [visible, promotionSession, sessionDiff, sessionDiffStatus]);

  if (!activeSession) return null;

  const baseBranch = activeSession.base_branch ?? sessionDiff?.base_branch ?? "project checkout";
  const stat = sessionDiff?.diff_stat;
  const hasChanges =
    (stat?.files_changed ?? 0) > 0 || (sessionDiff?.ahead_commits ?? 0) > 0;

  const ready = sessionDiffStatus === "ready";
  const review = sessionDiff?.review;
  const checkout = sessionDiff?.project_checkout;
  const head = checkout?.head_sha;
  const base = sessionDiff?.base_commit_sha;
  const baseChanged = checkout?.branch === baseBranch && head && base && head !== base;
  const blockedReason = checkout?.blocked_reason ?? (!head ? "The project checkout could not be verified. Refresh to check again." : null);
  const unfinishedWorkflow = !!workflowPromotion?.issues.length;
  const promoteOpen = ready && !!sessionDiff && promotionReview === sessionDiff && !blockedReason;
  const markReviewed = async () => {
    if (!ready || !review?.revision || marking) return;
    setMarking(true);
    setReviewError("");
    try {
      await api.markInboxReviewed(activeSession.id, review.revision);
      await refreshSessionDiff();
    } catch (cause) {
      setReviewError(cause instanceof Error ? cause.message : "Could not mark this revision reviewed.");
      await refreshSessionDiff();
    } finally { setMarking(false); }
  };
  const requestFix = async () => {
    if (!review?.revision || review.state !== "failed" || marking) return;
    const commit = review.revision.head;
    setMarking(true);
    setReviewError("");
    try {
      await api.requestCheckFix(activeSession.id, commit);
      setFixRequestedFor(commit);
    } catch (cause) {
      setReviewError(cause instanceof Error ? cause.message : "Could not request a fix.");
    } finally { setMarking(false); }
  };
  const handlePromote = async (mode: PromoteMode) => {
    const current = useAppStore.getState();
    if (current.activeSession?.id !== activeSession.id || current.sessionDiffStatus !== "ready" ||
        current.sessionDiff !== promotionReview || !head || blockedReason || promoting || (unfinishedWorkflow && !acknowledgedWorkflow)) return;
    setPromotionReview(null);
    setPromotionError(null);
    setPromoting(true);
    try {
      const receipt = acknowledgedWorkflow && workflowPromotion ? { id: workflowPromotion.id, head: workflowPromotion.head } : undefined;
      const res = receipt ? await api.promoteSession(activeSession.id, mode, head, receipt)
        : await api.promoteSession(activeSession.id, mode, head);
      // The target branch moved even when the session could not be updated.
      const projectId = activeSession.project_id;
      const branch = res.result.target_branch;
      const pushedCommit = res.result.new_head_sha;
      const push = projectId && pushedCommit ? {
        label: `Push ${branch}`,
        run: () => void useProjectPush.getState().push(projectId, { expected_branch: branch, expected_head_sha: pushedCommit }),
      } : undefined;
      notifyInApp(res.warning ?? res.result.summary, res.warning ? "warning" : "success", push);
      if (useAppStore.getState().activeSession?.id !== activeSession.id) return;
      if (res.warning) {
        setPromotionError(res.warning);
        await refreshSessionDiff();
        return;
      }
      onClose();
      void refreshSessionDiff();
    } catch (e) {
      if (useAppStore.getState().activeSession?.id === activeSession.id) {
        setPromotionError(e instanceof Error ? e.message : String(e));
        await refreshSessionDiff();
      }
    } finally {
      setPromoting(false);
    }
  };

  const panel = (
      <div className={`flex min-h-0 min-w-0 flex-col overflow-hidden ${docked ? "flex-1" : "h-[calc(var(--workspace-height,100dvh)*0.84)]"}`}>
        {/* Header */}
        <header className="@container relative z-10 flex flex-wrap items-center justify-between gap-3 border-b border-line bg-elevated/60 px-5 py-3.5">
          <div className="flex items-center gap-3 min-w-0">
            <div className="w-8 h-8 rounded-lg bg-pos-soft border border-pos/30 flex items-center justify-center text-pos shrink-0">
              <GitMerge className="w-4 h-4" />
            </div>
            <div className="min-w-0">
              <h2 className="text-sm font-semibold text-ink truncate">
                Review Session Changes
              </h2>
              <div className="flex items-center gap-2 text-xs font-mono text-ink-muted truncate">
                <span className="select-text">{sessionDiff?.integration_branch ?? activeSession.integration_branch}</span>
                {activeSession.project_id ? (
                  <>
                    <span>→</span>
                    <span className="select-text text-ink">{baseBranch}</span>
                  </>
                ) : (
                  <span className="text-ink-muted">(standalone workspace)</span>
                )}
                {ready && stat && stat.files_changed > 0 && (
                  <span>
                    · {stat.files_changed} {stat.files_changed === 1 ? "file" : "files"} (
                    <span className="text-pos">+{stat.insertions}</span> /{" "}
                    <span className="text-neg">-{stat.deletions}</span>)
                  </span>
                )}
              </div>
            </div>
          </div>

          <div className="flex items-center gap-2 @min-[36rem]:relative">
            <Button variant="plain" type="button" aria-label="Refresh changes" tooltip="Refresh changes" disabled={sessionDiffStatus === "loading" || promoting}
              className="rounded-md p-2 text-ink-muted hover:bg-hover hover:text-ink disabled:opacity-50"
              onClick={() => { setPromotionReview(null); setPromotionError(null); void refreshSessionDiff(); }}>
              <RefreshCw className="h-4 w-4" />
            </Button>
            {hasChanges && activeSession.project_id !== null && (
              <div className="@min-[36rem]:relative">
                <Button variant="plain"
                  type="button"
                  disabled={promoting || !ready || !!blockedReason || (unfinishedWorkflow && !acknowledgedWorkflow)}
                  aria-expanded={promoteOpen}
                  onClick={() => setPromotionReview(promoteOpen ? null : sessionDiff)}
                  className="inline-flex max-w-full items-center gap-1.5 rounded-md border border-pos/30 bg-pos-soft px-3 py-2 text-xs font-semibold text-pos hover:border-pos disabled:opacity-50"
                >
                  {promoting && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
                  <span>Promote to {baseBranch}</span>
                  <ChevronDown className="w-3.5 h-3.5" />
                </Button>

                {promoteOpen && (
                  <>
                    <div
                      className="fixed inset-0 z-20"
                      onClick={() => setPromotionReview(null)}
                    />
                    <div className="absolute right-3 top-full z-30 mt-1.5 w-64 max-w-[calc(100vw-5rem)] space-y-0.5 rounded-menu border border-line-strong bg-panel p-1 text-xs shadow-2xl @min-[36rem]:right-0">
                      <Button variant="plain"
                        type="button"
                        onClick={() => void handlePromote("merge")}
                        className="w-full px-3 py-2 rounded-md text-left hover:bg-hover transition-colors"
                      >
                        <div className="font-medium text-ink">Fast-Forward / Merge</div>
                        <div className="text-xs text-ink-muted">
                          Preserve branch history cleanly
                        </div>
                      </Button>
                      <Button variant="plain"
                        type="button"
                        onClick={() => void handlePromote("squash")}
                        className="w-full px-3 py-2 rounded-md text-left hover:bg-hover transition-colors"
                      >
                        <div className="font-medium text-ink">Squash Merge</div>
                        <div className="text-xs text-ink-muted">
                          Single clean commit on {baseBranch}
                        </div>
                      </Button>
                      <Button variant="plain"
                        type="button"
                        onClick={() => void handlePromote("patch")}
                        className="w-full px-3 py-2 rounded-md text-left hover:bg-hover transition-colors"
                      >
                        <div className="font-medium text-ink">Apply Uncommitted Patch</div>
                        <div className="text-xs text-ink-muted">
                          Leave the applied changes unstaged in your checkout
                        </div>
                      </Button>
                    </div>
                  </>
                )}
              </div>
            )}

            <Button variant="plain"
              type="button"
              aria-label="Close diff review"
              onClick={onClose}
              className="p-2 rounded-md text-ink-muted hover:text-ink hover:bg-hover transition-colors"
            >
              <X className="w-4 h-4" />
            </Button>
          </div>
        </header>
        {ready && review && <div className="flex flex-wrap items-center gap-3 border-b border-line bg-panel px-5 py-2.5 text-xs">
          <span className="font-medium">{review.changed_since_review && review.state !== "reviewed" ? "Changes since your review" : {
            working: "Integration in progress", checking: "Checking changes", unverified: "Current changes unverified",
            failed: "Check failed", ready: "Ready to review", reviewed: "Reviewed", applied: "Applied to project checkout",
          }[review.state]}</span>
          {review.revision && <code className="text-ink-muted">{review.revision.head.slice(0, 8)}</code>}
          <span className="text-ink-muted">{!review.check_configured ? "No check configured" : {
            working: "Check pending", checking: "Check running", unverified: "Awaiting current check evidence",
            failed: "Check failed for this revision", ready: "Check passed", reviewed: "Check passed", applied: "Check passed",
          }[review.state]}</span>
          {review.state === "ready" && <Button size="sm" disabled={marking} onClick={() => void markReviewed()}>{marking ? "Saving…" : "Mark reviewed"}</Button>}
          {review.state === "failed" && review.revision && <Button size="sm" disabled={marking || fixRequestedFor === review.revision.head}
            onClick={() => void requestFix()}>{fixRequestedFor === review.revision.head ? "Fix requested" : "Request fix"}</Button>}
        </div>}
        {reviewError && <p role="alert" className="px-5 py-2 text-xs text-neg">{reviewError}</p>}
        {ready && activeSession.project_id && sessionDiff && (
          <div className="flex flex-wrap items-center gap-x-4 gap-y-1 border-b border-line bg-panel px-5 py-2.5 text-xs">
            {base && <span className="text-ink-muted">Session base <Tooltip asChild text={base}><code className="ml-1 select-text text-ink-soft">{base.slice(0, 8)}</code></Tooltip></span>}
            {head && <span className="min-w-0 break-all text-ink-muted">Project checkout <Tooltip asChild text={head}><code className="ml-1 select-text text-ink-soft">{checkout?.branch ?? "Detached HEAD"} · {head.slice(0, 8)}</code></Tooltip></span>}
            {blockedReason ? <p className="flex w-full select-text items-start gap-1.5 text-warn"><CircleAlert aria-hidden="true" className="mt-0.5 h-3.5 w-3.5 shrink-0" />{blockedReason}</p>
              : baseChanged && <p className="w-full text-ink-soft">{baseBranch} has moved since this session started. Promotion applies the session changes to its current commit.</p>}
          </div>
        )}
        {unfinishedWorkflow && workflowPromotion && <div className="space-y-2 border-b border-warn/30 bg-warn-soft px-5 py-2 text-xs text-warn">
          <p className="font-semibold">Unfinished workflow steps</p>
          <ul className="list-disc pl-4">{workflowPromotion.issues.map(issue => <li key={issue}>{issue}</li>)}</ul>
          <label className="flex min-h-8 items-center gap-2">
            <Checkbox checked={acknowledgedWorkflow} onChange={setAcknowledgedWorkflow} />
            Promote independently of this workflow
          </label>
        </div>}
        {promotionError && promotionError !== blockedReason && <p role="alert" className="border-b border-neg/30 bg-neg-soft px-5 py-2 text-xs text-neg">{promotionError}</p>}
        {ready && sessionDiff?.truncated && !sessionDiff.files && (
          <p role="status" className="border-b border-warn/30 bg-warn-soft px-5 py-2 text-xs text-warn">
            Only part of the diff fits in this preview. The totals above include all changes.
          </p>
        )}

        {/* 2-Column Body: File Sidebar + Diff Pane */}
        {sessionDiff?.files ? <FileDiffPanel key={`${activeSession.id}:${review?.revision?.base ?? ""}:${review?.revision?.head ?? ""}`} sessionId={activeSession.id} files={sessionDiff.files} revision={review?.revision} /> : (
        <div className="flex-1 flex min-h-0">
          {ready && sections.length > 0 && (
            <nav
              aria-label="Changed files"
              className="w-64 shrink-0 border-r border-line bg-inset/60 p-2.5 overflow-y-auto space-y-1 hidden sm:block"
            >
              <Button variant="plain"
                type="button"
                onClick={() => setSelectedFile(null)}
                className={`w-full px-2.5 py-2 rounded-md text-left text-xs flex items-center justify-between transition-colors ${
                  selectedFile === null
                    ? "bg-brand-soft text-ink font-medium"
                    : "text-ink-soft hover:bg-hover"
                }`}
              >
                <span>All changed files</span>
                <span className="font-mono text-xs text-ink-muted">
                  {sections.length}
                </span>
              </Button>

              {sections.map((sec) => {
                const active = selectedFile === sec.filename;
                return (
                  <div
                    key={sec.filename}
                    className={`group flex items-center justify-between gap-1.5 rounded-lg px-2.5 py-2 text-xs transition-colors ${
                      active ? "bg-brand-soft text-ink" : "hover:bg-hover text-ink-soft"
                    }`}
                  >
                    <Button variant="plain"
                      type="button"
                      onClick={() => setSelectedFile(sec.filename)}
                      className="flex items-center gap-2 min-w-0 flex-1 text-left"
                    >
                      {sec.binary ? (
                        <FileImage className="w-3.5 h-3.5 text-brand-ink shrink-0" />
                      ) : (
                        <FileCode2 className="w-3.5 h-3.5 text-brand-ink shrink-0" />
                      )}
                      <span className="truncate font-mono text-xs">
                        {sec.filename}
                      </span>
                    </Button>

                    <div className="flex items-center gap-1.5 shrink-0 font-mono text-2xs">
                      {sec.binary ? (
                        <span className="text-ink-muted">bin</span>
                      ) : (
                        <>
                          <span className="text-pos">+{sec.additions}</span>
                          <span className="text-neg">-{sec.deletions}</span>
                        </>
                      )}
                      <SessionFileLink
                        sessionId={activeSession.id}
                        path={sec.filename}
                        ariaLabel={`Open ${sec.filename}`}
                        className="pointer-fine:opacity-0 group-hover:opacity-100 focus:opacity-100 p-1 text-ink-muted hover:text-brand-ink"
                      >
                        <ExternalLink className="w-3 h-3" />
                      </SessionFileLink>
                    </div>
                  </div>
                );
              })}
            </nav>
          )}

          <div className="flex-1 min-w-0 overflow-auto p-4 bg-app">
            {sessionDiffStatus === "loading" ? (
              <p role="status" className="flex items-center justify-center gap-2 p-6 text-sm text-ink-muted">
                <Loader2 aria-hidden="true" className="h-4 w-4 animate-spin motion-reduce:animate-none" />
                Loading session changes…
              </p>
            ) : sessionDiffStatus === "error" ? (
              <div role="alert" className="flex flex-col items-center gap-2 p-6 text-sm text-ink-muted">
                <p>Could not load session changes.</p>
                <Button variant="plain" type="button" className="settings-button" onClick={() => void refreshSessionDiff()}>Retry</Button>
              </div>
            ) : (
              <DiffViewer parsedSections={sections} selectedFile={selectedFile} />
            )}
          </div>
        </div>)}
      </div>
  );
  return docked ? panel : <ModalDialog presentation="ios-sheet" label="Review changes"
    className="max-w-5xl border border-line-strong bg-panel shadow-2xl overflow-hidden" onClose={onClose}>{panel}</ModalDialog>;
}
