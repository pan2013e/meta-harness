import { useEffect, useRef, useState } from "react";
import { ArrowLeft, ChevronLeft, ChevronRight } from "lucide-react";
import { api } from "../../api/client";
import { DownloadLink } from "../common/FileDownload";
import { LoadingRows } from "../common/LoadingRows";

export function LicenseNotices({ onBack }: { onBack: () => void }) {
  const title = useRef<HTMLHeadingElement>(null);
  const [page, setPage] = useState(1);
  const [pages, setPages] = useState(0);
  const [content, setContent] = useState<{ page: number; text: string } | null>(null);
  const [error, setError] = useState("");
  const [attempt, retry] = useState(0);
  useEffect(() => { title.current?.focus({ preventScroll: true }); }, []);
  useEffect(() => {
    const abort = new AbortController();
    setError("");
    void api.licensePage(page, abort.signal).then(notices => {
      if (!abort.signal.aborted) { setContent({ page, text: notices.text }); setPages(notices.pages); }
    }).catch((e: unknown) => {
      if (!abort.signal.aborted) setError(e instanceof Error ? e.message : "Could not load notices.");
    });
    return () => abort.abort();
  }, [page, attempt]);
  return <div className="space-y-3">
    <button type="button" className="settings-button" onClick={onBack}><ArrowLeft size={14} />Back to About</button>
    <h3 tabIndex={-1} ref={title} className="settings-heading">Third-party license notices</h3>
    {error ? <p role="alert" className="text-sm">{error} <button className="settings-button" onClick={() => retry(n => n + 1)}>Retry</button></p>
      : content?.page === page ? <pre key={page} tabIndex={0} aria-label="License text" className="max-h-[38dvh] overflow-auto overscroll-contain whitespace-pre-wrap break-words rounded-lg border border-line bg-inset p-4 font-mono text-xs leading-relaxed text-ink-soft">{content.text}</pre>
      : <LoadingRows label="Loading license notices" rows={5} />}
    {pages > 0 && <div className="flex flex-wrap items-center gap-2 text-xs text-ink-muted">
      <button className="settings-button" aria-label="Previous license page" disabled={page <= 1} onClick={() => setPage(p => p - 1)}><ChevronLeft size={14} /></button>
      <span aria-live="polite">Page {page} of {pages}</span>
      <button className="settings-button" aria-label="Next license page" disabled={page >= pages} onClick={() => setPage(p => p + 1)}><ChevronRight size={14} /></button>
      <DownloadLink href="/third-party-licenses.txt" download="third-party-licenses.txt" className="ml-auto text-brand-ink">Download full text</DownloadLink>
    </div>}
  </div>;
}
