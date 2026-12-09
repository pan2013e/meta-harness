import { Button } from "../common/Button";
import { useEffect, useRef, useState } from "react";
import { FileCode2, Search, X } from "lucide-react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { ModalDialog } from "./ModalDialog";

export function QuickOpen({ target, onClose }: { target: { kind: "session" | "project"; id: string }; onClose: () => void }) {
  const [query, setQuery] = useState("");
  const [paths, setPaths] = useState<string[]>([]);
  const [index, setIndex] = useState(0);
  const [failed, setFailed] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const controller = new AbortController();
    const timer = window.setTimeout(() => {
      const request = target.kind === "session"
        ? api.workspaceFileIndex(target.id, query.trim(), controller.signal)
        : api.projectFileIndex(target.id, query.trim(), controller.signal);
      void request.then(({ paths }) => {
        if (!controller.signal.aborted) { setPaths(paths); setIndex(0); setFailed(false); }
      }).catch(() => { if (!controller.signal.aborted) setFailed(true); });
    }, 120);
    return () => { window.clearTimeout(timer); controller.abort(); };
  }, [query, target.id, target.kind]);

  const open = (path?: string) => {
    if (!path) return;
    const store = useAppStore.getState();
    if (target.kind === "session") store.openFileTab(target.id, path);
    else store.openProjectFileTab(target.id, path);
    onClose();
  };

  return (
    <ModalDialog label="Quick open" onClose={onClose} className="max-w-xl overflow-hidden border border-line-strong bg-panel shadow-2xl">
      <div className="relative flex items-center border-b border-line bg-panel px-3">
        <Search aria-hidden="true" className="h-4 w-4 shrink-0 text-ink-muted" />
        <input
          ref={inputRef}
          autoFocus
          type="search"
          aria-label="Find workspace files"
          placeholder="Type a file name…"
          maxLength={256}
          className="min-w-0 flex-1 bg-transparent px-2.5 py-2.5 text-sm text-ink placeholder:text-ink-muted outline-none"
          value={query}
          onChange={(event) => setQuery(event.currentTarget.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") { event.preventDefault(); open(paths[index]); }
            if (paths.length && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
              event.preventDefault();
              setIndex((current) => (current + (event.key === "ArrowDown" ? 1 : paths.length - 1)) % paths.length);
            }
          }}
        />
        {query && (
          <Button variant="plain"
            type="button"
            aria-label="Clear search"
            onClick={() => { setQuery(""); inputRef.current?.focus(); }}
            className="rounded-md p-1 text-ink-muted hover:bg-hover hover:text-ink"
          >
            <X className="h-3.5 w-3.5" />
          </Button>
        )}
      </div>
      <ul className="max-h-[55vh] space-y-0.5 overflow-auto p-1.5">
        {paths.map((path, row) => (
          <li key={path}>
            <Button variant="plain"
              type="button"
              className={`flex w-full items-center gap-2 truncate rounded-md px-2.5 py-1.5 text-left font-mono text-xs transition-colors ${
                row === index ? "bg-brand-soft text-ink" : "text-ink-soft hover:bg-hover hover:text-ink"
              }`}
              tooltip={path}
              onClick={() => open(path)}
            >
              <FileCode2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-ink-muted" />
              <span className="min-w-0 flex-1 truncate">{path}</span>
            </Button>
          </li>
        ))}
        {failed && <li role="alert" className="px-3 py-4 text-center text-xs text-neg">Could not search workspace files.</li>}
        {!failed && paths.length === 0 && (
          <li className="px-3 py-6 text-center text-xs text-ink-muted">No matching workspace files.</li>
        )}
      </ul>
    </ModalDialog>
  );
}
