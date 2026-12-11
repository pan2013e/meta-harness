import { useEffect, useRef, useState } from "react";
import { Button } from "./Button";
import { ApiError, loadPortPreview, type PortPreviewOpenResult, type PortPreviewProvenance } from "../../api/client";
import type { WorkspaceTab } from "../../store/useAppStore";

type PortPreviewState = (PortPreviewOpenResult & { checkFailure?: "stopped" | "error" }) | { status: "opening" | "auth" | "error" };

export function PortPreview({ sessionId, port, path, title, visible, refreshRequest }: Extract<WorkspaceTab, { kind: "port" }> & {
  visible: boolean;
  refreshRequest: number;
}) {
  const [preview, setPreview] = useState<PortPreviewState>({ status: "opening" });
  const [expiredSource, setExpiredSource] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const handledRefresh = useRef(refreshRequest);
  const refresh = () => {
    setPreview({ status: "opening" });
    setExpiredSource(null);
    setAttempt((current) => current + 1);
  };
  useEffect(() => {
    if (!visible) return;
    const abort = new AbortController();
    const refreshing = refreshRequest > handledRefresh.current;
    if (refreshing) {
      handledRefresh.current = refreshRequest;
      setExpiredSource(null);
    }
    setPreview((current) => !refreshing && current.status === "ready" ? current : { status: "opening" });
    void loadPortPreview(sessionId, port, path, abort.signal).then(
      (response) => {
        if (abort.signal.aborted) return;
        // Recheck availability on return. A loaded demo retains its state
        // until the user chooses to refresh it.
        setPreview((current) => {
          if (!refreshing && current.status === "ready") {
            if (response.status === "ready") {
              return { ...current, provenance: response.provenance, checkFailure: undefined };
            }
            if (response.status === "stopped") return { ...current, checkFailure: "stopped" };
          }
          return response;
        });
      },
      (error: unknown) => {
        if (!abort.signal.aborted) {
          const denied = error instanceof ApiError && (error.status === 401 || error.status === 403);
          setPreview((current) => denied ? { status: "auth" }
            : !refreshing && current.status === "ready" ? { ...current, checkFailure: "error" }
              : { status: "error" });
        }
      },
    );
    return () => abort.abort();
  }, [sessionId, port, path, visible, attempt, refreshRequest]);

  useEffect(() => {
    if (preview.status !== "ready") return;
    const timer = window.setTimeout(() => {
      setExpiredSource(preview.src);
    }, Math.max(0, preview.expires_at - Date.now()));
    return () => window.clearTimeout(timer);
  }, [preview]);

  if (preview.status === "ready") {
    return <>
      {!preview.checkFailure && <PreviewSource source={preview.provenance} />}
      {expiredSource === preview.src && (
        <p role="status" className="shrink-0 border-b border-line px-3 py-1 text-xs text-ink-muted">
          This preview link expired. Refresh to reconnect.
        </p>
      )}
      {preview.checkFailure && (
        <div className="flex flex-wrap items-center gap-2 border-b border-line px-3 py-1.5 text-xs text-ink-muted">
          <p role="status">{preview.checkFailure === "stopped"
            ? `No demo is responding on port ${port}. Start the server and retry.`
            : "Could not check the demo connection. Try again."}</p>
          <Button variant="plain" type="button" className="settings-button" onClick={() => setAttempt((current) => current + 1)}>Retry</Button>
        </div>
      )}
      <iframe title={title} src={preview.src} sandbox="allow-scripts allow-forms" referrerPolicy="no-referrer"
        className="min-h-0 w-full flex-1 border-0 bg-white" />
    </>;
  }
  const message = {
    opening: "Opening demo preview…",
    stopped: `No demo is responding on port ${port}. Start the server in this workspace, then try again.`,
    disabled: `Previewing port ${port} is disabled in this workspace.`,
    inactive: "This demo preview needs an active chat.",
    invalid: "This demo preview link is invalid.",
    auth: "Sign in to Meta-Harness, then retry the demo preview.",
    error: "Could not open the demo preview. Try again.",
  }[preview.status];
  return <div className="space-y-3 p-5">
    <p role="status" className="text-sm text-ink-muted">{message}</p>
    {preview.status !== "opening" && (
      <Button variant="plain" type="button" className="settings-button" onClick={refresh}>Retry</Button>
    )}
  </div>;
}

function PreviewSource({ source }: { source?: PortPreviewProvenance }) {
  const managed = source?.owner === "managed";
  const outside = source?.owner === "outside";
  const owner = managed ? (source.member ? `@${source.member}` : "Integration checkout")
    : outside ? `${source.member ? `@${source.member} · ` : ""}Outside managed checkout` : "Unknown owner";
  return <div className="shrink-0 border-b border-line px-3 py-1.5 text-xs text-ink-muted [overflow-wrap:anywhere]">
    <p>
      Running · {owner}
      {(managed || outside) && <> · {source.checkout}{source.commit && <> @ <code title={source.commit}>{source.commit.slice(0, 12)}</code></>}</>}
      {managed && <> · {source.dirty === true ? "Uncommitted changes" : source.dirty === false ? "Clean" : "Git status unknown"}
        {!source.commit && " · Unknown commit"}</>}
    </p>
    {outside && <p>May differ from the integration checkout.</p>}
    {managed && source.differs_from_integration && <p>Differs from the integration checkout.</p>}
  </div>;
}
