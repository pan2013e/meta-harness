import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, File, Folder, RefreshCw } from "lucide-react";
import { api, type WorkspaceFileEntry } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";

export function FileTreePane({ sessionId, onNavigate }: { sessionId: string; onNavigate?: () => void }) {
  const [revision, setRevision] = useState(0);
  const [filter, setFilter] = useState("");
  const [paths, setPaths] = useState<string[]>([]);
  const [filterError, setFilterError] = useState(false);
  const openFile = (path: string) => { useAppStore.getState().openFileTab(sessionId, path); onNavigate?.(); };

  useEffect(() => {
    setPaths([]);
    setFilterError(false);
    if (!filter.trim()) return;
    const controller = new AbortController();
    const delay = window.setTimeout(() => {
      void api.workspaceFileIndex(sessionId, filter.trim(), controller.signal).then(({ paths }) => {
        if (!controller.signal.aborted) setPaths(paths);
      }).catch(() => { if (!controller.signal.aborted) setFilterError(true); });
    }, 180);
    return () => { window.clearTimeout(delay); controller.abort(); };
  }, [filter, revision, sessionId]);

  return <div className="min-h-0 flex-1 space-y-2 overflow-auto p-3">
    <div className="flex items-center gap-1">
      <input type="search" className="settings-input min-w-0 flex-1" aria-label="Filter workspace files"
        placeholder="Filter files" value={filter} onChange={(event) => setFilter(event.currentTarget.value)} />
      <button type="button" className="settings-button" aria-label="Refresh files"
        onClick={() => setRevision((value) => value + 1)}><RefreshCw size={14} /></button>
    </div>
    {filter.trim() ? <ul>
      {paths.map((path) => <li key={path}><button type="button" className="block w-full truncate rounded px-2 py-1 text-left text-xs hover:bg-hover"
        title={path} onClick={() => openFile(path)}>{path}</button></li>)}
      {filterError && <li role="alert" className="text-xs text-ink-muted">Could not filter files.</li>}
    </ul> : <Directory key={revision} sessionId={sessionId} path="" onOpen={openFile} />}
  </div>;
}

function Directory({ sessionId, path, onOpen }: { sessionId: string; path: string; onOpen: (path: string) => void }) {
  const [entries, setEntries] = useState<WorkspaceFileEntry[]>();
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    void api.workspaceDirectory(sessionId, path, controller.signal).then(({ entries }) => {
      if (!controller.signal.aborted) setEntries(entries);
    }).catch(() => { if (!controller.signal.aborted) setFailed(true); });
    return () => controller.abort();
  }, [path, sessionId]);

  if (!entries) return <p className="px-2 py-1 text-xs text-ink-muted" role={failed ? "alert" : "status"}>
    {failed ? "Could not open folder." : "Loading files…"}</p>;
  if (!entries.length) return <p className="px-2 py-1 text-xs text-ink-muted">Empty folder</p>;
  return <ul className={path ? "ml-3 border-l border-line pl-1" : undefined}>
    {entries.map((entry) => {
      const isFolder = entry.kind === "dir";
      const open = expanded.has(entry.path);
      return <li key={entry.path}>
        <button type="button" title={entry.path} aria-expanded={isFolder ? open : undefined}
          className="flex w-full items-center gap-1.5 rounded px-1.5 py-1 text-left text-xs hover:bg-hover"
          onClick={() => {
            if (!isFolder) { onOpen(entry.path); return; }
            setExpanded((previous) => {
              const next = new Set(previous);
              if (next.has(entry.path)) next.delete(entry.path); else next.add(entry.path);
              return next;
            });
          }}>
          {isFolder ? <>{open ? <ChevronDown size={11} /> : <ChevronRight size={11} />}<Folder className="shrink-0" size={14} /></>
            : <File className="ml-[17px] shrink-0" size={14} />}
          <span className="flex-1 truncate">{entry.name}</span>
          {entry.git_status && <span className="shrink-0 font-mono text-brand-ink"
            title="Git status" aria-label={`Git status ${entry.git_status}`}>{entry.git_status}</span>}
        </button>
        {open && <Directory sessionId={sessionId} path={entry.path} onOpen={onOpen} />}
      </li>;
    })}
  </ul>;
}
