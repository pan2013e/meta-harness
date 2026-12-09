import { LoadingRows } from "../common/LoadingRows";
import { useEffect, useId, useState } from "react";
import { api, type HarnessConfigDocument } from "../../api/client";
import { notifyInApp } from "../../inAppNotifications";
import { Disclosure } from "../common/FormControls";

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

  return (
    <Disclosure
      label="Advanced · Harness configuration"
      open={open}
      onOpenChange={setOpen}
      className="border-t border-line pt-2.5 text-xs"
      contentClassName="mt-2.5 space-y-2"
    >
      <p className="text-xs leading-relaxed text-warn">
        Changes affect the active profile. Incorrect settings may prevent the harness from starting or change its permissions, MCP servers, and commands.
      </p>
      {error && <p role="alert" className="break-words text-neg">{error}</p>}
      {file ? (
        <>
          <label htmlFor={input} className="block select-text break-all font-mono text-xs text-ink-muted">{file.path}</label>
          <textarea
            id={input}
            value={content}
            onChange={(event) => setContent(event.target.value)}
            spellCheck={false}
            rows={9}
            disabled={busy}
            className="mh-textarea resize-y py-2 font-mono"
          />
          <button
            type="button"
            className="settings-button"
            disabled={busy || content === file.content}
            onClick={() => void save()}
          >
            {busy ? "Saving…" : "Save configuration"}
          </button>
        </>
      ) : (
        !error && <LoadingRows label="Loading configuration" rows={4} />
      )}
    </Disclosure>
  );
}
