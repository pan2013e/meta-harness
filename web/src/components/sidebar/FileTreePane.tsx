import { useEffect, useState, type MouseEvent, type RefObject } from "react";
import { ChevronDown, ChevronRight, Copy, Download, File, FilePlus2, Folder, FolderPlus, Loader2, Pencil, RefreshCw, Trash2, Upload } from "lucide-react";
import { api, projectFileUrl, sessionFileUrl, type WorkspaceFileEntry, type WorkspaceTreeOperation } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { SearchInput } from "../common/FormControls";
import { contextMenuLocation, useContextMenu } from "../common/ContextMenu";
import { ModalDialog } from "../modals/ModalDialog";
import { copyPlainText } from "../../desktop";
import { reportInAppError } from "../../inAppNotifications";

function gitStatusTone(status: string): string {
  const code = status.trim()[0];
  if (code === "M" || code === "R") return "text-warn";
  if (code === "A" || code === "?") return "text-pos";
  if (code === "D" || code === "U") return "text-neg";
  return "text-brand-ink";
}

export type FileTreeTarget = { kind: "session"; id: string } | { kind: "project"; id: string };

type FileAction = { operation: WorkspaceTreeOperation["operation"]; path: string; directory: boolean };

export function FileTreePane({ target, onNavigate, filterRef, pull, push, writable }: {
  target: FileTreeTarget;
  onNavigate?: () => void;
  filterRef?: RefObject<HTMLInputElement | null>;
  writable?: boolean;
  pull?: { pending: boolean; run: () => Promise<boolean> };
  push?: { pending: boolean; run: () => Promise<void> };
}) {
  const [revision, setRevision] = useState(0);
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
  const startAction = (operation: FileAction["operation"], path: string, directory: boolean) => {
    setName(operation === "rename" ? baseName(path) : "");
    setError("");
    setAction({ operation, path, directory });
  };
  const showMenu = (event: MouseEvent<HTMLElement>, path: string, directory: boolean) => {
    if (!path && !writable) return;
    event.preventDefault();
    event.stopPropagation();
    const parent = directory ? path : path.slice(0, Math.max(0, path.lastIndexOf("/")));
    const url = target.kind === "session" ? sessionFileUrl(target.id, path) : projectFileUrl(target.id, path);
    openMenu(contextMenuLocation(event, event.currentTarget), [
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
      tab.kind === "file" && tab.sessionId === target.id &&
      (tab.path === path || (directory && tab.path.startsWith(path + "/"))));
    if (!creating && affectedTabs().some((tab) => tab.kind === "file" && tab.dirty)) {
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
        for (const tab of tabs) useAppStore.getState().closeTab(tab.id);
        if (!directory && tabs.length && result.renamed_path) openFile(result.renamed_path);
      }
      setAction(null);
      setRevision((value) => value + 1);
      if (useAppStore.getState().activeSession?.id === target.id) {
        void useAppStore.getState().refreshSessionDiff(true);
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
      <div className="flex items-center gap-1.5">
        <SearchInput
          size="sm"
          inputRef={filterRef}
          ariaLabel="Filter workspace files"
          placeholder="Filter files"
          value={filter}
          onChange={setFilter}
          className="min-w-0 flex-1"
        />
        {writable && <button type="button" className="settings-button h-7 w-7 shrink-0 px-0"
          title="New file or folder" aria-label="New file or folder" aria-haspopup="menu"
          onClick={(event) => showMenu(event, "", true)}>
          <FilePlus2 size={13} />
        </button>}
        {pull && <button type="button" className="settings-button h-7 w-7 shrink-0 px-0"
          title="Pull from upstream" aria-label="Pull from upstream" disabled={pull.pending}
          aria-busy={pull.pending || undefined}
          onClick={() => void pull.run().then((changed) => { if (changed) setRevision((value) => value + 1); })}>
          {pull.pending ? <Loader2 size={13} className="motion-safe:animate-spin" /> : <Download size={13} />}
        </button>}
        {push && <button type="button" className="settings-button h-7 w-7 shrink-0 px-0"
          title="Push to upstream" aria-label="Push to upstream" disabled={push.pending}
          aria-busy={push.pending || undefined}
          onClick={() => void push.run()}>
          {push.pending ? <Loader2 size={13} className="motion-safe:animate-spin" /> : <Upload size={13} />}
        </button>}
        <button
          type="button"
          className="settings-button h-7 w-7 shrink-0 px-0"
          aria-label="Refresh files"
          title="Refresh files"
          onClick={() => setRevision((value) => value + 1)}
        >
          <RefreshCw size={13} />
        </button>
      </div>
      {filter.trim() ? (
        <ul className="space-y-0.5">
          {paths.map((path) => (
            <li key={path}>
              <button
                type="button"
                className="block w-full truncate rounded-md px-2 py-1 text-left font-mono text-[11.5px] text-ink-soft transition-colors hover:bg-hover hover:text-ink"
                title={path}
                onClick={() => openFile(path)}
                onContextMenu={(event) => showMenu(event, path, false)}
              >
                {path}
              </button>
            </li>
          ))}
          {filterError && <li role="alert" className="px-2 py-1 text-xs text-ink-muted">Could not filter files.</li>}
        </ul>
      ) : (
        <Directory revision={revision} target={target} path="" onOpen={openFile} onMenu={showMenu} />
      )}
      {contextMenu}
      {action && <ModalDialog label={action.operation === "delete" ? "Delete workspace entry" : "Name workspace entry"}
        className="max-w-sm rounded-xl border border-line bg-panel" onClose={() => setAction(null)}>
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
          <div className="flex justify-end gap-2">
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

function Directory({ target, path, revision, onOpen, onMenu }: {
  target: FileTreeTarget;
  path: string;
  revision: number;
  onOpen: (path: string) => void;
  onMenu: (event: MouseEvent<HTMLElement>, path: string, directory: boolean) => void;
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
  if (!entries.length) return <p className="px-2 py-1 text-xs text-ink-muted">Empty folder</p>;
  return (
    <ul className={path ? "ml-2.5 space-y-0.5 border-l border-line pl-1.5" : "space-y-0.5"}>
      {entries.map((entry) => {
        const isFolder = entry.kind === "dir";
        const open = expanded.has(entry.path);
        return (
          <li key={entry.path}>
            <button
              type="button"
              onContextMenu={(event) => onMenu(event, entry.path, isFolder)}
              title={entry.path}
              aria-expanded={isFolder ? open : undefined}
              className="flex w-full items-center gap-1.5 rounded-md px-1.5 py-1 text-left text-xs text-ink-soft transition-colors hover:bg-hover hover:text-ink"
              onClick={() => {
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
              {entry.git_status && (
                <span
                  className={`shrink-0 rounded px-1 font-mono text-[10px] font-medium ${gitStatusTone(entry.git_status)}`}
                  title="Git status"
                  aria-label={`Git status ${entry.git_status}`}
                >
                  {entry.git_status}
                </span>
              )}
            </button>
            {open && <Directory target={target} path={entry.path} revision={revision} onOpen={onOpen} onMenu={onMenu} />}
          </li>
        );
      })}
    </ul>
  );
}
