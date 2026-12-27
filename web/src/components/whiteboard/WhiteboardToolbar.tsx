import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { contextMenuLocation, useContextMenu } from "../common/ContextMenu";
import { ModalDialog } from "../modals/ModalDialog";
import { Tooltip } from "../common/Tooltip";
import { MoreHorizontal, Play, Search } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import {
  Archive,
  ArchiveRestore,
  ChevronDown,
  Columns2,
  Copy,
  Download,
  History,
  LayoutGrid,
  Link2,
  MessageSquareQuote,
  Maximize2,
  Pencil,
  Pin,
  Plus,
  Redo2,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
import type { WhiteboardDetail, WhiteboardRevisionEntry, WhiteboardSummary } from "../../types/api";
import { Checkbox, SearchInput } from "../common/FormControls";
import { HistoryPopover } from "./HistoryPopover";
import { sketchboardTitle } from "../../sketchboardLinks";

export function WhiteboardToolbar({
  boards,
  activeBoard,
  sessionActiveBoardId,
  hasActiveSession,
  includeArchived,
  isSplit,
  canSplit,
  canUndo,
  canRedo,
  searchQuery,
  revisions,
  revisionsLoading,
  onSelectBoard,
  onToggleIncludeArchived,
  onCreateBoard,
  onRenameBoard,
  onArchiveBoard,
  onDeleteBoard,
  onFocusForSession,
  onFitBoard,
  onSearchChange,
  onUndo,
  onRedo,
  onAutoArrange,
  onOpenHistory,
  onRestoreRevision,
  onExportDownload,
  onCopyMarkdown,
  onCopyLink,
  onQuote,
  onToggleSplit,
  onCloseSplit,
  onRunPlan,
  canRunPlan = false,
}: {
  boards: WhiteboardSummary[];
  activeBoard: WhiteboardDetail | null;
  sessionActiveBoardId: string | null | undefined;
  hasActiveSession: boolean;
  includeArchived: boolean;
  isSplit: boolean;
  canSplit: boolean;
  canUndo: boolean;
  canRedo: boolean;
  searchQuery: string;
  revisions: WhiteboardRevisionEntry[];
  revisionsLoading: boolean;
  onSelectBoard: (boardId: string) => void;
  onToggleIncludeArchived: (include: boolean) => void;
  onCreateBoard: (title: string) => Promise<void>;
  onRenameBoard: (boardId: string, title: string) => Promise<void>;
  onArchiveBoard: (boardId: string, archived: boolean) => Promise<void>;
  onDeleteBoard: (boardId: string) => Promise<void>;
  onFocusForSession: (boardId: string | null) => Promise<void>;
  onFitBoard: () => void;
  onSearchChange: (q: string) => void;
  onUndo: () => void;
  onRedo: () => void;
  onAutoArrange: () => void;
  onOpenHistory: () => void;
  onRestoreRevision: (revision: number) => void;
  onExportDownload: (format: "markdown" | "json") => void;
  onCopyMarkdown: () => void;
  onCopyLink: () => void;
  onQuote: () => void;
  onToggleSplit: () => void;
  onCloseSplit?: () => void;
  onRunPlan?: () => void;
  canRunPlan?: boolean;
}) {
  const [boardMenuOpen, setBoardMenuOpen] = useState(false);
  const [creatingTitle, setCreatingTitle] = useState("");
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameText, setRenameText] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [filterOpen, setFilterOpen] = useState(false);
  const [mobileHistory, setMobileHistory] = useState(false);
  const { openMenu, contextMenu } = useContextMenu("Sketchboard actions");
  const boardMenu = useRef<HTMLDivElement>(null);
  const historyMenu = useRef<HTMLDivElement>(null);
  const exportMenu = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const open = boardMenuOpen ? { root: boardMenu.current, close: setBoardMenuOpen }
      : historyOpen ? { root: historyMenu.current, close: setHistoryOpen }
        : exportOpen ? { root: exportMenu.current, close: setExportOpen } : null;
    if (!open?.root) return;
    const { root, close } = open;
    const doc = root.ownerDocument;
    const dismissOutside = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.contains(event.target)) close(false);
    };
    const dismissOnEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented ||
          (doc.activeElement !== doc.body && !root.contains(doc.activeElement))) return;
      event.preventDefault();
      close(false);
      root.querySelector("button")?.focus();
    };
    doc.addEventListener("pointerdown", dismissOutside, true);
    root.addEventListener("keydown", dismissOnEscape);
    return () => {
      doc.removeEventListener("pointerdown", dismissOutside, true);
      root.removeEventListener("keydown", dismissOnEscape);
    };
  }, [boardMenuOpen, exportOpen, historyOpen]);

  const isSessionFocused = Boolean(activeBoard && sessionActiveBoardId === activeBoard.id);

  return (
    <div role="toolbar" aria-label="Sketchboard tools"
      data-split={isSplit || undefined}
      className="sketchboard-toolbar relative z-30 flex h-10 flex-nowrap items-center justify-between gap-1 border-b border-line bg-panel px-2 pointer-coarse:h-12">
      <div className="flex min-w-0 items-center gap-1.5">
        {/* Board selector dropdown */}
        <div className="relative min-w-0 max-w-52" ref={boardMenu}>
          <Button variant="plain"
            type="button"
            aria-expanded={boardMenuOpen}
            onClick={() => {
              setBoardMenuOpen((o) => !o);
              setHistoryOpen(false);
              setExportOpen(false);
            }}
            className="flex h-7 max-w-full items-center gap-1.5 rounded-md px-1.5 text-xs font-medium text-ink hover:bg-hover pointer-coarse:min-h-11"
          >
            <span className="truncate">{activeBoard ? sketchboardTitle(activeBoard.title) : "Select Sketchboard"}</span>
            {activeBoard && (
              <span className="board-wide shrink-0 text-2xs tabular-nums text-ink-muted" aria-label="Board revision">
                Rev {activeBoard.revision}
              </span>
            )}
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-ink-muted" />
          </Button>

          {boardMenuOpen && (
            <div className="absolute left-0 top-full z-40 mt-1.5 w-72 rounded-menu border border-line-strong bg-panel p-1.5 shadow-xl">
              <div className="max-h-64 space-y-0.5 overflow-y-auto">
                {boards.map((b) => {
                  const current = activeBoard?.id === b.id;
                  const renaming = renamingId === b.id;
                  const confirmingDelete = confirmDeleteId === b.id;
                  return (
                    <div
                      key={b.id}
                      className={`group flex items-center gap-1.5 rounded-md px-2 py-1.5 text-xs ${
                        current ? "bg-brand-soft text-ink" : "text-ink-soft hover:bg-hover"
                      }`}
                    >
                      {renaming ? (
                        <form
                          className="flex flex-1 items-center gap-1"
                          onSubmit={(e) => {
                            e.preventDefault();
                            if (renameText.trim()) {
                              void onRenameBoard(b.id, renameText.trim());
                            }
                            setRenamingId(null);
                          }}
                        >
                          <input
                            type="text"
                            autoFocus
                            value={renameText}
                            onChange={(e) => setRenameText(e.target.value)}
                            className="min-w-0 flex-1 rounded-md border border-line bg-inset px-1.5 py-0.5 text-xs text-ink"
                          />
                          <Button variant="plain" type="submit" className="rounded-md bg-brand px-1.5 py-0.5 text-2xs text-on-brand">
                            Save
                          </Button>
                        </form>
                      ) : confirmingDelete ? (
                        <div className="flex flex-1 items-center justify-between gap-2">
                          <span className="truncate text-xs text-neg">Delete “{b.title}”?</span>
                          <div className="flex items-center gap-1">
                            <Button variant="plain"
                              type="button"
                              onClick={() => {
                                setConfirmDeleteId(null);
                                void onDeleteBoard(b.id);
                              }}
                              className="rounded-md bg-neg px-1.5 py-0.5 text-2xs font-medium text-white"
                            >
                              Delete
                            </Button>
                            <Button variant="plain"
                              type="button"
                              onClick={() => setConfirmDeleteId(null)}
                              className="rounded-md border border-line px-1.5 py-0.5 text-2xs"
                            >
                              Keep
                            </Button>
                          </div>
                        </div>
                      ) : (
                        <>
                          <Button variant="plain"
                            type="button"
                            onClick={() => {
                              setBoardMenuOpen(false);
                              onSelectBoard(b.id);
                            }}
                            className="flex min-w-0 flex-1 items-center justify-between gap-2 text-left"
                          >
                            <span className="truncate font-medium">
                              {sketchboardTitle(b.title)}
                              {b.archived_at != null && " (archived)"}
                            </span>
                            <span className="shrink-0 font-mono text-2xs text-ink-muted">
                              {b.node_count}
                            </span>
                          </Button>
                          <div className="flex shrink-0 items-center gap-0.5 opacity-60 group-hover:opacity-100">
                            <Button variant="plain"
                              type="button"
                              tooltip="Rename board" aria-label="Rename board"
                              onClick={() => {
                                setRenamingId(b.id);
                                setRenameText(b.title);
                              }}
                              className="rounded-md p-1 hover:bg-panel"
                            >
                              <Pencil className="h-3 w-3" />
                            </Button>
                            {(b.archived_at != null || boards.some((other) => other.id !== b.id && other.archived_at == null)) && <Button variant="plain"
                              type="button"
                              tooltip={b.archived_at != null ? "Restore board" : "Archive board"} aria-label={b.archived_at != null ? "Restore board" : "Archive board"}
                              onClick={() => void onArchiveBoard(b.id, b.archived_at == null)}
                              className="rounded-md p-1 hover:bg-panel"
                            >
                              {b.archived_at != null ? <ArchiveRestore className="h-3 w-3" /> : <Archive className="h-3 w-3" />}
                            </Button>}
                            {!b.is_default && (
                              <Button variant="plain"
                                type="button"
                                tooltip="Delete board" aria-label="Delete board"
                                onClick={() => setConfirmDeleteId(b.id)}
                                className="rounded-md p-1 hover:bg-neg-soft hover:text-neg"
                              >
                                <Trash2 className="h-3 w-3" />
                              </Button>
                            )}
                          </div>
                        </>
                      )}
                    </div>
                  );
                })}
              </div>

              <form
                className="mt-1.5 flex items-center gap-1 border-t border-line pt-1.5"
                onSubmit={(e) => {
                  e.preventDefault();
                  const title = creatingTitle.trim();
                  if (!title) return;
                  setCreatingTitle("");
                  setBoardMenuOpen(false);
                  void onCreateBoard(title);
                }}
              >
                <input
                  type="text"
                  placeholder="New board name…"
                  value={creatingTitle}
                  onChange={(e) => setCreatingTitle(e.target.value)}
                  className="mh-input h-7 min-w-0 flex-1"
                />
                <Button variant="plain"
                  type="submit"
                  className="mh-btn-primary h-7 px-2"
                >
                  <Plus className="h-3 w-3" /> Create
                </Button>
              </form>

              <label className="mt-1.5 flex cursor-pointer items-center gap-2 border-t border-line px-2 pt-1.5 text-xs text-ink-muted">
                <Checkbox
                  checked={includeArchived}
                  onChange={onToggleIncludeArchived}
                />
                Show archived boards
              </label>
            </div>
          )}
        </div>

        {hasActiveSession && activeBoard && activeBoard.archived_at == null && (
          <div className="board-wide shrink-0">
            <Button size="sm" icon={Pin} aria-pressed={isSessionFocused}
              onClick={() => void onFocusForSession(isSessionFocused ? null : activeBoard.id)}>
              {isSessionFocused ? "Focused" : "Focus"}
            </Button>
          </div>
        )}
        {searchQuery
          ? <Button size="sm" className="board-compact" icon={X} onClick={() => onSearchChange("")}>Clear filter</Button>
          : activeBoard && <Button size="sm" className="board-compact" onClick={onFitBoard}>Focus</Button>}
        {onRunPlan && <div className="board-wide shrink-0">
          <Tooltip text={canRunPlan ? "Preview and run selected tasks" : "Choose a group or select a task card"}>
            <Button size="sm" icon={Play} disabled={!canRunPlan} onClick={onRunPlan}>Run as plan</Button>
          </Tooltip>
        </div>}

        {/* Quick Search */}
        <div className="board-wide">
          <SearchInput
            size="sm"
            ariaLabel="Filter cards"
            placeholder="Filter cards…"
            value={searchQuery}
            onChange={onSearchChange}
            className="w-36 focus-within:w-44 transition-all"
          />
        </div>
      </div>

      <div className="board-compact">
        {canSplit && <IconButton icon={isSplit ? Maximize2 : Columns2} label={isSplit ? "Full tab, open Sketchboard" : "Split Sketchboard beside chat"} onClick={onToggleSplit} />}
        <IconButton icon={MoreHorizontal} label="More Sketchboard actions" aria-haspopup="menu"
          onClick={(event) => openMenu(contextMenuLocation(event, event.currentTarget), [
            { label: "Filter cards", icon: Search, action: () => setFilterOpen(true) },
            { label: "Undo", icon: Undo2, disabled: !canUndo, action: onUndo },
            { label: "Redo", icon: Redo2, disabled: !canRedo, action: onRedo },
            { label: "Arrange", icon: LayoutGrid, disabled: !activeBoard, action: onAutoArrange },
            { label: "History", icon: History, disabled: !activeBoard, action: () => { setMobileHistory(true); onOpenHistory(); } },
            { label: "Export Markdown", icon: Download, disabled: !activeBoard, action: () => onExportDownload("markdown") },
            { label: "Export JSON", icon: Download, disabled: !activeBoard, action: () => onExportDownload("json") },
            { label: "Copy Markdown", icon: Copy, disabled: !activeBoard, action: onCopyMarkdown },
            { label: "Quote board in chat", icon: MessageSquareQuote, disabled: !activeBoard, action: onQuote },
            { label: "Copy board link", icon: Link2, disabled: !activeBoard, action: onCopyLink },
            ...(hasActiveSession && activeBoard && activeBoard.archived_at == null ? [{
              label: isSessionFocused ? "Unpin board from session" : "Pin board to session", icon: Pin,
              action: () => void onFocusForSession(isSessionFocused ? null : activeBoard.id),
            }] : []),
            ...(onRunPlan ? [{ label: "Run as plan", icon: Play, action: onRunPlan, disabled: !canRunPlan }] : []),
          ])} />
        {isSplit && onCloseSplit && <IconButton icon={X} label="Close Sketchboard split" onClick={onCloseSplit} />}
      </div>
      {contextMenu}
      {filterOpen && <ModalDialog label="Filter cards" className="max-w-sm bg-panel p-3" onClose={() => setFilterOpen(false)}>
        <form className="flex items-center gap-2" onSubmit={event => { event.preventDefault(); setFilterOpen(false); }}>
          <SearchInput autoFocus ariaLabel="Filter cards" placeholder="Filter cards…" value={searchQuery}
            onChange={onSearchChange} className="min-w-0 flex-1" />
          <Button type="submit">Done</Button>
        </form>
      </ModalDialog>}
      {mobileHistory && activeBoard && (
        <ModalDialog label="Sketchboard history" className="max-w-lg border border-line bg-panel"
          onClose={() => setMobileHistory(false)}>
          <HistoryPopover revisions={revisions} currentRevision={activeBoard.revision} loading={revisionsLoading}
            floating={false} onRestore={onRestoreRevision} onClose={() => setMobileHistory(false)} />
        </ModalDialog>
      )}
      {/* Desktop action bar */}
      <div className="board-wide shrink-0 items-center gap-1">
        <Button variant="plain"
          type="button"
          aria-label="Undo"
          tooltip="Undo (Ctrl+Z)"
          disabled={!canUndo}
          onClick={onUndo}
          className="rounded-md p-1.5 text-ink-soft hover:bg-hover hover:text-ink disabled:opacity-35"
        >
          <Undo2 className="h-3.5 w-3.5" />
        </Button>
        <Button variant="plain"
          type="button"
          aria-label="Redo"
          tooltip="Redo (Ctrl+Shift+Z)"
          disabled={!canRedo}
          onClick={onRedo}
          className="rounded-md p-1.5 text-ink-soft hover:bg-hover hover:text-ink disabled:opacity-35"
        >
          <Redo2 className="h-3.5 w-3.5" />
        </Button>

        <Button variant="plain"
          type="button"
          tooltip="Auto-arrange cards cleanly" aria-label="Auto-arrange cards cleanly"
          disabled={!activeBoard || activeBoard.node_count === 0}
          onClick={onAutoArrange}
          className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink disabled:opacity-40"
        >
          <LayoutGrid className="h-3.5 w-3.5" />
          <span className="sketchboard-label">Arrange</span>
        </Button>

        <div className="relative" ref={historyMenu}>
          <Button variant="plain"
            type="button"
            aria-expanded={historyOpen}
            tooltip="Revision history" aria-label="Revision history"
            disabled={!activeBoard}
            onClick={() => {
              const next = !historyOpen;
              setHistoryOpen(next);
              setBoardMenuOpen(false);
              setExportOpen(false);
              if (next) onOpenHistory();
            }}
            className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink disabled:opacity-40"
          >
            <History className="h-3.5 w-3.5" />
            <span className="sketchboard-label">History</span>
          </Button>
          {historyOpen && activeBoard && (
            <HistoryPopover
              revisions={revisions}
              currentRevision={activeBoard.revision}
              loading={revisionsLoading}
              onRestore={(rev) => {
                setHistoryOpen(false);
                onRestoreRevision(rev);
              }}
              onClose={() => setHistoryOpen(false)}
            />
          )}
        </div>

        <div className="relative" ref={exportMenu}>
          <Button variant="plain"
            type="button"
            aria-expanded={exportOpen}
            tooltip="Export Sketchboard" aria-label="Export Sketchboard"
            disabled={!activeBoard}
            onClick={() => {
              setExportOpen((o) => !o);
              setHistoryOpen(false);
              setBoardMenuOpen(false);
            }}
            className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink disabled:opacity-40"
          >
            <Download className="h-3.5 w-3.5" />
            <span className="sketchboard-label">Export</span>
          </Button>
          {exportOpen && activeBoard && (
            <div className="absolute right-0 top-full z-40 mt-1.5 w-48 rounded-menu border border-line-strong bg-panel p-1 shadow-xl">
              <Button variant="plain" type="button" onClick={() => { setExportOpen(false); onCopyLink(); }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-xs text-ink-soft hover:bg-hover">
                <Link2 className="h-3.5 w-3.5" /> Copy board link
              </Button>
              <Button variant="plain" type="button" onClick={() => { setExportOpen(false); onQuote(); }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-xs text-ink-soft hover:bg-hover">
                <MessageSquareQuote className="h-3.5 w-3.5" /> Quote board in chat
              </Button>
              <Button variant="plain"
                type="button"
                onClick={() => {
                  setExportOpen(false);
                  onCopyMarkdown();
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-xs text-ink-soft hover:bg-hover hover:text-ink"
              >
                <Copy className="h-3.5 w-3.5" /> Copy Markdown
              </Button>
              <Button variant="plain"
                type="button"
                onClick={() => {
                  setExportOpen(false);
                  onExportDownload("markdown");
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-xs text-ink-soft hover:bg-hover hover:text-ink"
              >
                <Download className="h-3.5 w-3.5" /> Download .md
              </Button>
              <Button variant="plain"
                type="button"
                onClick={() => {
                  setExportOpen(false);
                  onExportDownload("json");
                }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-xs text-ink-soft hover:bg-hover hover:text-ink"
              >
                <Download className="h-3.5 w-3.5" /> Download .json
              </Button>
            </div>
          )}
        </div>

        {canSplit && (
          <Button variant="plain"
            type="button"
            tooltip={isSplit ? "Open Sketchboard as full tab" : "Dock Sketchboard beside chat"} aria-label={isSplit ? "Full tab, open Sketchboard" : "Split Sketchboard beside chat"}
            onClick={onToggleSplit}
            className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs text-ink-soft hover:bg-hover hover:text-ink"
          >
            {isSplit ? <Maximize2 className="h-3.5 w-3.5" /> : <Columns2 className="h-3.5 w-3.5" />}
            <span className="hidden lg:inline">{isSplit ? "Full tab" : "Split"}</span>
          </Button>
        )}

        {isSplit && onCloseSplit && (
          <Button variant="plain"
            type="button"
            aria-label="Close Sketchboard split"
            tooltip="Close Sketchboard pane"
            onClick={onCloseSplit}
            className="rounded-md p-1.5 text-ink-muted hover:bg-hover hover:text-ink"
          >
            <X className="h-3.5 w-3.5" />
          </Button>
        )}
      </div>
    </div>
  );
}
