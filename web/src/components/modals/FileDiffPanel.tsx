import { lazy, Suspense, useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { ChangedFile, FileDiff } from "../../types/api";
import { CODE_LANGUAGES } from "./FilePreviewModal";

const MonacoDiffPreview = lazy(() => import("./preview/MonacoDiffPreview"));

export function FileDiffPanel({ sessionId, files }: { sessionId: string; files: ChangedFile[] }) {
  const [filter, setFilter] = useState("");
  const [path, setPath] = useState(files[0]?.path ?? "");
  const [viewed, setViewed] = useState<Set<string>>(() => new Set());
  const selected = files.find((file) => file.path === path) ?? files[0];
  const visible = files.filter((file) => file.path.toLowerCase().includes(filter.trim().toLowerCase()));
  const [loadedDiff, setDiff] = useState<FileDiff | null>(null);
  const diff = loadedDiff?.path === selected?.path ? loadedDiff : null;
  const [error, setError] = useState("");
  const [sideBySide, setSideBySide] = useState(() => window.matchMedia?.("(min-width: 768px)").matches ?? true);
  const [ignoreWhitespace, setIgnoreWhitespace] = useState(false);
  const [direction, setDirection] = useState<{ value: "next" | "previous" } | null>(null);

  useEffect(() => {
    if (!selected) return;
    const controller = new AbortController();
    setError("");
    void api.getFileDiff(sessionId, selected.path, controller.signal).then(({ diff }) => {
      if (!controller.signal.aborted) setDiff(diff);
    }).catch((error: unknown) => {
      if (!controller.signal.aborted) setError(error instanceof Error ? error.message : "Could not load this change.");
    });
    return () => controller.abort();
  }, [selected, sessionId]);

  if (!files.length) return <p className="p-5 text-sm text-ink-muted">No file changes.</p>;
  const language = CODE_LANGUAGES[selected?.path.split(".").at(-1)?.toLowerCase() ?? ""] ?? "plaintext";
  return <div className="flex min-h-0 flex-1 flex-col @container">
    <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-line px-3 py-2">
      <label className="text-xs text-ink-muted">Changed file{" "}
        <select className="settings-input max-w-52" value={selected?.path} onChange={(event) => setPath(event.currentTarget.value)}>
          {files.map((file) => <option key={file.path} value={file.path}>{file.status} · {file.path}</option>)}
        </select>
      </label>
      <button type="button" className="settings-button" onClick={() => setSideBySide((split) => !split)}>
        {sideBySide ? "Unified" : "Side by side"}
      </button>
      <label className="flex items-center gap-1 text-xs"><input type="checkbox" checked={ignoreWhitespace}
        onChange={(event) => setIgnoreWhitespace(event.currentTarget.checked)} /> Ignore whitespace</label>
      <button type="button" className="settings-button" onClick={() => setDirection({ value: "previous" })} disabled={!diff || diff.binary}>Previous change</button>
      <button type="button" className="settings-button" onClick={() => setDirection({ value: "next" })} disabled={!diff || diff.binary}>Next change</button>
      {selected && selected.status !== "D" && <button type="button" className="settings-button"
        onClick={() => useAppStore.getState().openFileTab(sessionId, selected.path)}>Open in File Tab</button>}
    </div>
    <div className="flex min-h-0 flex-1">
      <nav aria-label="Changed files" className="hidden w-60 shrink-0 space-y-1 overflow-y-auto border-r border-line p-2 @min-[52rem]:block">
        <input type="search" aria-label="Filter changed files" placeholder="Filter changed files" value={filter}
          onChange={(event) => setFilter(event.currentTarget.value)} className="settings-input w-full" />
        {visible.map((file) => <div className="flex items-center gap-1" key={file.path}>
          <input type="checkbox" checked={viewed.has(file.path)} aria-label={`Mark ${file.path} viewed`}
            onChange={(event) => {
              const checked = event.currentTarget.checked;
              setViewed((previous) => {
                const next = new Set(previous);
                if (checked) next.add(file.path); else next.delete(file.path);
                return next;
              });
            }} />
          <button type="button" title={file.path} aria-current={selected?.path === file.path}
            className={`flex min-w-0 flex-1 items-center gap-1 rounded p-1 text-left text-xs ${selected?.path === file.path ? "bg-brand-soft" : "hover:bg-hover"}`}
            onClick={() => setPath(file.path)}><span className="text-ink-muted">{file.status}</span><span className="flex-1 truncate">{file.path}</span>
            <span className="text-pos">+{file.additions}</span><span className="text-neg">−{file.deletions}</span></button>
        </div>)}
      </nav>
      <section aria-label="File changes" className="flex min-h-0 min-w-0 flex-1 flex-col">
        {error ? <p role="alert" className="p-4 text-xs text-neg">{error}</p> : !diff ? <p role="status" className="p-4 text-xs text-ink-muted">Loading changes…</p>
          : diff.binary ? <p className="p-4 text-xs text-ink-muted">Binary file changed.</p> : <>
            {diff.truncated && <p className="border-b border-line px-3 py-1 text-xs text-warn">Large file. This view shows a bounded preview.</p>}
            {diff.original_content == null && diff.modified_content == null
              ? <pre className="overflow-auto whitespace-pre-wrap p-4 text-xs">{diff.unified_diff}</pre>
              : <Suspense fallback={<p className="p-4 text-xs text-ink-muted">Loading editor…</p>}>
                <MonacoDiffPreview original={diff.original_content ?? ""} modified={diff.modified_content ?? ""} language={language}
                  sideBySide={sideBySide} ignoreWhitespace={ignoreWhitespace} direction={direction} />
              </Suspense>}
          </>}
      </section>
    </div>
  </div>;
}
