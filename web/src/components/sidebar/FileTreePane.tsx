import { Tooltip } from "../common/Tooltip";
import { useEffect, useMemo, useState, type MouseEvent, type ReactNode, type RefObject } from "react";
import { ChevronDown, ChevronRight, Copy, Download, File, FilePlus2, Folder, FolderPlus, MoreHorizontal, Pencil, RefreshCw, Trash2 } from "lucide-react";
import { api, projectFileUrl, sessionFileUrl, type WorkspaceFileEntry, type WorkspaceTreeOperation } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { SearchInput } from "../common/FormControls";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { useLongPress } from "../common/useLongPress";
import { contextMenuLocation, useContextMenu, type MenuLocation } from "../common/ContextMenu";
import { ModalDialog } from "../modals/ModalDialog";
import { copyPlainText } from "../../desktop";
import { reportInAppError } from "../../inAppNotifications";

function gitStatusTone(status: string): string {
  const code = status.trim()[0];
  if (code === "M" || code === "R") return "text-warn";
  if (code === "A" || code === "U") return "text-pos";
  if (code === "D") return "text-neg";
  return "text-brand-ink";
}

export type FileTreeTarget = { kind: "session"; id: string } | { kind: "project"; id: string };

type FileAction = { operation: WorkspaceTreeOperation["operation"]; path: string; directory: boolean };

export function FileTreePane({ target, onNavigate, filterRef, writable }: {
  target: FileTreeTarget;
  onNavigate?: () => void;
  filterRef?: RefObject<HTMLInputElement | null>;
  writable?: boolean;
}) {
  const [revision, setRevision] = useState(0);
  const changes = useAppStore(state => target.kind === "session" ? state.sessionDiff?.files : undefined);
  const statuses = useMemo(() => new Map(changes?.map(file => [file.path, file.status])), [changes]);
  useEffect(() => {
    if (target.kind !== "session") return;
    const reload = () => setRevision(value => value + 1);
    const refresh = () => {
      const { sessionDiffSummary: summary, sessionDiff, refreshSessionDiff } = useAppStore.getState();
      // Also refresh when the last change goes away, so its status marker clears.
      if (summary && (summary.diff_stat.files_changed || sessionDiff?.files?.length)) void refreshSessionDiff(false, summary.commit);
      else reload();
    };
    const state = useAppStore.getState();
    const session = state.activeSession;
    // A full review also supplies the header totals. On first open, fetch
    // the markers alongside the tree instead of waiting for both reads.
    if (!state.sessionDiffSummary && session?.id === target.id &&
        session.isolation_mode === "worktree_per_member" && !session.side_chat_parent_id) {
      if (state.sessionDiffStatus !== "loading") void state.refreshSessionDiff();
    } else {
      refresh();
    }
    // A branch event replaces only the summary. Its totals can match the previous
    // ones, for example after a rename. A full refresh also replaces the diff.
    return useAppStore.subscribe((state, previous) => {
      if (state.sessionDiffSummary !== previous.sessionDiffSummary && state.sessionDiff === previous.sessionDiff) refresh();
      else if (previous.sessionDiffStatus === "loading" && state.sessionDiffStatus !== "loading") reload();
    });
  }, [target.kind, target.id]);
  const [filter, setFilter] = useState("");
  const [paths, setPaths] = useState<string[]>([]);
  const [filterError, setFilterError] = useState(false);
  const { openMenu, contextMenu } = useContextMenu("Workspace files");
  const [action, setAction] = useState<FileAction | null>(null);
  const [name, setName] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const openFile = (path: string) => {
    const store = useAppStore.getState();
    if (target.kind === "session") store.openFileTab(target.id, path);
    else store.openProjectFileTab(target.id, path);
    onNavigate?.();
  };

  const baseName = (path: string) => path.split("/").at(-1) ?? "";
  const startAction: StartAction = (operation, path, directory) => {
    setName(operation === "rename" ? baseName(path) : "");
    setError("");
    setAction({ operation, path, directory });
  };
  const showMenu = (event: MouseEvent<HTMLElement>, path: string, directory: boolean) => {
    event.preventDefault();
    event.stopPropagation();
    showMenuAt(contextMenuLocation(event, event.currentTarget), path, directory);
  };
  const showMenuAt = (location: MenuLocation, path: string, directory: boolean) => {
    if (!path && !writable) return;
    const parent = directory ? path : path.slice(0, Math.max(0, path.lastIndexOf("/")));
    const url = target.kind === "session" ? sessionFileUrl(target.id, path) : projectFileUrl(target.id, path);
    openMenu(location, [
      ...(path && !directory ? [
        { label: "Open", icon: File, action: () => openFile(path) },
        { label: "Download", icon: Download, href: url, download: baseName(path) },
      ] : []),
      ...(path ? [{ label: "Copy relative path", icon: Copy, action: () => void copyPlainText(path).catch(reportInAppError) }] : []),
      ...(writable ? [
        ...(directory ? [
          { label: "New file", icon: FilePlus2, action: () => startAction("new_file", parent, directory) },
          { label: "New folder", icon: FolderPlus, action: () => startAction("new_folder", parent, directory) },
        ] : []),
        ...(path ? [
          { label: "Rename", icon: Pencil, action: () => startAction("rename", path, directory) },
          { label: "Delete", icon: Trash2, tone: "danger" as const, action: () => startAction("delete", path, directory) },
        ] : []),
      ] : []),
    ]);
  };

  const mutate = async () => {
    if (!action || !writable || busy || target.kind !== "session") return;
    const { operation, path, directory } = action;
    const creating = operation === "new_file" || operation === "new_folder";
    const clean = name.trim();
    if (operation !== "delete" && (!clean || clean.includes("/") || clean.includes("\\") ||
        clean === "." || clean === "..")) {
      setError("Enter a single file or folder name.");
      return;
    }
    const affectedTabs = () => useAppStore.getState().workspaceTabs.filter((tab) =>
      (tab.kind === "file" || tab.kind === "diff") && tab.sessionId === target.id && tab.path &&
      (tab.path === path || (directory && tab.path.startsWith(path + "/"))));
    if (!creating && affectedTabs().some((tab) => tab.kind === "file" ? tab.dirty : tab.kind === "diff" && tab.draft)) {
      setError("Save or discard changes in affected file tabs first.");
      return;
    }
    const entry = creating ? [path, clean].filter(Boolean).join("/") : path;
    const payload: WorkspaceTreeOperation = operation === "rename" ? { operation, name: clean }
      : operation === "delete" ? { operation, directory } : { operation };
    setBusy(true);
    setError("");
    try {
      const result = await api.mutateWorkspaceTree(target.id, { path: entry, ...payload });
      if (!creating && result.renamed_path !== path) {
        const tabs = affectedTabs();
        for (const tab of tabs) if (tab.kind === "file") void useAppStore.getState().closeTab(tab.id);
        if (!directory && tabs.length && result.renamed_path) openFile(result.renamed_path);
      }
      setAction(null);
      setRevision((value) => value + 1);
      if (useAppStore.getState().activeSession?.id === target.id) {
        void useAppStore.getState().refreshSessionDiff();
        if (operation === "new_file") openFile(entry);
      }
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : "The file operation failed.");
    } finally { setBusy(false); }
  };

  useEffect(() => {
    setPaths([]);
    setFilterError(false);
    if (!filter.trim()) return;
    const controller = new AbortController();
    const delay = window.setTimeout(() => {
      const request = target.kind === "session"
        ? api.workspaceFileIndex(target.id, filter.trim(), controller.signal)
        : api.projectFileIndex(target.id, filter.trim(), controller.signal);
      void request.then(({ paths }) => {
        if (!controller.signal.aborted) setPaths(paths);
      }).catch(() => { if (!controller.signal.aborted) setFilterError(true); });
    }, 180);
    return () => { window.clearTimeout(delay); controller.abort(); };
  }, [filter, revision, target.kind, target.id]);

  return (
    <div className="min-h-0 flex-1 space-y-2 overflow-auto p-3"
      onContextMenu={(event) => {
        if (event.target instanceof Element && event.target.closest("input,button,[role=menuitem]")) return;
        showMenu(event, "", true);
      }}>
      <div className="flex flex-wrap items-center gap-2">
        <SearchInput size="sm" inputRef={filterRef} ariaLabel="Filter workspace files"
          placeholder="Filter files" value={filter} onChange={setFilter}
          className="min-w-40 flex-1 max-[359px]:basis-full" />
        <div className="ml-auto flex items-center gap-2">
          {writable && <IconButton size="sm" icon={FilePlus2} label="New file or folder" aria-haspopup="menu"
            onClick={(event) => showMenu(event, "", true)} />}
          <IconButton size="sm" icon={RefreshCw} label="Refresh files" onClick={() => setRevision((value) => value + 1)} />
        </div>
      </div>
      {filter.trim() ? (
        <ul className="space-y-0.5">
          {paths.map((path) => (
            <li key={path}>
              <FileRow startAction={writable ? startAction : undefined} path={path} onOpen={() => openFile(path)} onMenu={(location) => showMenuAt(location, path, false)}>
                <span className="truncate">{path}</span>
              </FileRow>
            </li>
          ))}
          {filterError && <li role="alert" className="px-2 py-1 text-xs text-ink-muted">Could not filter files.</li>}
        </ul>
      ) : (
        <Directory statuses={statuses} startAction={writable ? startAction : undefined} revision={revision} target={target} path="" onOpen={openFile} onMenu={showMenuAt} onNavigate={onNavigate} />
      )}
      {contextMenu}
      {action && <ModalDialog label={action.operation === "delete" ? "Delete workspace entry" : "Name workspace entry"}
        className="max-w-sm border border-line bg-panel" onClose={() => setAction(null)}>
        <form className="space-y-3 p-4" onSubmit={(event) => { event.preventDefault(); void mutate(); }}>
          {action.operation === "delete" ? (
            <p className="break-words text-sm">Delete {action.directory ? "the empty folder" : "the file"} “{action.path}”?</p>
          ) : (
            <label className="block space-y-1 text-sm">
              <span>{action.operation === "rename" ? "New name" : action.operation === "new_folder" ? "Folder name" : "File name"}</span>
              <input autoFocus value={name} onChange={(event) => setName(event.target.value)} disabled={busy}
                className="w-full rounded-md border border-line bg-inset px-2 py-1.5" />
            </label>
          )}
          {error && <p role="alert" className="text-sm text-neg">{error}</p>}
          <div className="dialog-actions flex justify-end gap-2">
            <button type="button" className="settings-button px-3" disabled={busy} onClick={() => setAction(null)}>Cancel</button>
            <button type="submit" className="mh-btn-primary px-3" disabled={busy}>
              {busy ? "Working…" : action.operation === "delete" ? "Delete" : action.operation === "rename" ? "Rename" : "Create"}
            </button>
          </div>
        </form>
      </ModalDialog>}
    </div>
  );
}

type StartAction = (operation: FileAction["operation"], path: string, directory: boolean) => void;

function FileRow({ path, expanded, onOpen, onMenu, children, startAction }: {
  startAction?: StartAction;
  path: string;
  expanded?: boolean;
  onOpen: () => void;
  onMenu: (location: MenuLocation) => void;
  children: ReactNode;
}) {
  const press = useLongPress(onMenu);
  const handleMenu = (event: MouseEvent<HTMLElement>) => {
    event.preventDefault();
    event.stopPropagation();
    onMenu(contextMenuLocation(event, event.currentTarget));
  };
  return (
    <div className="group/file flex h-7 min-w-0 items-center gap-1 pointer-coarse:h-11">
      <Button {...press} variant="ghost" size="sm" onClick={onOpen} onContextMenu={handleMenu}
        tooltip={path} aria-expanded={expanded}
        className="touch-context-row min-w-0 flex-1 justify-start gap-1 px-1.5 text-left">
        {children}
      </Button>
      {startAction && <div className="hidden items-center pointer-fine:group-hover/file:flex pointer-fine:group-focus-within/file:flex">
        {expanded !== undefined && <>
          <IconButton size="sm" icon={FilePlus2} label={`New file in ${path}`} onClick={() => startAction("new_file", path, true)} />
          <IconButton size="sm" icon={FolderPlus} label={`New folder in ${path}`} onClick={() => startAction("new_folder", path, true)} />
        </>}
        <IconButton size="sm" icon={Pencil} label={`Rename ${path}`} onClick={() => startAction("rename", path, expanded !== undefined)} />
        <IconButton size="sm" icon={Trash2} label={`Delete ${path}`} onClick={() => startAction("delete", path, expanded !== undefined)} />
      </div>}
      <span className="pointer-fine:hidden">
        <IconButton size="sm" icon={MoreHorizontal} label={`File options for ${path}`}
          aria-haspopup="menu" onClick={handleMenu} />
      </span>
    </div>
  );
}

function Directory({ target, path, revision, onOpen, onMenu, startAction, statuses, onNavigate }: {
  onNavigate?: () => void;
  statuses: ReadonlyMap<string, string>;
  startAction?: StartAction;
  target: FileTreeTarget;
  path: string;
  revision: number;
  onOpen: (path: string) => void;
  onMenu: (location: MenuLocation, path: string, directory: boolean) => void;
}) {
  const [entries, setEntries] = useState<WorkspaceFileEntry[]>();
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    const request = target.kind === "session"
      ? api.workspaceDirectory(target.id, path, controller.signal)
      : api.projectDirectory(target.id, path, controller.signal);
    void request.then(({ entries }) => {
      if (!controller.signal.aborted) { setFailed(false); setEntries(entries); }
    }).catch(() => { if (!controller.signal.aborted) setFailed(true); });
    return () => controller.abort();
  }, [path, revision, target.kind, target.id]);

  if (!entries) {
    return (
      <p className="px-2 py-1 text-xs text-ink-muted" role={failed ? "alert" : "status"}>
        {failed ? "Could not open folder." : "Loading files…"}
      </p>
    );
  }
  const prefix = path ? path + "/" : "";
  const deleted = [...statuses].filter(([name, code]) => code === "D" && name.startsWith(prefix) &&
    !name.slice(prefix.length).includes("/") && !entries.some(entry => entry.path === name));
  if (!entries.length && !deleted.length) return <p className="px-2 py-1 text-xs text-ink-muted">Empty folder</p>;
  return (
    <ul className={path ? "ml-2.5 space-y-0.5 border-l border-line pl-1.5" : "space-y-0.5"}>
      {entries.map((entry) => {
        const isFolder = entry.kind === "dir";
        const open = expanded.has(entry.path);
        const status = entry.git_status === "?" ? "U" : entry.git_status ?? statuses.get(entry.path);
        return (
          <li key={entry.path}>
            <FileRow startAction={startAction} path={entry.path} expanded={isFolder ? open : undefined}
              onMenu={(location) => onMenu(location, entry.path, isFolder)}
              onOpen={() => {
                if (!isFolder) { onOpen(entry.path); return; }
                setExpanded((previous) => {
                  const next = new Set(previous);
                  if (next.has(entry.path)) next.delete(entry.path); else next.add(entry.path);
                  return next;
                });
              }}
            >
              {isFolder ? (
                <>
                  {open ? <ChevronDown size={11} className="shrink-0 text-ink-muted" /> : <ChevronRight size={11} className="shrink-0 text-ink-muted" />}
                  <Folder className="shrink-0 text-ink-muted" size={14} />
                </>
              ) : (
                <File className="ml-[17px] shrink-0 text-ink-muted/80" size={14} />
              )}
              <span className="flex-1 truncate">{entry.name}</span>
              {status && (
                <Tooltip asChild text="Git status"><span
                  className={`shrink-0 rounded-sm px-1 font-mono text-2xs font-medium ${gitStatusTone(status)}`}

                  aria-label={`Git status ${status}`}
                >
                  {status}
                </span></Tooltip>
              )}
            </FileRow>
            {open && <Directory statuses={statuses} startAction={startAction} target={target} path={entry.path} revision={revision} onOpen={onOpen} onMenu={onMenu} onNavigate={onNavigate} />}
          </li>
        );
      })}
      {deleted.map(([name]) => <li key={name}>
        <Button size="sm" variant="ghost" className="w-full justify-start px-1.5 text-neg" tooltip={name}
          onClick={() => { useAppStore.getState().setDiffModalOpen(true, name); onNavigate?.(); }}>
          <File className="ml-4 shrink-0" size={14} />
          <span className="flex-1 truncate text-left line-through">{name.slice(prefix.length)}</span>
          <span className="font-mono text-2xs">D</span>
        </Button>
      </li>)}
    </ul>
  );
}
