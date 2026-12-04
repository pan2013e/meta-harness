import { useId, useState } from "react";
import { FolderOpen, GitBranch, RefreshCw, Terminal } from "lucide-react";
import { reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { AdapterProbeStatus } from "../../types/api";

export const DOCTOR_DISMISSAL_KEY = "mh_first_run_doctor_dismissed";

function harnessStatus(probe: AdapterProbeStatus, remote: boolean) {
  if (!probe.installed) return "CLI not found";
  if (probe.auth_detected) return "Signed in";
  if (probe.auth_required) return "Require sign-in";
  return remote ? "Sign in to use" : "Sign-in unverified";
}

const iconClasses = "mt-0.5 h-4 w-4 shrink-0 text-brand-ink";

export function FirstRunDoctor({ probes, remote, onDismiss }: {
  probes: AdapterProbeStatus[];
  remote: boolean;
  onDismiss?: () => void;
}) {
  const heading = useId();
  const git = useAppStore((state) => state.gitStatus);
  const [checking, setChecking] = useState(false);
  const recheck = async () => {
    setChecking(true);
    const { refreshHarnessProbes, refreshGitStatus } = useAppStore.getState();
    try {
      const checks = await Promise.allSettled([refreshHarnessProbes(), refreshGitStatus()]);
      for (const check of checks) if (check.status === "rejected") reportInAppError(check.reason);
    } finally {
      setChecking(false);
    }
  };

  return (
    <section aria-labelledby={heading} className="overflow-hidden rounded-2xl border border-line bg-panel text-left shadow-sm">
      <header className="flex min-h-12 items-center justify-between gap-2 px-3 sm:px-4">
        <h3 id={heading} className="text-sm font-semibold text-ink">First-Run Doctor</h3>
        {onDismiss && <button type="button" onClick={onDismiss}
          className="min-h-8 rounded-md px-2 text-xs font-medium text-ink-muted hover:bg-hover hover:text-ink">
          Dismiss
        </button>}
      </header>
      <ul className="divide-y divide-line border-t border-line text-xs">
        <li className="flex items-start gap-2.5 px-3 py-2.5 sm:px-4">
          <GitBranch className={iconClasses} aria-hidden="true" />
          <div className="min-w-0 space-y-1">
            <h4 className="font-semibold text-ink">Git</h4>
            {!git || git.git_inconclusive ? (
              <p className="text-ink-muted">Git status is unavailable. Re-check to try again.</p>
            ) : git.git_available ? (
              <p className="text-ink-muted">{git.git_version ? `Git ${git.git_version} detected` : "Git detected"}</p>
            ) : (
              <p className="text-warn">Git is unavailable. New local sessions use Shared Working Directory mode without isolated worktrees.</p>
            )}
          </div>
        </li>
        <li className="flex items-start gap-2.5 px-3 py-2.5 sm:px-4">
          <Terminal className={iconClasses} aria-hidden="true" />
          <div className="min-w-0 space-y-2">
            <div className="space-y-1">
              <h4 className="font-semibold text-ink">Harnesses</h4>
              {probes.some((probe) => probe.installed) ? (
                <ul className="flex flex-wrap items-center gap-x-3 gap-y-1 text-ink-muted">
                  {probes.map((probe) => <li key={probe.adapter_id} className="max-w-full [overflow-wrap:anywhere]">
                    <span className="font-medium text-ink-soft">{probe.display_name}</span> · {harnessStatus(probe, remote)}
                  </li>)}
                </ul>
              ) : <p className="text-ink-muted">No harness CLI detected.</p>}
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <button type="button" className="settings-button" onClick={() => useAppStore.getState().setSettingsOpen(true)}>
                Open Harnesses &amp; Models
              </button>
              <button type="button" className="settings-button" disabled={checking} aria-busy={checking}
                onClick={() => void recheck()}>
                <RefreshCw size={13} aria-hidden="true" className={checking ? "motion-safe:animate-spin" : undefined} />
                {checking ? "Checking…" : "Re-check"}
              </button>
            </div>
          </div>
        </li>
        <li className="flex items-start gap-2.5 px-3 py-2.5 sm:px-4">
          <FolderOpen className={iconClasses} aria-hidden="true" />
          <div className="min-w-0 space-y-2">
            <h4 className="font-semibold text-ink">Workspace</h4>
            <div className="flex flex-wrap items-center gap-2">
              <button type="button" className="settings-button" onClick={() => void useAppStore.getState().openProjectWithNativeOrModal()}>
                Open Project
              </button>
              <button type="button" className="settings-button" onClick={() => {
                const workspace = useAppStore.getState();
                if (workspace.activeProjectId) void workspace.selectProject(null, null);
                else workspace.startSessionDraft();
              }}>
                Start Quick Session
              </button>
            </div>
          </div>
        </li>
      </ul>
    </section>
  );
}
