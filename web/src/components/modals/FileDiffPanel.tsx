import { EditorActions } from "../common/EditorActions";
import { lazy, Suspense, useEffect, useState, type ReactNode } from "react";
import { ChevronDown, ChevronUp, Columns2, ExternalLink, Undo2 } from "lucide-react";
import { api, ApiError } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { DiffDraft } from "../../store/workspaceSlice";
import type { ChangedFile, FileDiff, ReviewRevision } from "../../types/api";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { Checkbox, Select } from "../common/FormControls";
import { confirm } from "../common/confirm";
import { discardFile, workspaceChanged } from "../common/workspaceChanges";
import { DiffViewer, parseUnifiedDiff } from "../common/DiffViewer";

const loadDiffEditor = () => import("./preview/MonacoDiffPreview");
const MonacoDiffPreview = lazy(loadDiffEditor);

export function FileDiffPanel({ sessionId, files: reviewedFiles, revision, actions, notice }: {
  sessionId: string;
  files?: ChangedFile[];
  revision?: ReviewRevision | null;
  actions: ReactNode;
  notice: ReactNode;
}) {
  // After a chat switch the tab already has its draft, but the review
  // belongs to the new selection only once its file list arrives.
  const files = reviewedFiles ?? [];
  const tab = useAppStore(state => state.workspaceTabs.find(item => item.kind === "diff" && item.sessionId === sessionId));
  const draft = tab?.kind === "diff" ? tab.draft : undefined;
  const [localPath, setLocalPath] = useState("");
  const path = tab?.kind === "diff" ? tab.path : localPath;
  const selected = files.find(file => file.path === path) ?? files[0];
  const selectedPath = draft?.diff.path ?? selected?.path;
  const update = (path: string, draft?: DiffDraft) => {
    if (!tab) { setLocalPath(path); return; }
    useAppStore.setState(state => ({ workspaceTabs: state.workspaceTabs.map(item =>
      item.kind === "diff" && item.sessionId === sessionId ? { ...item, path, draft } : item) }));
  };
  const writable = useAppStore(state => state.activeSession?.id === sessionId && state.activeSession.archived_at == null &&
    !state.activeSession.side_chat_parent_id);
  const remote = useAppStore(state => state.projects.some(p => p.id === state.activeSession?.project_id && p.kind === "ssh"));
  const fileDirty = useAppStore(state => state.workspaceTabs.some(item => item.kind === "file" &&
    item.sessionId === sessionId && item.path === selectedPath && item.dirty));
  const status = useAppStore(state => state.sessionDiffStatus);
  const [loaded, setLoaded] = useState<{ diff: FileDiff; etag?: string; warning?: string }>();
  const diff = draft?.diff ?? (loaded?.diff.path === selectedPath ? loaded?.diff : undefined);
  const [error, setError] = useState("");
  const [saveError, setSaveError] = useState("");
  const [saving, setSaving] = useState(false);
  const [stale, setStale] = useState(false);
  const [attempt, retry] = useState(0);
  const [sideBySide, setSideBySide] = useState(() => window.matchMedia?.("(min-width: 768px)").matches ?? true);
  const [ignoreWhitespace, setIgnoreWhitespace] = useState(false);
  const [direction, setDirection] = useState<{ value: "next" | "previous" } | null>(null);
  const reviewBase = revision?.base;
  const reviewHead = revision?.head;
  const dirty = !!draft;

  // Load the editor in parallel with the revision and file requests. The lazy
  // component still owns the error if the module is unavailable when rendered.
  useEffect(() => {
    if (selectedPath && !selected?.binary) void loadDiffEditor().catch(() => {});
  }, [selectedPath, selected?.binary]);

  useEffect(() => {
    if (!selectedPath || dirty || status !== "ready") return;
    const controller = new AbortController();
    let cancelled = false;
    const deadline = window.setTimeout(() => controller.abort(), 30_000);
    setError("");
    setStale(false);
    setSaveError("");
    const pinned = reviewBase && reviewHead ? { base: reviewBase, head: reviewHead } : undefined;
    void api.getFileDiff(sessionId, selectedPath, controller.signal, pinned).then(async ({ diff }) => {
      if (cancelled) return;
      if (writable && !diff.binary && !diff.truncated && diff.modified_content != null) {
        const file = await api.editableFile(sessionId, selectedPath).catch(() => null);
        if (cancelled) return;
        if (file?.writable && file.content === diff.modified_content) {
          setLoaded({ diff, etag: file.etag });
          return;
        }
        setLoaded({ diff, warning: file?.writable
          ? "The workspace file differs from this review. Refresh before editing."
          : "Could not open the live file for editing. Showing a read-only diff." });
        return;
      }
      setLoaded({ diff });
    }).catch((error: unknown) => {
      if (!cancelled) {
        setStale(error instanceof ApiError && error.status === 409);
        setError(controller.signal.aborted ? "The file diff took too long to load." : error instanceof Error ? error.message : "Could not load this change.");
      }
    }).finally(() => window.clearTimeout(deadline));
    return () => { cancelled = true; window.clearTimeout(deadline); controller.abort(); };
  }, [selectedPath, sessionId, reviewBase, reviewHead, attempt, writable, dirty, files, status]);

  const etag = draft?.etag ?? (diff ? loaded?.etag : undefined);
  const editable = !!reviewedFiles && (dirty || status === "ready") && !!tab && writable && !!etag && !fileDirty && !saving;
  const save = async () => {
    if (!editable || !draft) return;
    setSaving(true);
    setSaveError("");
    try {
      const result = await api.saveWorkspaceFile(sessionId, draft.diff.path, draft.text, draft.etag);
      const current = useAppStore.getState().workspaceTabs.find(item => item.id === tab?.id);
      if (current?.kind === "diff" && current.draft === draft) {
        setLoaded({ diff: { ...draft.diff, modified_content: draft.text }, etag: result.etag });
        update(draft.diff.path);
      }
      workspaceChanged(sessionId, { path: draft.diff.path, commit: result.commit });
    } catch (cause) {
      setSaveError(cause instanceof Error ? cause.message : "Could not save this file.");
    } finally { setSaving(false); }
  };
  const warning = saveError || (fileDirty && "Save the draft in the file tab before editing here.") ||
    (!dirty && loaded?.warning) || (diff?.truncated && "Large file. This view shows a bounded preview.");
  const options = files.map(file => ({ value: file.path, label: `${file.path}  +${file.additions} −${file.deletions}` }));
  if (draft && !files.some(file => file.path === selectedPath)) options.unshift({ value: draft.diff.path, label: draft.diff.path });
  return <div className="flex min-h-0 flex-1 flex-col" onKeyDownCapture={event => {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s") {
      event.preventDefault();
      event.stopPropagation();
      void save();
    }
  }}>
    <header aria-label="Diff controls" className="flex h-10 shrink-0 items-center gap-1 overflow-x-auto border-b border-line bg-panel px-2 text-xs pointer-coarse:h-12">
      {selectedPath && <>
        <div className="min-w-24 max-w-80 flex-1">
          <Select ariaLabel="Changed file" size="sm" value={selectedPath} options={options} disabled={dirty}
            onChange={next => { setDirection(null); update(next); }} />
        </div>
        {draft && (
          <Button variant="primary" size="sm" disabled={!editable} onClick={() => void save()}>Save</Button>
        )}
        {!diff?.binary && <>
          <IconButton size="sm" icon={Columns2} label={sideBySide ? "Inline" : "Side by side"}
            onClick={() => setSideBySide(value => !value)} />
          <IconButton size="sm" icon={ChevronUp} label="Previous change" onClick={() => setDirection({ value: "previous" })} />
          <IconButton size="sm" icon={ChevronDown} label="Next change" onClick={() => setDirection({ value: "next" })} />
        </>}
      </>}
      <EditorActions label="More diff actions" width={dirty ? 970 : 840}>
        {draft && (
          <Button size="sm" variant="ghost" disabled={saving || !reviewedFiles} onClick={async () => {
            if (await confirm({ title: "Discard unsaved changes?", body: draft.diff.path, tone: "danger", confirmLabel: "Discard draft" })) {
              setLoaded(undefined);
              update(draft.diff.path);
            }
          }}>Discard draft</Button>
        )}
        {selectedPath && !diff?.binary && (
          <label className="flex shrink-0 cursor-pointer items-center gap-1 px-1 text-ink-soft">
            <Checkbox ariaLabel="Ignore whitespace" checked={ignoreWhitespace} onChange={setIgnoreWhitespace} />
            Ignore whitespace
          </label>
        )}
        {selectedPath && <>
          {selected?.status !== "D" && <IconButton size="sm" icon={ExternalLink} label="Open file"
            onClick={() => useAppStore.getState().openFileTab(sessionId, selectedPath)} />}
          {writable && !remote && selected?.path === selectedPath && <IconButton size="sm" icon={Undo2} label="Discard file" disabled={dirty || fileDirty || status !== "ready"}
            onClick={() => void discardFile(sessionId, selected)} />}
        </>}
        {actions}
      </EditorActions>
    </header>
    {notice}
    {!reviewedFiles && <p role="status" className="px-3 py-1 text-xs text-ink-muted">Loading session changes…</p>}
    {warning && <p role="alert" className="border-b border-line px-3 py-1 text-xs text-warn">{warning}</p>}
    <section aria-label="File changes" className="flex min-h-0 min-w-0 flex-1 flex-col">
      {!dirty && (error || status === "error") ? <div className="space-y-2 p-4">
        <p role="alert" className="text-xs text-neg">{error || "Could not refresh changes."}</p>
        <Button size="sm" onClick={() => {
          if (stale || status === "error") void useAppStore.getState().refreshSessionDiff();
          else retry(previous => previous + 1);
        }}>{stale ? "Refresh review" : "Retry file diff"}</Button>
      </div> : !selectedPath ? <p className="p-4 text-xs text-ink-muted">No file changes.</p>
        : !diff ? <p role="status" className="p-4 text-xs text-ink-muted">Loading changes…</p>
        : diff.binary ? <p className="p-4 text-xs text-ink-muted">Binary file changed.</p>
        : diff.original_content == null && diff.modified_content == null
          ? <div className="overflow-auto"><DiffViewer parsedSections={parseUnifiedDiff(diff.unified_diff)} selectedFile={null} /></div>
          : <Suspense fallback={<p className="p-4 text-xs text-ink-muted">Loading editor…</p>}>
            <MonacoDiffPreview key={selectedPath} original={diff.original_content ?? ""} modified={draft?.text ?? diff.modified_content ?? ""}
              filename={selectedPath} sideBySide={sideBySide} ignoreWhitespace={ignoreWhitespace} direction={direction}
              onChange={editable && etag ? text => update(selectedPath, text === diff.modified_content ? undefined : { text, diff, etag }) : undefined} />
          </Suspense>}
    </section>
  </div>;
}
