import { useEffect, useState, type ComponentProps } from "react";
import { create } from "zustand";
import { Download, Share } from "lucide-react";
import { ModalDialog } from "../modals/ModalDialog";
import { copyPlainText } from "../../desktop";

type DownloadSource = { name: string } & ({ url: string } | { generate: () => Promise<Blob> });
const useDownload = create<{ source: DownloadSource | null }>(() => ({ source: null }));

export function isIOS() {
  return /iPad|iPhone|iPod/.test(navigator.userAgent) ||
    (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);
}

export function isInstalledIOS() {
  return isIOS() && ((navigator as Navigator & { standalone?: boolean }).standalone === true ||
    window.matchMedia?.("(display-mode: standalone)").matches === true);
}

export async function saveGeneratedFile(name: string, generate: () => Promise<Blob>) {
  if (isInstalledIOS()) {
    useDownload.setState({ source: { name, generate } });
    return;
  }
  const url = URL.createObjectURL(await generate());
  const link = document.createElement("a");
  link.download = name;
  link.href = url;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

export function downloadFile(url: string, name: string) {
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  if (isInstalledIOS()) useDownload.setState({ source: { url, name } });
  else link.click();
}

type LinkProps = Omit<ComponentProps<"a">, "href" | "download"> & { href: string; download: string };
export function DownloadLink({ href, download, onClick, ...props }: LinkProps) {
  return <a {...props} href={href} download={download} onClick={event => {
    if (isInstalledIOS()) {
      event.preventDefault();
      useDownload.setState({ source: { url: href, name: download } });
    }
    onClick?.(event);
  }} />;
}

export function FileDownloadDialog() {
  const source = useDownload(s => s.source);
  useEffect(() => () => { useDownload.setState({ source: null }); }, []);
  return source && <PreparedDownload source={source} onClose={() => useDownload.setState({ source: null })} />;
}

function PreparedDownload({ source, onClose }: { source: DownloadSource; onClose: () => void }) {
  const [file, setFile] = useState<File | null>(null);
  const [shareable, setShareable] = useState(false);
  const [exportText, setExportText] = useState("");
  const [error, setError] = useState("");
  const [preparing, setPreparing] = useState(true);
  useEffect(() => {
    const abort = new AbortController();
    setPreparing(true); setError(""); setFile(null); setShareable(false); setExportText("");
    void (async () => {
      let blob: Blob;
      if ("generate" in source) blob = await source.generate();
      else {
        const res = await fetch(source.url, { credentials: "same-origin", signal: abort.signal });
        if (!res.ok) throw new Error("Could not download the file (HTTP " + res.status + ").");
        blob = await res.blob();
      }
      const text = "generate" in source ? await blob.text() : "";
      if (abort.signal.aborted) return;
      // A supplied filename may contain workspace paths. Export only its basename.
      const name = source.name.split(/[\\/]/).pop() || "download";
      let prepared = new File([blob], name, { type: blob.type || "application/octet-stream" });
      const canShare = (item: File) => typeof navigator.share === "function" &&
        navigator.canShare?.({ files: [item] }) === true;
      if (!canShare(prepared) && canShare(new File([], "download.zip", { type: "application/zip" }))) {
        const { zipSync } = await import("fflate");
        const bytes = new Uint8Array(await blob.arrayBuffer());
        if (abort.signal.aborted) return;
        const zipped = zipSync({ [name]: bytes }, { level: 0 });
        prepared = new File([new Uint8Array(zipped).buffer], name + ".zip", { type: "application/zip" });
      }
      if (!abort.signal.aborted) { setShareable(canShare(prepared)); setFile(prepared); setExportText(text); }
    })().catch(cause => { if (!abort.signal.aborted) setError(String(cause)); })
      .finally(() => { if (!abort.signal.aborted) setPreparing(false); });
    return () => abort.abort();
  }, [source]);

  function share(file: File) {
    // Safari requires a fresh user gesture after preparing the file asynchronously.
    void navigator.share({ files: [file] }).then(onClose).catch((cause: unknown) => {
      if (cause instanceof Error && cause.name === "AbortError") return;
      setError(String(cause)); setShareable(false);
    });
  }

  return <ModalDialog label="Save file" onClose={onClose} className="max-w-sm border border-line bg-panel shadow-xl">
    <section className="space-y-4 p-5">
      <h2 className="flex items-center gap-2 font-semibold"><Download className="h-5 w-5 text-brand-ink" />Save file</h2>
      <p className="break-words text-sm">{file?.name ?? source.name}</p>
      {preparing && <p role="status" className="text-sm text-ink-muted">Preparing file…</p>}
      {file && <p className="text-sm text-ink-soft">{shareable ? "Choose Save to Files in the share sheet."
        : "url" in source ? "Copy the download link and open it in Safari." : "Copy the exported JSON to save it."}</p>}
      {error && <p role="alert" className="text-sm text-neg">{error}</p>}
      <div className="dialog-actions flex justify-end gap-2">
        <button type="button" className="settings-button" onClick={onClose}>Close</button>
        {file && (shareable ? <button type="button" className="settings-button" onClick={() => share(file)}><Share size={16} />Share file</button>
          : <button type="button" className="settings-button" onClick={() => {
            void ("url" in source ? copyPlainText(new URL(source.url, location.href).href) : copyPlainText(exportText))
              .then(onClose).catch(cause => setError(String(cause)));
          }}>{"url" in source ? "Copy link" : "Copy JSON"}</button>)}
      </div>
    </section>
  </ModalDialog>;
}
