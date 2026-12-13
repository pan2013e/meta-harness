import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { notifyInApp } from "../../inAppNotifications";
import type { SavedVersion, UndoVersionPreview } from "../../types/api";
import type { SessionVersionsTarget } from "../../sessionVersionActions";
import { useAppStore } from "../../store/useAppStore";
import { Button } from "../common/Button";
import { DiffViewer } from "../common/DiffViewer";
import { ModalDialog } from "./ModalDialog";

const exclusions = "Saved versions contain tracked Git files. Chat history, ignored files, shared folders, external services, the primary checkout, and remote branches are outside these actions.";

export function VersionHistory({ target, onClose }: { target: SessionVersionsTarget; onClose: () => void }) {
  const { sessionId, revision } = target;
  const [versions, setVersions] = useState<SavedVersion[]>();
  const [selectedSha, setSelectedSha] = useState(revision);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [preview, setPreview] = useState<UndoVersionPreview>();
  const [naming, setNaming] = useState(false);
  const [name, setName] = useState("");
  const selected = versions?.find((entry) => entry.sha === selectedSha);

  useEffect(() => {
    let current = true;
    void api.sessionVersions(sessionId).then((result) => {
      if (current) setVersions(result.versions);
    }).catch((error: unknown) => {
      if (current) setError(error instanceof Error ? error.message : String(error));
    });
    return () => { current = false; };
  }, [sessionId]);

  const act = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(undefined);
    try {
      await action();
    } catch (error) {
      setPreview(undefined);
      setError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const heading = preview ? "Preview reversal" : "Saved versions";
  return <ModalDialog presentation="ios-sheet" label={heading} onClose={onClose} dismissible={!busy}
    className="flex max-h-[85dvh] w-full max-w-3xl flex-col gap-4 border border-line bg-panel p-4 sm:p-5 pointer-coarse:[&_button]:min-h-11">
    <header className="flex items-center justify-between gap-2">
      <h2 className="text-base font-semibold text-ink">{heading}</h2>
      <Button variant="ghost" disabled={busy} onClick={onClose}>Close</Button>
    </header>
    {!preview && !versions && !error && <p role="status" className="text-sm text-ink-muted">Loading saved versions…</p>}
    {error && <p role="alert" className="rounded-md border border-neg/30 bg-neg-soft p-3 text-sm text-neg">{error}</p>}
    {preview && selected ? <>
      <p className="text-sm text-ink-soft">Reversing {selected.name ?? selected.sha.slice(0, 12)} creates a new commit. Configured checks run again.</p>
      <div className="min-h-0 overflow-auto rounded-lg border border-line">
        <DiffViewer diffText={preview.unified_diff} />
      </div>
      <footer className="flex flex-wrap justify-end gap-2">
        <Button variant="secondary" disabled={busy} onClick={() => setPreview(undefined)}>Back to versions</Button>
        <Button variant="primary" disabled={busy} onClick={() => void act(async () => {
          const { commit } = await api.undoSessionVersion(sessionId, selected.sha, preview.expected_head);
          setPreview(undefined);
          notifyInApp("Change reversed.", "success");
          const result = await api.sessionVersions(sessionId);
          setVersions(result.versions);
          setSelectedSha(commit);
        })}>Confirm reversal</Button>
      </footer>
    </> : versions && <>
      <p className="text-sm text-ink-muted">{exclusions}</p>
      {!versions.length && <p className="text-sm text-ink-muted">No saved versions yet.</p>}
      <ul className="min-h-0 space-y-2 overflow-auto">
        {versions.map((entry) => <li key={entry.sha} className="rounded-lg border border-line bg-panel">
          <Button variant="plain" className="flex min-h-11 w-full flex-wrap justify-between gap-x-2 px-3 py-2 text-left"
            disabled={busy} aria-expanded={selectedSha === entry.sha} onClick={() => {
              setSelectedSha(selectedSha === entry.sha ? undefined : entry.sha);
              setError(undefined);
              setNaming(false);
            }}>
            <span className="min-w-0 break-all text-sm font-medium">{entry.name ?? entry.subject}</span>
            <span className="text-xs text-ink-muted">
              {entry.current && <span className="mr-2 rounded bg-brand-soft px-1.5 py-0.5 font-medium text-brand-ink">Current</span>}
              <code>{entry.sha.slice(0, 12)}</code> · {new Date(entry.committed_at * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })}
            </span>
          </Button>
          {selectedSha === entry.sha && <div className="space-y-2 border-t border-line px-3 pb-3 pt-2">
            {entry.name && <p className="text-sm text-ink-soft">{entry.subject}</p>}
            {entry.task && <p className="line-clamp-3 text-sm text-ink-muted">{entry.task}</p>}
            <div className="flex flex-wrap gap-2">
              <Button variant="secondary" disabled={busy} onClick={() => void act(async () => {
                const { session } = await api.copySessionVersion(sessionId, entry.sha);
                await useAppStore.getState().openSessionTab(session.id);
                onClose();
                notifyInApp("Opened a new chat at the saved version.", "success");
              })}>Try this version</Button>
              {entry.can_undo && <Button variant="secondary" disabled={busy || naming}
                onClick={() => void act(async () => setPreview(await api.previewSessionUndo(sessionId, entry.sha)))}>
                {entry.subject.startsWith("Undo change ") ? "Undo reversal" : "Undo this change"}
              </Button>}
              <Button variant="ghost" disabled={busy} onClick={() => {
                setName(entry.name ?? "");
                setNaming(!naming);
              }}>{entry.name ? "Rename version" : "Name version"}</Button>
            </div>
            {naming && <form className="flex flex-wrap items-end gap-2" onSubmit={(event) => {
              event.preventDefault();
              void act(async () => {
                const result = await api.nameSessionVersion(sessionId, entry.sha, name);
                setVersions(versions.map((item) => item.sha === entry.sha ? { ...item, name: result.name } : item));
                setNaming(false);
              });
            }}>
              <label className="flex min-w-0 flex-1 flex-col gap-1 text-xs text-ink-muted">
                Version name
                <input className="mh-input w-full" value={name} maxLength={100} disabled={busy}
                  onChange={(event) => setName(event.target.value)} />
              </label>
              <Button variant="secondary" type="submit" disabled={busy}>Save name</Button>
            </form>}
          </div>}
        </li>)}
      </ul>
    </>}
  </ModalDialog>;
}
