import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { ModalDialog } from "./ModalDialog";

export function QuickOpen({ sessionId, onClose }: { sessionId: string; onClose: () => void }) {
  const [query, setQuery] = useState("");
  const [paths, setPaths] = useState<string[]>([]);
  const [index, setIndex] = useState(0);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    const timer = window.setTimeout(() => {
      void api.workspaceFileIndex(sessionId, query.trim(), controller.signal).then(({ paths }) => {
        if (!controller.signal.aborted) { setPaths(paths); setIndex(0); setFailed(false); }
      }).catch(() => { if (!controller.signal.aborted) setFailed(true); });
    }, 120);
    return () => { window.clearTimeout(timer); controller.abort(); };
  }, [query, sessionId]);
  const open = (path?: string) => {
    if (!path) return;
    useAppStore.getState().openFileTab(sessionId, path);
    onClose();
  };
  return <ModalDialog label="Quick Open" onClose={onClose} className="max-w-xl rounded-xl border border-line bg-panel shadow-xl">
    <input autoFocus type="search" aria-label="Find workspace files" placeholder="Type a file name" maxLength={256}
      className="w-full border-b border-line bg-panel px-4 py-3 text-sm outline-none" value={query}
      onChange={(event) => setQuery(event.currentTarget.value)} onKeyDown={(event) => {
        if (event.key === "Enter") { event.preventDefault(); open(paths[index]); }
        if (paths.length && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
          event.preventDefault();
          setIndex((current) => (current + (event.key === "ArrowDown" ? 1 : paths.length - 1)) % paths.length);
        }
      }} />
    <ul className="max-h-[55vh] overflow-auto p-2">
      {paths.map((path, row) => <li key={path}>
        <button type="button" className={`w-full truncate rounded px-2 py-1 text-left font-mono text-xs ${row === index ? "bg-brand-soft" : "hover:bg-hover"}`}
          title={path} onClick={() => open(path)}>{path}</button>
      </li>)}
      {failed && <li role="alert" className="p-2 text-xs text-ink-muted">Could not search workspace files.</li>}
    </ul>
  </ModalDialog>;
}
