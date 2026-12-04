import { useEffect, useId, useState } from "react";
import { api, type HarnessConfigDocument } from "../../api/client";
import { notifyInApp } from "../../inAppNotifications";

export function HarnessConfigEditor({ adapterId }: { adapterId: string }) {
  const [open, setOpen] = useState(false);
  const [file, setFile] = useState<HarnessConfigDocument | null>(null);
  const [content, setContent] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const input = useId();

  useEffect(() => {
    if (!open) return;
    const controller = new AbortController();
    setFile(null);
    setError(null);
    void api.readHarnessConfig(adapterId, controller.signal).then((document) => {
      if (controller.signal.aborted) return;
      setFile(document);
      setContent(document.content);
    }).catch((error: unknown) => { if (!controller.signal.aborted) setError(String(error)); });
    return () => controller.abort();
  }, [adapterId, open]);

  const save = async () => {
    if (!file || busy) return;
    setBusy(true);
    setError(null);
    try {
      const document = await api.saveHarnessConfig(adapterId, content, file.revision);
      setFile(document);
      setContent(document.content);
      notifyInApp("Harness configuration saved.", "success");
    } catch (error) {
      setError(String(error));
    } finally {
      setBusy(false);
    }
  };

  return <details className="border-t border-line pt-3 text-xs" onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary className="cursor-pointer font-medium text-ink-soft">Advanced · Harness configuration</summary>
    {open && <div className="mt-3 space-y-2">
      <p className="text-warn">Changes affect the active profile. Incorrect settings may prevent the harness from starting or change its permissions, MCP servers, and commands. Keep this file and any settings backup private.</p>
      {error && <p role="alert" className="text-neg break-words">{error}</p>}
      {file ? <>
        <label htmlFor={input} className="block break-all select-text font-mono text-ink-muted">{file.path}</label>
        <textarea id={input} value={content} onChange={(event) => setContent(event.target.value)}
          spellCheck={false} rows={9} disabled={busy} className="w-full resize-y rounded-lg border border-line bg-inset px-2.5 py-2 font-mono text-ink" />
        <button type="button" className="settings-button" disabled={busy || content === file.content} onClick={() => void save()}>{busy ? "Saving…" : "Save configuration"}</button>
      </> : !error && <p role="status" className="text-ink-muted">Loading configuration…</p>}
    </div>}
  </details>;
}
