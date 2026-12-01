import { useState } from "react";
import { api } from "../../api/client";
import type { QuotaWindow } from "../../types/api";
import { QuotaMeter } from "../common/Badges";

export function SharedAntigravityUsage({ adapterId }: { adapterId: string }) {
  const [windows, setWindows] = useState<QuotaWindow[]>([]);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const check = async () => {
    setChecking(true);
    setError(null);
    try {
      setWindows((await api.checkSharedUsage(adapterId)).windows);
    } catch (cause) {
      setWindows([]);
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setChecking(false);
    }
  };
  return <section aria-label="Shared CLI usage" className="space-y-2 border-t border-line pt-3">
    <button type="button" className="settings-button" disabled={checking} onClick={() => void check()}>
      {checking ? "Checking shared CLI usage…" : "Check shared CLI usage"}
    </button>
    {error && <p role="alert" className="break-words text-xs text-warn">{error}</p>}
    {windows.length > 0 && <div className="space-y-2 rounded-lg border border-line bg-inset p-3">
      <p className="text-xs font-medium text-ink-soft">Shared CLI quota remaining</p>
      {windows.map((window) => <QuotaMeter key={window.id} label={window.label} pct={window.remaining_pct} resetsAt={window.resets_at} />)}
    </div>}
  </section>;
}
