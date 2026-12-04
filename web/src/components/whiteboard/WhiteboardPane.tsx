import { useCallback, useEffect, useState } from "react";
import { Loader2, Plus } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { api } from "../../api/client";
import { copyPlainText } from "../../desktop";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { WhiteboardMutationOp, WhiteboardNode } from "../../types/api";
import { WhiteboardCanvas } from "./WhiteboardCanvas";
import { WhiteboardToolbar } from "./WhiteboardToolbar";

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
    insertComposerText,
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
    insertComposerText: s.insertComposerText,
  })));

  const [searchQuery, setSearchQuery] = useState("");
  const [revisionsLoading, setRevisionsLoading] = useState(false);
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
      if (!board) return;
      const beforeRev = board.revision;
      try {
        const updated = await mutateWhiteboard(board.id, ops, beforeRev);
        if (updated && updated.revision > beforeRev) {
          setUndoStacks((prev) => {
            const cur = prev[board.id] ?? { undo: [], redo: [] };
            return {
              ...prev,
              [board.id]: { undo: [...cur.undo.slice(-29), beforeRev], redo: [] },
            };
          });
        }
      } catch (err) {
        reportInAppError(err);
      }
    },
    [board, mutateWhiteboard]
  );

  const handleUndo = useCallback(async () => {
    if (!board || currentStacks.undo.length === 0) return;
    const targetRev = currentStacks.undo[currentStacks.undo.length - 1];
    const currentRev = board.revision;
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
    }
  }, [board, currentStacks.undo, restoreWhiteboardRevision]);

  const handleRedo = useCallback(async () => {
    if (!board || currentStacks.redo.length === 0) return;
    const targetRev = currentStacks.redo[currentStacks.redo.length - 1];
    const currentRev = board.revision;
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
    }
  }, [board, currentStacks.redo, restoreWhiteboardRevision]);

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
      notifyInApp("Copied whiteboard Markdown to clipboard.", "success");
    } catch (err) {
      reportInAppError(err);
    }
  }, [board]);

  const handleExportDownload = useCallback(
    (format: "markdown" | "json") => {
      if (!board) return;
      const a = document.createElement("a");
      a.href = api.exportWhiteboardUrl(board.id, format);
      a.download = "";
      document.body.appendChild(a);
      a.click();
      a.remove();
    },
    [board]
  );

  const handleDiscussInChat = useCallback(
    (node: WhiteboardNode) => {
      if (!board) return;
      insertComposerText(`Regarding whiteboard "${board.title}" card "${node.title}" (${node.id}): `);
      if (mode === "tab" && activeSession) {
        void openWhiteboard({ boardId: board.id, preferSplit: true });
      }
    },
    [board, insertComposerText, mode, activeSession, openWhiteboard]
  );

  const handlePromoteToFact = useCallback(
    (node: WhiteboardNode) => {
      if (!board) return;
      void promoteWhiteboardCardToFact(board.id, node.id).catch(reportInAppError);
    },
    [board, promoteWhiteboardCardToFact]
  );

  return (
    <section aria-label="Project Whiteboard" className="flex min-h-0 flex-1 flex-col bg-panel">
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
        onSearchChange={setSearchQuery}
        onUndo={() => void handleUndo()}
        onRedo={() => void handleRedo()}
        onAutoArrange={() => void handleMutate([{ op: "auto_arrange" }])}
        onOpenHistory={handleOpenHistory}
        onRestoreRevision={(rev) => void restoreWhiteboardRevision(board!.id, rev).catch(reportInAppError)}
        onExportDownload={handleExportDownload}
        onCopyMarkdown={() => void handleCopyMarkdown()}
        onToggleSplit={() => {
          if (mode === "split") {
            void openWhiteboard({ boardId: board?.id, preferSplit: false });
          } else {
            void openWhiteboard({ boardId: board?.id, preferSplit: true });
          }
        }}
        onCloseSplit={mode === "split" ? () => setWhiteboardSplitOpen(false) : undefined}
      />

      {whiteboardLoading && !board ? (
        <div className="flex flex-1 items-center justify-center gap-2 text-xs text-ink-muted">
          <Loader2 className="h-4 w-4 animate-spin text-brand-ink" />
          <span>Loading whiteboard…</span>
        </div>
      ) : !board ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center">
          <p className="text-sm font-medium text-ink">No active whiteboards</p>
          <p className="max-w-sm text-xs text-ink-muted">
            Create a new whiteboard or toggle "Show archived boards" to restore an earlier sketch.
          </p>
          <button
            type="button"
            onClick={() => void handleCreateBoard("Project Whiteboard")}
            className="inline-flex items-center gap-1.5 rounded-lg bg-brand px-3 py-1.5 text-xs font-medium text-white hover:bg-brand-hover"
          >
            <Plus className="h-3.5 w-3.5" /> Create Whiteboard
          </button>
        </div>
      ) : (
        <WhiteboardCanvas
          board={board}
          sessionId={activeSession?.id ?? null}
          canPromoteToFact={board.project_id != null}
          members={members}
          searchQuery={searchQuery}
          highlightedNodeIds={whiteboardHighlightedNodeIds}
          focusRequest={whiteboardFocusRequest}
          onMutate={handleMutate}
          onUndo={() => void handleUndo()}
          onRedo={() => void handleRedo()}
          onOpenFile={(path) => {
            if (activeSession) openFileTab(activeSession.id, path);
          }}
          onDiscussInChat={handleDiscussInChat}
          onPromoteToFact={handlePromoteToFact}
        />
      )}
    </section>
  );
}
