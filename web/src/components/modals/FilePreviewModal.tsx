import { EditorActions } from "../common/EditorActions";
import { discardFile, workspaceChanged } from "../common/workspaceChanges";
import { IconButton } from "../common/IconButton";
import { Tooltip } from "../common/Tooltip";
import { Button } from "../common/Button";
import { confirm } from "../common/confirm";
import { DownloadLink } from "../common/FileDownload";
import { ModalDialog } from "./ModalDialog";
import { Suspense, lazy, useCallback, useEffect, useRef, useState } from "react";
import { Check, Copy, Download, Files, RefreshCw, Undo2, X } from "lucide-react";
import { api, ApiError, projectFileUrl, sessionFileUrl, sessionPreviewUrl } from "../../api/client";
import { useAppStore, type FileLocation } from "../../store/useAppStore";
import { copyPlainText } from "../../desktop";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";

const CodePreview = lazy(() => import("./preview/CodePreview"));
const PdfPreview = lazy(() => import("./preview/PdfPreview"));
const MarkdownPreview = lazy(() => import("../common/MarkdownBlock").then(({ MarkdownBlock }) => ({ default: MarkdownBlock })));

type Preview =
  | { type: "loading" }
  | { type: "html"; src: string }
  | { type: "image"; url: string }
  | { type: "pdf"; file: Blob }
  | { type: "code"; value: string }
  | { type: "unavailable" };

export function FilePreview({ sessionId, projectId, path, location, onClose }: {
  sessionId?: string | null;
  projectId?: string | null;
  path: string;
  location?: FileLocation;
  onClose?: () => void;
}) {
  const [preview, setPreview] = useState<Preview>({ type: "loading" });
  const [refresh, setRefresh] = useState(0);
  const [rendered, setRendered] = useState<boolean>();
  const [editing, setEditing] = useState<{ initialContent: string; savedContent: string; etag: string; documentVersion: number } | null>(null);
  const [draft, setDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [autoSaved, setAutoSaved] = useState(false);
  const [saveError, setSaveError] = useState("");
  const [conflictingEtag, setConflictingEtag] = useState<string>();
  const [copied, setCopied] = useState(false);
  const editorAutoSave = useAppStore((state) => state.editorAutoSave);
  const session = useAppStore((state) => sessionId && state.activeSession?.id === sessionId ? state.activeSession : null);
  const remote = useAppStore(state => state.projects.some(project => project.id === session?.project_id && project.kind === "ssh"));
  const changed = useAppStore(state => state.sessionDiffStatus === "ready" && state.activeSession?.id === sessionId ? state.sessionDiff?.files?.find(file => file.path === path) : undefined);
  const diffDirty = useAppStore(state => state.workspaceTabs.some(tab =>
    tab.kind === "diff" && tab.sessionId === sessionId && tab.draft?.diff.path === path));
  const canEdit = Boolean(sessionId) && !onClose && session !== null && session.archived_at == null && !session.side_chat_parent_id;
  const dirty = editing !== null && draft !== editing.savedContent;

  useEffect(() => {
    if (sessionId) useAppStore.getState().setFileDirty(sessionId, path, dirty);
  }, [dirty, path, sessionId]);

  const loadEditor = async () => {
    if (!sessionId) return;
    setSaving(true);
    if (!conflictingEtag) setSaveError("");
    try {
      const file = await api.editableFile(sessionId, path);
      if (!file.writable) { setSaveError("This workspace file is read-only."); return; }
      setEditing((current) => ({
        initialContent: file.content,
        savedContent: file.content,
        etag: file.etag,
        documentVersion: (current?.documentVersion ?? 0) + 1,
      }));
      setDraft(file.content);
      setAutoSaved(false);
      setConflictingEtag(undefined);
      setSaveError("");
    } catch (error) { reportInAppError(error); }
    finally { setSaving(false); }
  };

  const saveEditor = async (overwrite?: string, silent = false) => {
    if (!sessionId || !canEdit || !editing || !dirty || saving) return;
    const savedText = draft;
    setSaving(true);
    setSaveError("");
    try {
      const result = await api.saveWorkspaceFile(sessionId, path, savedText, overwrite ?? editing.etag);
      setEditing((current) => current && { ...current, savedContent: savedText, etag: result.etag });
      setConflictingEtag(undefined);
      setAutoSaved(silent);
      const isolated = session?.isolation_mode === "worktree_per_member";
      workspaceChanged(sessionId, { commit: result.commit });
      if (!silent) {
        notifyInApp(isolated && result.commit ? "Saved and committed to the integration branch." : "File saved.", "success");
      }
    } catch (error) {
      setAutoSaved(false);
      setSaveError(error instanceof ApiError ? error.message : "Could not save the file.");
      if (error instanceof ApiError && error.currentEtag) setConflictingEtag(error.currentEtag);
    } finally {
      setSaving(false);
    }
  };
  const saveEditorRef = useRef(saveEditor);
  saveEditorRef.current = saveEditor;

  useEffect(() => {
    if (!editorAutoSave || !canEdit || !editing || !dirty || saving || conflictingEtag || saveError) return;
    const timer = window.setTimeout(() => {
      void saveEditorRef.current(undefined, true);
    }, 1200);
    return () => window.clearTimeout(timer);
  }, [canEdit, conflictingEtag, dirty, draft, editing, editorAutoSave, path, saveError, saving, sessionId]);

  const handleDraftChange = useCallback((nextDraft: string) => {
    setDraft(nextDraft);
    setAutoSaved(false);
    setSaveError((current) => (current && !conflictingEtag ? "" : current));
  }, [conflictingEtag]);

  const refreshPreview = async () => {
    if (dirty && !await confirm({
      title: "Discard unsaved file changes?",
      body: "Refreshing reloads the saved version and clears this draft.",
      confirmLabel: "Discard draft",
      tone: "danger",
    })) return;
    setEditing(null);
    setAutoSaved(false);
    setConflictingEtag(undefined);
    setSaveError("");
    setPreview({ type: "loading" });
    setRefresh((value) => value + 1);
  };
  const url = sessionId ? sessionFileUrl(sessionId, path) : projectFileUrl(projectId ?? "", path);
  const segments = path.split(/[\\/]/).filter(Boolean);
  const filename = segments.at(-1) || path;
  const parentPath = segments.length > 1 ? segments.slice(0, -1).join("/") : "";
  const markdown = /\.(?:md|markdown|mdown|mkd)$/i.test(filename);
  const html = Boolean(sessionId) && /\.html?$/i.test(filename);
  const sourceView = rendered === undefined ? Boolean(location || canEdit || editing) : !rendered;
  const renderHtml = html && !sourceView;
  const editorReady = editing !== null;
  useEffect(() => {
    if (canEdit && session?.isolation_mode === "worktree_per_member") void useAppStore.getState().refreshSessionDiff();
  }, [sessionId, canEdit, session?.isolation_mode]);
  useEffect(() => {
    const reload = (event: Event) => {
      const change = (event as CustomEvent<{ sessionId: string; path?: string }>).detail;
      if (change.sessionId === sessionId && change.path === path && !dirty && !saving) {
        setEditing(null);
        setPreview({ type: "loading" });
        setRefresh(value => value + 1);
      }
    };
    window.addEventListener("mh-workspace-changed", reload);
    return () => window.removeEventListener("mh-workspace-changed", reload);
  }, [sessionId, path, dirty, saving]);

  useEffect(() => { if (location) setRendered(false); }, [location]);

  useEffect(() => {
    if (editorReady && !renderHtml) return;
    const abort = new AbortController();
    let imageUrl: string | undefined;
    const load = async () => {
      try {
        const previewUrl = url + "?preview=true";
        const response = await fetch(previewUrl, {
          method: renderHtml ? "HEAD" : "GET",
          signal: abort.signal, credentials: "same-origin",
        });
        if (!response.ok) {
          const message = response.status === 413 ? "This file is too large to preview." : "The file could not be opened.";
          throw new Error(message);
        }
        if (abort.signal.aborted) return;
        const mime = response.headers.get("content-type")?.split(";")[0].trim().toLowerCase() ?? "";
        if (renderHtml && mime === "text/html" && sessionId) {
          void response.body?.cancel().catch(() => undefined);
          const grant = response.headers.get("x-meta-harness-preview");
          if (!grant) throw new Error("The server could not start the webpage preview.");
          setPreview({ type: "html", src: sessionPreviewUrl(sessionId, grant, path) });
          return;
        }
        const file = await response.blob();
        if (abort.signal.aborted) return;
        if (mime.startsWith("image/")) {
          imageUrl = URL.createObjectURL(file);
          setPreview({ type: "image", url: imageUrl });
          return;
        }
        if (mime === "application/pdf") {
          setPreview({ type: "pdf", file });
          return;
        }
        if (file.size > 1024 * 1024) throw new Error("This file is too large to preview as text.");
        const bytes = await file.arrayBuffer();
        let value: string;
        try {
          value = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
        } catch {
          throw new Error("Preview is unavailable for this file type.");
        }
        if (value.includes("\0")) throw new Error("Preview is unavailable for this file type.");
        if (canEdit && sessionId && !abort.signal.aborted) {
          const file = await api.editableFile(sessionId, path).catch(() => null);
          if (abort.signal.aborted) return;
          if (file?.writable) {
            setEditing({ initialContent: file.content, savedContent: file.content, etag: file.etag, documentVersion: 1 });
            setDraft(file.content);
            setSaveError("");
          } else if (!file) {
            setSaveError("Could not open this file for editing. Refresh to retry.");
          }
        }
        if (!abort.signal.aborted) setPreview({ type: "code", value });
      } catch (error) {
        if (!abort.signal.aborted) {
          notifyInApp(error instanceof TypeError
              ? "Could not reach the server while opening this file."
              : error instanceof Error ? error.message : "The file could not be opened.", "error");
          setPreview({ type: "unavailable" });
        }
      }
    };
    void load();
    return () => {
      abort.abort();
      if (imageUrl) URL.revokeObjectURL(imageUrl);
    };
  }, [path, refresh, renderHtml, sessionId, url, canEdit, editorReady]);

  const loading = <p role="status" className="p-5 text-sm text-ink-muted">Loading preview…</p>;
  // The save and copy actions change the toggle's position when the editor opens.
  const loadingSource = sourceView && canEdit && !editorReady && preview.type === "loading";
  const viewToggle = (markdown || html) && (
    <Button variant="ghost" size="sm" disabled={loadingSource || (html && dirty)} tooltip={html && dirty ? "Save before previewing the page" : undefined} onClick={() => {
      if (html) setPreview({ type: "loading" });
      setRendered(sourceView);
    }}>
      {sourceView ? "Preview" : "View source"}
    </Button>
  );
  const content = (
      <div className="flex h-full flex-col" onKeyDownCapture={(event) => {
        if (editing && (event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s") {
          event.preventDefault();
          event.stopPropagation();
          void saveEditorRef.current();
        }
      }}>
        {!onClose && <div className="flex h-9 shrink-0 items-center gap-1 overflow-x-auto border-b border-line bg-panel px-2 text-xs pointer-coarse:h-12">
          {/* The compact workspace switcher already names the file. */}
          <Tooltip asChild text={path}><div className={`flex min-w-12 flex-1 items-center overflow-hidden text-xs ${editing ? "max-sm:hidden" : ""}`}>
            {parentPath && <span className="min-w-0 truncate text-ink-muted">{parentPath} / </span>}
            <span className="max-w-full shrink-0 truncate font-medium text-ink">{filename}</span>
          </div></Tooltip>
          {editing && <span role="status" className="min-w-0 truncate text-ink-muted max-sm:mr-auto max-sm:pl-1 sm:shrink-0">
            {dirty ? <span aria-label="Unsaved" className="text-brand-ink">●<span className="sm:hidden"> Unsaved</span></span> :
              saving ? "Saving…" : autoSaved ? "Auto-saved" : "Saved"}
          </span>}

          {editing && <Button size="sm" variant={dirty ? "primary" : "ghost"} disabled={saving || !dirty || !canEdit}
            onClick={() => void saveEditor()}>Save</Button>}
          {viewToggle}
          <EditorActions label="More file actions" width={540}>
            {sessionId && !remote && canEdit && changed && <IconButton size="sm" icon={Undo2} label="Revert" disabled={saving || dirty}
              onClick={() => void discardFile(sessionId, changed)} />}
            <IconButton size="sm" icon={Files} label="Copy path" onClick={() => void copyPlainText(path).catch(reportInAppError)} />
            <IconButton size="sm" icon={RefreshCw} label="Refresh" onClick={refreshPreview} disabled={saving} />
            {(editing || preview.type === "code") && <IconButton size="sm" icon={copied ? Check : Copy} label="Copy contents"
              onClick={() => void copyPlainText(editing ? draft : preview.type === "code" ? preview.value : "").then(() => {
                setCopied(true);
                window.setTimeout(() => setCopied(false), 1500);
              }).catch(reportInAppError)} />}
            <DownloadLink href={url} download={filename} aria-label="Download file" className="settings-button h-7 px-2 pointer-coarse:min-h-11 pointer-coarse:min-w-11">
              <Download size={14} />
            </DownloadLink>
          </EditorActions>
        </div>}
        {editing && diffDirty && <p className="px-3 py-1 text-xs text-warn">Save or discard the draft in Review changes before editing this file.</p>}
        {saveError && <div role="alert" className="flex shrink-0 flex-wrap items-center gap-2 border-b border-line px-3 py-2 text-xs text-neg">
          <span>{saveError}</span>
          {conflictingEtag && <>
            <button type="button" className="settings-button" disabled={saving || !canEdit} onClick={async () => {
              if (await confirm({
                title: "Reload the saved file?",
                body: "Reloading discards the changes in this draft.",
                confirmLabel: "Reload file",
                tone: "danger",
              })) void loadEditor();
            }}>Reload file</button>
            <button type="button" className="settings-button" disabled={saving || !canEdit} onClick={async () => {
              if (await confirm({
                title: "Overwrite the newer file?",
                body: "Saving replaces the newer version with the contents of this draft.",
                confirmLabel: "Overwrite file",
                tone: "danger",
              })) void saveEditor(conflictingEtag);
            }}>Overwrite</button>
          </>}
        </div>}
        {onClose && <header className="flex shrink-0 items-center gap-3 border-b border-line px-4 py-2.5">
          <Tooltip asChild text={path}><h2 id="file-preview-title" className="min-w-0 flex-1 truncate text-sm font-medium">{filename}</h2></Tooltip>
          {viewToggle}
          <DownloadLink href={url} download={filename} className="inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs text-ink-soft hover:bg-hover">
            <Download className="h-3.5 w-3.5" /> Download
          </DownloadLink>
          <button type="button" aria-label="Close file preview" onClick={onClose}
            className="rounded-md p-1.5 text-ink-muted hover:bg-hover hover:text-ink">
            <X className="h-4 w-4" />
          </button>
        </header>}
        <div className="min-h-0 flex-1 overflow-auto bg-inset">
          <Suspense fallback={loading}>
            {editing && <div hidden={!sourceView} className="h-full">
              <CodePreview key={editing.documentVersion} value={editing.initialContent}
                filename={filename} location={location} onChange={handleDraftChange} readOnly={!canEdit || diffDirty} />
            </div>}
            {(!editing || !sourceView) && <>
            {preview.type === "loading" && loading}
            {preview.type === "unavailable" && <p className="p-5 text-sm text-ink-muted">Preview unavailable. You can still download the file.</p>}
            {preview.type === "html" && (
              <iframe src={preview.src} title={filename + " webpage"}
                sandbox="allow-scripts" referrerPolicy="no-referrer"
                className="block h-full w-full border-0 bg-white" />
            )}
            {preview.type === "image" && (
              <div className="flex h-full items-center justify-center p-4">
                <img src={preview.url} alt={filename} className="max-h-full max-w-full object-contain"
                  onError={() => {
                    notifyInApp("The image could not be displayed.", "error");
                    setPreview({ type: "unavailable" });
                  }} />
              </div>
            )}
            {preview.type === "code" && (markdown && !sourceView ? (
              <article aria-label="Markdown preview" className="mx-auto max-w-4xl p-5 sm:p-8">
                <MarkdownPreview content={editing ? draft : preview.value} sessionId={sessionId ?? null} file={{ path, projectId }} />
              </article>
            ) : <CodePreview value={preview.value} filename={filename} location={location} />)}
            {preview.type === "pdf" && <PdfPreview file={preview.file} />}
            </>}
          </Suspense>
        </div>
      </div>
  );
  return onClose ? (
    <ModalDialog label="File preview" className="h-[min(84dvh,760px)] max-w-5xl overflow-hidden border border-line-strong bg-panel text-ink shadow-2xl" onClose={onClose}>
      {content}
    </ModalDialog>
  ) : content;
}

export { FilePreview as FilePreviewModal };
