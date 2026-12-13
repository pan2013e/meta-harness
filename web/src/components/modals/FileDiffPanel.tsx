import { Button } from "../common/Button";
import { lazy, Suspense, useEffect, useId, useMemo, useState } from "react";
import { ChevronDown, ChevronUp, Columns2, ExternalLink } from "lucide-react";
import { api, ApiError } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { ChangedFile, FileDiff, ReviewRevision } from "../../types/api";
import { Checkbox, SearchInput, Select } from "../common/FormControls";
import { DiffViewer, parseUnifiedDiff } from "../common/DiffViewer";

const MonacoDiffPreview = lazy(() => import("./preview/MonacoDiffPreview"));

export function FileDiffPanel({ sessionId, files, revision }: { sessionId: string; files: ChangedFile[]; revision?: ReviewRevision | null }) {
  const [filter, setFilter] = useState("");
  const [path, setPath] = useState(files[0]?.path ?? "");
  const [viewed, setViewed] = useState<Set<string>>(() => new Set());
  const selected = files.find((file) => file.path === path) ?? files[0];
  const visible = files.filter((file) => file.path.toLowerCase().includes(filter.trim().toLowerCase()));
  const [loadedDiff, setDiff] = useState<FileDiff | null>(null);
  const diff = loadedDiff?.path === selected?.path ? loadedDiff : null;
  const oneSided = diff && ((selected?.status === "A" && diff.original_content == null) ||
    (selected?.status === "D" && diff.modified_content == null));
  const [error, setError] = useState("");
  const [stale, setStale] = useState(false);
  const [attempt, retry] = useState(0);
  const [sideBySide, setSideBySide] = useState(() => window.matchMedia?.("(min-width: 768px)").matches ?? true);
  const [ignoreWhitespace, setIgnoreWhitespace] = useState(false);
  const [direction, setDirection] = useState<{ value: "next" | "previous" } | null>(null);
  const fileSelectId = useId();
  const ignoreWsId = useId();
  const selectedPath = selected?.path;
  const reviewBase = revision?.base;
  const reviewHead = revision?.head;

  useEffect(() => {
    if (!selectedPath) return;
    const controller = new AbortController();
    let cancelled = false;
    const deadline = window.setTimeout(() => controller.abort(), 30_000);
    setError("");
    setStale(false);
    setDiff(null);
    const pinned = reviewBase && reviewHead ? { base: reviewBase, head: reviewHead } : undefined;
    void api.getFileDiff(sessionId, selectedPath, controller.signal, pinned).then(({ diff }) => {
      if (!cancelled) setDiff(diff);
    }).catch((error: unknown) => {
      if (!cancelled) {
        setStale(error instanceof ApiError && error.status === 409);
        setError(controller.signal.aborted ? "The file diff took too long to load." : error instanceof Error ? error.message : "Could not load this change.");
      }
    }).finally(() => window.clearTimeout(deadline));
    return () => { cancelled = true; window.clearTimeout(deadline); controller.abort(); };
  }, [selectedPath, sessionId, reviewBase, reviewHead, attempt]);

  const fileOptions = useMemo(
    () => files.map((file) => ({ value: file.path, label: `${file.status} · ${file.path}` })),
    [files],
  );

  if (!files.length) return <p className="p-5 text-sm text-ink-muted">No file changes.</p>;
  return (
    <div className="flex min-h-0 flex-1 flex-col @container">
      <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-line bg-panel/80 px-3 py-1.5">
        <div className="flex min-w-0 items-center gap-1.5">
          <label htmlFor={fileSelectId} className="shrink-0 text-xs text-ink-muted">Changed file</label>
          <div className="w-56 max-w-[60vw]">
            <Select
              id={fileSelectId}
              size="sm"
              value={selected?.path ?? ""}
              options={fileOptions}
              onChange={setPath}
            />
          </div>
        </div>
        {!oneSided && <>
        <button type="button" className="settings-button h-7 px-2" onClick={() => setSideBySide((split) => !split)}>
          <Columns2 className="h-3.5 w-3.5" />
          <span>{sideBySide ? "Unified" : "Side by side"}</span>
        </button>
        <div className="flex items-center gap-1.5 text-xs text-ink-soft">
          <Checkbox id={ignoreWsId} checked={ignoreWhitespace} onChange={setIgnoreWhitespace} />
          <label htmlFor={ignoreWsId} className="cursor-pointer select-none">Ignore whitespace</label>
        </div>
        <div className="flex items-center gap-1">
          <button
            type="button"
            className="settings-button h-7 px-2"
            onClick={() => setDirection({ value: "previous" })}
            disabled={!diff || diff.binary}
          >
            <ChevronUp className="h-3.5 w-3.5" />
            <span>Previous change</span>
          </button>
          <button
            type="button"
            className="settings-button h-7 px-2"
            onClick={() => setDirection({ value: "next" })}
            disabled={!diff || diff.binary}
          >
            <ChevronDown className="h-3.5 w-3.5" />
            <span>Next change</span>
          </button>
        </div>
        </>}
        {selected && selected.status !== "D" && (
          <button
            type="button"
            className="settings-button h-7 px-2"
            onClick={() => useAppStore.getState().openFileTab(sessionId, selected.path)}
          >
            <ExternalLink className="h-3.5 w-3.5" />
            <span>Open in File Tab</span>
          </button>
        )}
      </div>
      <div className="flex min-h-0 flex-1">
        <nav aria-label="Changed files" className="hidden w-60 shrink-0 space-y-1.5 overflow-y-auto border-r border-line p-2 @min-[52rem]:block">
          <SearchInput
            size="sm"
            ariaLabel="Filter changed files"
            placeholder="Filter changed files"
            value={filter}
            onChange={setFilter}
          />
          <div className="space-y-0.5">
            {visible.map((file) => (
              <div className="flex items-center gap-1.5 rounded-md px-1" key={file.path}>
                <Checkbox
                  checked={viewed.has(file.path)}
                  ariaLabel={`Mark ${file.path} viewed`}
                  onChange={(checked) => {
                    setViewed((previous) => {
                      const next = new Set(previous);
                      if (checked) next.add(file.path); else next.delete(file.path);
                      return next;
                    });
                  }}
                />
                <Button variant="plain"
                  type="button"
                  tooltip={file.path}
                  aria-current={selected?.path === file.path}
                  className={`flex min-w-0 flex-1 items-center gap-1 rounded-md px-1.5 py-1 text-left text-xs transition-colors ${
                    selected?.path === file.path ? "bg-brand-soft font-medium text-ink" : "text-ink-soft hover:bg-hover hover:text-ink"
                  }`}
                  onClick={() => setPath(file.path)}
                >
                  <span className="font-mono text-xs text-ink-muted">{file.status}</span>
                  <span className="flex-1 truncate">{file.path}</span>
                  <span className="font-mono text-xs text-pos">+{file.additions}</span>
                  <span className="font-mono text-xs text-neg">−{file.deletions}</span>
                </Button>
              </div>
            ))}
          </div>
        </nav>
        <section aria-label="File changes" className="flex min-h-0 min-w-0 flex-1 flex-col">
          {error ? <div className="space-y-2 p-4">
            <p role="alert" className="text-xs text-neg">{error}</p>
            <Button size="sm" onClick={() => {
              if (stale) void useAppStore.getState().refreshSessionDiff().finally(() => retry(previous => previous + 1));
              else retry(previous => previous + 1);
            }}>{stale ? "Refresh review" : "Retry file diff"}</Button>
          </div> : !diff ? <p role="status" className="p-4 text-xs text-ink-muted">Loading changes…</p>
            : diff.binary ? <p className="p-4 text-xs text-ink-muted">Binary file changed.</p> : <>
              {diff.truncated && <p className="border-b border-line px-3 py-1 text-xs text-warn">Large file. This view shows a bounded preview.</p>}
              {oneSided
                ? <div className="min-h-0 flex-1 overflow-auto"><DiffViewer parsedSections={parseUnifiedDiff(diff.unified_diff)} selectedFile={null} /></div>
                : diff.original_content == null && diff.modified_content == null
                ? <pre className="overflow-auto whitespace-pre-wrap p-4 text-xs">{diff.unified_diff}</pre>
                : <Suspense fallback={<p className="p-4 text-xs text-ink-muted">Loading editor…</p>}>
                  <MonacoDiffPreview original={diff.original_content ?? ""} modified={diff.modified_content ?? ""} filename={selected?.path ?? ""}
                    sideBySide={sideBySide} ignoreWhitespace={ignoreWhitespace} direction={direction} />
                </Suspense>}
            </>}
        </section>
      </div>
    </div>
  );
}
