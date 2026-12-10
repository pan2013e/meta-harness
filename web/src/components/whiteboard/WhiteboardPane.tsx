import { Button } from "../common/Button";
import { saveGeneratedFile } from "../common/FileDownload";
import { useCallback, useRef, useEffect, useState } from "react";
import { Loader2, Plus } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { useExperimentalSettings } from "../../store/useExperimentalSettings";
import { api } from "../../api/client";
import { copyPlainText } from "../../desktop";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { composerDraftKey, useAppStore } from "../../store/useAppStore";
import type { SketchboardPlanRun, WhiteboardMutationOp, WhiteboardNode } from "../../types/api";
import { WhiteboardCanvas } from "./WhiteboardCanvas";
import { WhiteboardToolbar } from "./WhiteboardToolbar";
import { SketchboardPlanPreview } from "./SketchboardPlanPreview";
import { markdownSketchboardLink, sketchboardHref, sketchboardTitle } from "../../sketchboardLinks";

export function WhiteboardPane({ mode = "tab", boardId }: { mode?: "tab" | "split"; boardId?: string }) {
  const {
    activeProjectId,
    activeSession,
    members,
    whiteboards,
    activeWhiteboard,
    whiteboardRevisions,
    whiteboardLoading,
    whiteboardIncludeArchived,
    whiteboardHighlightedNodeIds,
    whiteboardFocusRequest,
    loadWhiteboards,
    selectWhiteboard,
    createWhiteboard,
    mutateWhiteboard,
    updateWhiteboardMeta,
    deleteWhiteboard,
    loadWhiteboardRevisions,
    restoreWhiteboardRevision,
    promoteWhiteboardCardToFact,
    setSessionActiveWhiteboard,
    openWhiteboard,
    setWhiteboardSplitOpen,
    openFileTab,
  } = useAppStore(useShallow((s) => ({
    activeProjectId: s.activeProjectId,
    activeSession: s.activeSession,
    members: s.members,
    whiteboards: s.whiteboards,
    activeWhiteboard: s.activeWhiteboard,
    whiteboardRevisions: s.whiteboardRevisions,
    whiteboardLoading: s.whiteboardLoading,
    whiteboardIncludeArchived: s.whiteboardIncludeArchived,
    whiteboardHighlightedNodeIds: s.whiteboardHighlightedNodeIds,
    whiteboardFocusRequest: s.whiteboardFocusRequest,
    loadWhiteboards: s.loadWhiteboards,
    selectWhiteboard: s.selectWhiteboard,
    createWhiteboard: s.createWhiteboard,
    mutateWhiteboard: s.mutateWhiteboard,
    updateWhiteboardMeta: s.updateWhiteboardMeta,
    deleteWhiteboard: s.deleteWhiteboard,
    loadWhiteboardRevisions: s.loadWhiteboardRevisions,
    restoreWhiteboardRevision: s.restoreWhiteboardRevision,
    promoteWhiteboardCardToFact: s.promoteWhiteboardCardToFact,
    setSessionActiveWhiteboard: s.setSessionActiveWhiteboard,
    openWhiteboard: s.openWhiteboard,
    setWhiteboardSplitOpen: s.setWhiteboardSplitOpen,
    openFileTab: s.openFileTab,
  })));

  const plansEnabled = useExperimentalSettings((state) => state.sketchboardPlans);
  const [planPreviewRequest, requestPlanPreview] = useState(0);
  const [plan, setPlan] = useState<SketchboardPlanRun | null>(null);
  const [previewCardIds, setPreviewCardIds] = useState<string[]>([]);
  const [selectedPlanCard, setSelectedPlanCard] = useState<string | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [revisionsLoading, setRevisionsLoading] = useState(false);
  const [fitRequest, requestFit] = useState(0);
  const editingRevision = useRef(false);
  const [undoStacks, setUndoStacks] = useState<Record<string, { undo: number[]; redo: number[] }>>({});
  const [canSplit, setCanSplit] = useState(() => (typeof window !== "undefined" ? window.innerWidth >= 1024 : true));

  useEffect(() => {
    const onResize = () => setCanSplit(window.innerWidth >= 1024);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  useEffect(() => {
    if (!boardId && !activeWhiteboard && whiteboards.length === 0 && (activeProjectId || activeSession)) {
      void loadWhiteboards();
    }
  }, [boardId, activeWhiteboard, whiteboards.length, activeProjectId, activeSession, loadWhiteboards]);

  const board = !boardId || activeWhiteboard?.id === boardId ? activeWhiteboard : null;
  const canPreviewPlan = plansEnabled && activeSession && !activeSession.archived_at &&
    !activeSession.side_chat_parent_id && activeSession.isolation_mode !== "shared_cwd";
  const currentStacks = board ? (undoStacks[board.id] ?? { undo: [], redo: [] }) : { undo: [], redo: [] };

  const handleCreateBoard = async (title: string) => {
    try {
      const created = await createWhiteboard(title, "", true);
      if (created && boardId) await openWhiteboard({ boardId: created.id, preferSplit: false });
    } catch (err) {
      reportInAppError(err);
    }
  };

  const handleMutate = useCallback(
    async (ops: WhiteboardMutationOp[]) => {
      if (!board || editingRevision.current) return false;
      const beforeRev = board.revision;
      editingRevision.current = true;
      try {
        const updated = await mutateWhiteboard(board.id, ops, beforeRev);
        if (!updated) return false;
        if (updated.revision > beforeRev) {
          setUndoStacks((prev) => {
            const cur = prev[board.id] ?? { undo: [], redo: [] };
            return {
              ...prev,
              [board.id]: { undo: [...cur.undo.slice(-29), beforeRev], redo: [] },
            };
          });
        }
        return true;
      } catch (err) {
        reportInAppError(err);
        return false;
      } finally {
        editingRevision.current = false;
      }
    },
    [board, mutateWhiteboard]
  );

  const handleUndo = useCallback(async () => {
    if (!board || editingRevision.current || currentStacks.undo.length === 0) return;
    const targetRev = currentStacks.undo[currentStacks.undo.length - 1];
    const currentRev = board.revision;
    editingRevision.current = true;
    try {
      await restoreWhiteboardRevision(board.id, targetRev);
      setUndoStacks((prev) => {
        const cur = prev[board.id] ?? { undo: [], redo: [] };
        return {
          ...prev,
          [board.id]: {
            undo: cur.undo.slice(0, -1),
            redo: [...cur.redo, currentRev],
          },
        };
      });
    } catch (err) {
      reportInAppError(err);
    } finally {
      editingRevision.current = false;
    }
  }, [board, currentStacks.undo, restoreWhiteboardRevision]);

  const handleRedo = useCallback(async () => {
    if (!board || editingRevision.current || currentStacks.redo.length === 0) return;
    const targetRev = currentStacks.redo[currentStacks.redo.length - 1];
    const currentRev = board.revision;
    editingRevision.current = true;
    try {
      await restoreWhiteboardRevision(board.id, targetRev);
      setUndoStacks((prev) => {
        const cur = prev[board.id] ?? { undo: [], redo: [] };
        return {
          ...prev,
          [board.id]: {
            undo: [...cur.undo, currentRev],
            redo: cur.redo.slice(0, -1),
          },
        };
      });
    } catch (err) {
      reportInAppError(err);
    } finally {
      editingRevision.current = false;
    }
  }, [board, currentStacks.redo, restoreWhiteboardRevision]);

  const handleRestoreRevision = async (revision: number) => {
    if (!board || editingRevision.current) return;
    editingRevision.current = true;
    try {
      await restoreWhiteboardRevision(board.id, revision);
    } catch (error) {
      reportInAppError(error);
    } finally {
      editingRevision.current = false;
    }
  };

  const handleOpenHistory = useCallback(() => {
    if (!board) return;
    setRevisionsLoading(true);
    void loadWhiteboardRevisions(board.id)
      .catch(reportInAppError)
      .finally(() => setRevisionsLoading(false));
  }, [board, loadWhiteboardRevisions]);

  const handleCopyMarkdown = useCallback(async () => {
    if (!board) return;
    try {
      const md = await api.exportWhiteboardText(board.id, "markdown");
      await copyPlainText(md);
      notifyInApp("Copied Sketchboard Markdown to clipboard.", "success");
    } catch (err) {
      reportInAppError(err);
    }
  }, [board]);

  const handleExportDownload = useCallback(
    (format: "markdown" | "json") => {
      if (!board) return;
      const markdown = format === "markdown";
      void saveGeneratedFile(markdown ? "sketchboard.md" : "sketchboard.json", async () =>
        new Blob([await api.exportWhiteboardText(board.id, format)], {
          type: markdown ? "text/markdown;charset=utf-8" : "application/json",
        })).catch(reportInAppError);
    },
    [board]
  );

  const quote = (node?: WhiteboardNode) => {
    if (!board) return;
    const state = useAppStore.getState();
    const key = composerDraftKey(state.activeSession?.id, state.activeProjectId);
    const text = node?.title || sketchboardTitle(board.title);
    const href = sketchboardHref(board.id, node?.id);
    state.updateComposerDraft(key, (draft) => ({
      quotes: draft.quotes.some((item) => item.href === href) ? draft.quotes :
        [...draft.quotes, { id: crypto.randomUUID(), author: "Sketchboard", text, href }],
    }));
    if (mode === "tab" && state.activeSession) void state.openSessionTab(state.activeSession.id);
  };
  const copyLink = (node?: WhiteboardNode) => {
    if (!board) return;
    void copyPlainText(markdownSketchboardLink(node?.title || sketchboardTitle(board.title), sketchboardHref(board.id, node?.id)))
      .then(() => notifyInApp("Copied Sketchboard link.", "success"))
      .catch(reportInAppError);
  };

  const handlePromoteToFact = useCallback(
    (node: WhiteboardNode) => {
      if (!board) return;
      void promoteWhiteboardCardToFact(board.id, node.id).catch(reportInAppError);
    },
    [board, promoteWhiteboardCardToFact]
  );

  return (
    <section aria-label="Project Sketchboard" className="sketchboard-pane flex min-h-0 flex-1 flex-col bg-panel">
      <WhiteboardToolbar
        boards={whiteboards}
        activeBoard={board}
        sessionActiveBoardId={activeSession?.active_whiteboard_id}
        hasActiveSession={activeSession != null}
        includeArchived={whiteboardIncludeArchived}
        isSplit={mode === "split"}
        canSplit={canSplit && (activeSession !== null || activeProjectId !== null)}
        canUndo={currentStacks.undo.length > 0}
        canRedo={currentStacks.redo.length > 0}
        searchQuery={searchQuery}
        revisions={whiteboardRevisions}
        revisionsLoading={revisionsLoading}
        onSelectBoard={(id) => void (boardId ? openWhiteboard({ boardId: id, preferSplit: false }) : selectWhiteboard(id))}
        onToggleIncludeArchived={(inc) => void loadWhiteboards({ includeArchived: inc })}
        onCreateBoard={handleCreateBoard}
        onRenameBoard={async (id, title) => {
          try {
            await updateWhiteboardMeta(id, { title });
          } catch (err) {
            reportInAppError(err);
          }
        }}
        onArchiveBoard={async (id, archived) => {
          try {
            await updateWhiteboardMeta(id, { archived });
          } catch (err) {
            reportInAppError(err);
          }
        }}
        onDeleteBoard={async (id) => {
          try {
            await deleteWhiteboard(id);
          } catch (err) {
            reportInAppError(err);
          }
        }}
        onFocusForSession={async (id) => {
          try {
            await setSessionActiveWhiteboard(id);
          } catch (err) {
            reportInAppError(err);
          }
        }}
        onFitBoard={() => requestFit((value) => value + 1)}
        onSearchChange={setSearchQuery}
        onUndo={() => void handleUndo()}
        onRedo={() => void handleRedo()}
        onAutoArrange={() => void handleMutate([{ op: "auto_arrange" }]).then((saved) => {
          if (saved) requestFit((value) => value + 1);
        })}
        onOpenHistory={handleOpenHistory}
        onRestoreRevision={(rev) => void handleRestoreRevision(rev)}
        onExportDownload={handleExportDownload}
        onCopyMarkdown={() => void handleCopyMarkdown()}
        onCopyLink={() => copyLink()}
        onQuote={() => quote()}
        onToggleSplit={() => {
          if (mode === "split") {
            void openWhiteboard({ boardId: board?.id, preferSplit: false });
          } else {
            void openWhiteboard({ boardId: board?.id, preferSplit: true });
          }
        }}
        onCloseSplit={mode === "split" ? () => setWhiteboardSplitOpen(false) : undefined}
        onRunPlan={canPreviewPlan && board ? () => requestPlanPreview((value) => value + 1) : undefined}
        canRunPlan={plan?.status !== "running" && (board?.document.nodes.some(node => node.kind === "group" || node.id === selectedPlanCard) ?? false)}
      />

      {canPreviewPlan && board && activeSession && (
        <SketchboardPlanPreview key={activeSession.id + board.id} sessionId={activeSession.id}
          board={board} members={members} onPlanChange={setPlan} onPreviewCards={setPreviewCardIds}
          selectedCard={selectedPlanCard} openRequest={planPreviewRequest} />
      )}

      {whiteboardLoading && !board ? (
        <div className="flex flex-1 items-center justify-center gap-2 text-xs text-ink-muted">
          <Loader2 className="h-4 w-4 animate-spin text-brand-ink" />
          <span>Loading Sketchboard…</span>
        </div>
      ) : !board ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center">
          <p className="text-sm font-medium text-ink">No active Sketchboards</p>
          <p className="max-w-sm text-xs text-ink-muted">
            Create a new Sketchboard or toggle "Show archived boards" to restore an earlier sketch.
          </p>
          <Button variant="plain"
            type="button"
            onClick={() => void handleCreateBoard("Project Sketchboard")}
            className="inline-flex items-center gap-1.5 rounded-md bg-brand px-3 py-1.5 text-xs font-medium text-on-brand hover:bg-brand-hover"
          >
            <Plus className="h-3.5 w-3.5" /> Create Sketchboard
          </Button>
        </div>
      ) : (
        <WhiteboardCanvas
          board={board}
          previewCardIds={previewCardIds}
          onSelectCard={setSelectedPlanCard}
          onPlanTaskAction={activeSession && plan && (plan.status === "running" || plan.status === "paused") ? (action, card, assignee) => {
            void api.controlSketchboardPlan(activeSession.id, plan.id, action === "retry" ?
              { action, card_id: card, assignee } : { action, card_id: card }).then(setPlan).catch(reportInAppError);
          } : undefined}
          planTasks={plansEnabled && plan?.board_id === board.id && plan.session_id === activeSession?.id ? plan.tasks : undefined}
          sessionId={activeSession?.id ?? null}
          canPromoteToFact={board.project_id != null}
          members={members}
          searchQuery={searchQuery}
          highlightedNodeIds={whiteboardHighlightedNodeIds}
          focusRequest={whiteboardFocusRequest}
          fitRequest={fitRequest}
          onMutate={handleMutate}
          onUndo={() => void handleUndo()}
          onRedo={() => void handleRedo()}
          onOpenFile={(path, startLine, endLine) => {
            if (activeSession) openFileTab(activeSession.id, path, startLine ? { startLine, endLine } : undefined);
          }}
          onDiscussInChat={quote}
          onCopyCardLink={copyLink}
          onPromoteToFact={handlePromoteToFact}
        />
      )}
    </section>
  );
}
