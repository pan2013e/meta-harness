import { Button } from "../common/Button";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useState } from "react";
import { ArrowDownToLine, RefreshCw } from "lucide-react";
import { api } from "../../api/client";
import type { AppUpdateCheck } from "../../types/api";

function statusText(result: AppUpdateCheck) {
  switch (result.status) {
    case "current": return "Meta-Harness is up to date.";
    case "no_release": return "GitHub has no published release yet.";
    case "missing_asset": return `Version ${result.latest_version} has no verified installer or binary for this platform.`;
    case "unsupported": return "Updates are unavailable for this build.";
    case "available": return `Version ${result.latest_version} is available.`;
  }
}

export function AboutUpdates({ container = false }: { container?: boolean }) {
  const desktop = container ? undefined : window.metaHarnessDesktop;
  const [result, setResult] = useState<AppUpdateCheck | null>(null);
  const [busy, setBusy] = useState<"checking" | "updating" | null>(null);

  async function check() {
    setResult(null);
    setBusy("checking");
    try {
      const update = await api.checkForUpdate(container ? "container" : desktop ? "desktop" : "cli");
      setResult(update);
      notifyInApp(container && update.status === "missing_asset" ? "The release image is unavailable for this architecture." : statusText(update), update.status === "missing_asset" ? "warning" : "info");
    } catch (cause) {
      reportInAppError(cause, "Could not check for updates.");
    } finally {
      setBusy(null);
    }
  }

  async function install(version: string) {
    if (!desktop) return;
    setBusy("updating");
    try {
      await desktop.installUpdate(version);
    } catch (cause) {
      reportInAppError(cause, "Could not prepare the update.");
      setBusy(null);
    }
  }

  const available = result?.status === "available" && result.latest_version;

  if (desktop?.windowsStore) {
    return (
      <div className="space-y-2 border-t border-line pt-4">
        <h3 className="font-medium">Updates</h3>
        <p className="text-xs text-ink-muted">Microsoft Store manages updates for this build.</p>
      </div>
    );
  }

  return (
    <div className="space-y-2 border-t border-line pt-4">
      <h3 className="font-medium">Updates</h3>
      <div className="flex flex-wrap gap-2">
        <button type="button" disabled={busy !== null} onClick={() => void check()}
          className="inline-flex items-center gap-2 rounded-md border border-line px-3 py-1.5 text-xs hover:bg-hover disabled:opacity-50">
          <RefreshCw className={`h-3.5 w-3.5 ${busy === "checking" ? "animate-spin" : ""}`} />
          {busy === "checking" ? "Checking…" : container ? "Check for image update" : "Check for updates"}
        </button>
        {desktop && available && (
          <Button variant="plain" type="button" disabled={busy !== null} onClick={() => void install(available)}
            className="inline-flex items-center gap-2 rounded-md bg-brand px-3 py-1.5 text-xs font-medium text-on-brand hover:bg-brand-hover disabled:opacity-50">
            <ArrowDownToLine className="h-3.5 w-3.5" />
            {busy === "updating" ? "Downloading and verifying…" : "Update and quit"}
          </Button>
        )}
      </div>
      {container && <div className="space-y-1 text-xs text-ink-soft">
        {available && <p>Image {available} is available. Run this command in the deployment directory on the Docker host:</p>}
        {available && <code className="block select-all break-all">node scripts/update-container.mjs {available}</code>}
        <a href="https://github.com/pan2013e/meta-harness/blob/main/docs/REMOTE.md#update-a-deployment"
          target="_blank" rel="noreferrer" className="text-brand-ink underline">Update the container image</a>
      </div>}
      {available && !container && !desktop && <p className="text-xs text-ink-muted">Run <code className="select-all">meta-harness update</code> on the machine hosting this app.</p>}
      {available && desktop && <p className="text-xs text-ink-muted">Meta-Harness will close before opening the installer.</p>}
      {result && result.status !== "current" && (
        <a href={result.release_url} target="_blank" rel="noreferrer" className="text-xs text-brand-ink underline">View GitHub releases</a>
      )}
    </div>
  );
}
