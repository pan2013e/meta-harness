import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, File, Folder, RefreshCw } from "lucide-react";
import { api, type WorkspaceFileEntry } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { SearchInput } from "../common/FormControls";

function gitStatusTone(status: string): string {
  const code = status.trim()[0];
  if (code === "M" || code === "R") return "text-warn";
  if (code === "A" || code === "?") return "text-pos";
  if (code === "D" || code === "U") return "text-neg";
  return "text-brand-ink";
}

export type FileTreeTarget = { kind: "session"; id: string } | { kind: "project"; id: string };

export function FileTreePane({ target, onNavigate }: { target: FileTreeTarget; onNavigate?: () => void }) {
  const [revision, setRevision] = useState(0);
  const [filter, setFilter] = useState("");
  const [paths, setPaths] = useState<string[]>([]);
  const [filterError, setFilterError] = useState(false);
  const openFile = (path: string) => {
    const store = useAppStore.getState();
    if (target.kind === "session") store.openFileTab(target.id, path);
    else store.openProjectFileTab(target.id, path);
    onNavigate?.();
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
    <div className="min-h-0 flex-1 space-y-2 overflow-auto p-3">
      <div className="flex items-center gap-1.5">
        <SearchInput
          size="sm"
          ariaLabel="Filter workspace files"
          placeholder="Filter files"
          value={filter}
          onChange={setFilter}
          className="min-w-0 flex-1"
        />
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
              >
                {path}
              </button>
            </li>
          ))}
          {filterError && <li role="alert" className="px-2 py-1 text-xs text-ink-muted">Could not filter files.</li>}
        </ul>
      ) : (
        <Directory key={revision} target={target} path="" onOpen={openFile} />
      )}
    </div>
  );
}

function Directory({ target, path, onOpen }: { target: FileTreeTarget; path: string; onOpen: (path: string) => void }) {
  const [entries, setEntries] = useState<WorkspaceFileEntry[]>();
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    const request = target.kind === "session"
      ? api.workspaceDirectory(target.id, path, controller.signal)
      : api.projectDirectory(target.id, path, controller.signal);
    void request.then(({ entries }) => {
      if (!controller.signal.aborted) setEntries(entries);
    }).catch(() => { if (!controller.signal.aborted) setFailed(true); });
    return () => controller.abort();
  }, [path, target.kind, target.id]);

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
            {open && <Directory target={target} path={entry.path} onOpen={onOpen} />}
          </li>
        );
      })}
    </ul>
  );
}
