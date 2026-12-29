import { ApplyChanges, blockedPromotion } from "../common/ApplyChanges";
import { IconButton } from "../common/IconButton";
import { Button } from "../common/Button";
import { FileDiffPanel } from "./FileDiffPanel";
import { useShallow } from "zustand/react/shallow";
import { ModalDialog } from "./ModalDialog";
import { useEffect, useMemo, useState } from "react";
import {
  ExternalLink,
  FileCode2,
  FileImage,
  Loader2,
  RefreshCw,
  X,
} from "lucide-react";
import { api } from "../../api/client";
import { SessionFileLink } from "../common/SessionFileLink";
import { useAppStore } from "../../store/useAppStore";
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

  const draftOpen = useAppStore(state => state.workspaceTabs.some(tab => tab.kind === "diff" && tab.sessionId === activeSession?.id && tab.draft));
  const [selectedFile, setSelectedFile] = useState<string | null>(null);
  const [promotionError, setPromotionError] = useState<string | null>(null);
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
      if (useAppStore.getState().sessionDiffStatus !== "loading") void refreshSessionDiff();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [refreshSessionDiff, visible]);

  if (!activeSession) return null;

  const baseBranch = activeSession.base_branch ?? sessionDiff?.base_branch ?? "project checkout";
  const ready = sessionDiffStatus === "ready";
  const review = sessionDiff?.review;
  const checkout = sessionDiff?.project_checkout;
  const head = checkout?.head_sha;
  const base = sessionDiff?.base_commit_sha;
  const baseChanged = checkout?.branch === baseBranch && head && base && head !== base;
  const blockedReason = activeSession.project_id && sessionDiff ? blockedPromotion(sessionDiff) : null;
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
  const actions = <>
    {ready && review?.state === "ready" && <Button size="sm" variant="ghost" disabled={marking || draftOpen} onClick={() => void markReviewed()}>Mark reviewed</Button>}
    <IconButton size="sm" label="Refresh changes" icon={RefreshCw} disabled={sessionDiffStatus === "loading"}
      onClick={() => { setPromotionError(null); void refreshSessionDiff(); }} />
    <ApplyChanges onApplied={onClose} onError={setPromotionError} />
    <IconButton size="sm" label="Close diff review" icon={X} onClick={onClose} />
  </>;
  const warning = promotionError || reviewError || blockedReason ||
    (baseChanged && `${baseBranch} has moved since this session started. Applying uses its current commit.`) ||
    (review?.state === "failed" && "Check failed for this revision.") ||
    (sessionDiff?.truncated && !sessionDiff.files && "Only part of the diff fits in this preview.");
  const notice = ready && warning && <div role={promotionError || reviewError ? "alert" : "status"}
    className="flex shrink-0 items-center gap-2 border-b border-line bg-warn-soft px-3 py-1 text-xs text-ink">
    <span className="min-w-0 wrap-anywhere">{warning}{blockedReason && warning !== blockedReason && <span> {blockedReason}</span>}</span>
    {review?.state === "failed" && review.revision && <Button size="sm" disabled={marking || fixRequestedFor === review.revision.head}
      onClick={() => void requestFix()}>{fixRequestedFor === review.revision.head ? "Fix requested" : "Request fix"}</Button>}
  </div>;
  const panel = (
    <div className={`flex min-h-0 min-w-0 flex-col overflow-hidden ${docked ? "flex-1" : "h-[calc(var(--workspace-height,100dvh)*0.84)]"}`}>
      {sessionDiff?.files || (draftOpen && sessionDiffStatus === "loading")
        ? <FileDiffPanel key={activeSession.id} sessionId={activeSession.id} files={sessionDiff?.files}
        revision={review?.revision} actions={actions} notice={notice} /> : <>
        <header className="flex h-10 shrink-0 items-center justify-end gap-1 overflow-x-auto border-b border-line px-2 pointer-coarse:h-12">{actions}</header>
        {notice}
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
        </div></>}
      </div>
  );
  return docked ? panel : <ModalDialog presentation="ios-sheet" label="Review changes"
    className="max-w-5xl border border-line-strong bg-panel shadow-2xl overflow-hidden" onClose={onClose}>{panel}</ModalDialog>;
}
