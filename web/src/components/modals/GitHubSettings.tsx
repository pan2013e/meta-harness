import { AdvancedSettings } from "../common/AdvancedSettings";
import { LoadingRows } from "../common/LoadingRows";
import { useEffect, useId, useRef, useState } from "react";
import { Check, Copy, ExternalLink, Github, RefreshCw } from "lucide-react";
import { api, ApiError } from "../../api/client";
import { copyPlainText } from "../../desktop";
import type { GitHubLoginStatus, GitHubLoginTicket, GitHubSettings as Settings } from "../../types/api";
import { useAppStore } from "../../store/useAppStore";
import { Disclosure } from "../common/FormControls";
import { HelpBubble } from "../common/HelpBubble";

const DEVICE_URL = "https://github.com/login/device";
const POLL_MS = 1200;
const SWITCH_COMMAND = "gh auth switch --hostname github.com";
const LOGOUT_COMMAND = "gh auth logout --hostname github.com";
const CREDENTIAL_DETAILS = "GitHub CLI saves sign-in for the account running Meta-Harness. If an OS credential store is unavailable, the CLI may save credentials in a plaintext configuration file.";

export function GitHubSettings() {
  const remote = useAppStore((state) => state.remoteAccess);
  const scope = useId();
  const [settings, setSettings] = useState<Settings | null>(null);
  const [loading, setLoading] = useState(true);
  const [revision, refresh] = useState(0);
  const [busy, setBusy] = useState<"start" | "cancel" | "setup" | "agents" | null>(null);
  const [confirmation, setConfirmation] = useState<"setup" | "enable" | "disable" | null>(null);
  const [job, setJob] = useState<GitHubLoginTicket | null>(null);
  const [device, setDevice] = useState<GitHubLoginStatus | null>(null);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const live = useRef(false);
  const activeJob = useRef<GitHubLoginTicket | null>(null);

  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
      const current = activeJob.current;
      activeJob.current = null;
      if (current) void api.cancelGithubLogin(current).catch(() => undefined);
    };
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    setLoading(true);
    void api.githubSettings(controller.signal).then((next) => {
      if (!controller.signal.aborted) setSettings(next);
    }).catch(() => {
      if (!controller.signal.aborted) {
        setSettings(null);
        setError("Could not check the GitHub CLI connection. Try Refresh.");
      }
    }).finally(() => {
      if (!controller.signal.aborted) setLoading(false);
    });
    return () => controller.abort();
  }, [revision]);

  useEffect(() => {
    if (!job || busy === "cancel") return;
    const controller = new AbortController();
    let timer: number;
    const finish = () => {
      activeJob.current = null;
      setJob(null);
      setDevice(null);
    };
    const poll = async () => {
      try {
        const result = await api.githubLogin(job, controller.signal);
        if (controller.signal.aborted || activeJob.current !== job) return;
        if (result.status === "starting" || result.status === "pending") {
          setError("");
          setDevice(result);
        } else {
          finish();
          if (result.status === "connected") {
            setError("");
            setNotice("Signed in to GitHub CLI.");
            refresh((value) => value + 1);
          } else if (result.status === "failed") {
            setError("GitHub sign-in failed or expired. Start again for a new code.");
          } else {
            setNotice("GitHub sign-in cancelled.");
          }
          return;
        }
      } catch (cause) {
        if (controller.signal.aborted || activeJob.current !== job) return;
        if (cause instanceof ApiError && [401, 403, 404, 410].includes(cause.status)) {
          finish();
          setError("This sign-in attempt is unavailable. Start again for a new code.");
          return;
        }
        setError("Could not check GitHub sign-in. Retrying…");
      }
      timer = window.setTimeout(() => void poll(), POLL_MS);
    };
    void poll();
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, [job, busy]);

  useEffect(() => {
    if (!settings?.agents.revocation_pending) return;
    const controller = new AbortController();
    let timer: number;
    const poll = async () => {
      let pending = true;
      try {
        const next = await api.githubSettings(controller.signal);
        if (controller.signal.aborted) return;
        setSettings(next);
        pending = next.agents.revocation_pending;
      } catch {
        if (controller.signal.aborted) return;
      }
      if (pending) timer = window.setTimeout(() => void poll(), POLL_MS);
    };
    timer = window.setTimeout(() => void poll(), POLL_MS);
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, [settings?.agents.revocation_pending]);

  const run = async (operation: NonNullable<typeof busy>, action: () => Promise<void>) => {
    setError("");
    setNotice("");
    setBusy(operation);
    try {
      await action();
    } catch (cause) {
      if (live.current) setError(cause instanceof ApiError ? cause.message : "Could not complete the GitHub action. Try again.");
    } finally {
      if (live.current) setBusy(null);
    }
  };

  const start = () => run("start", async () => {
    const next = await api.startGithubLogin();
    if (!live.current) {
      await api.cancelGithubLogin(next);
      return;
    }
    activeJob.current = next;
    setDevice({ status: "starting", code: null });
    setJob(next);
  });

  const cancel = (current: GitHubLoginTicket) => run("cancel", async () => {
    await api.cancelGithubLogin(current);
    if (!live.current) return;
    if (activeJob.current === current) activeJob.current = null;
    setJob(null);
    setDevice(null);
    setNotice("GitHub sign-in attempt closed.");
    refresh((value) => value + 1);
  });

  const apply = () => {
    const action = confirmation;
    setConfirmation(null);
    if (action === "setup") return run("setup", async () => {
      await api.setupGithubGit();
      if (live.current) setNotice("GitHub and Gist HTTPS credential helpers configured for the backend OS user.");
    });
    if (action) return run("agents", async () => {
      const agents = await api.setGithubAgentAccess(action === "enable");
      if (live.current) setSettings((current) => current ? { ...current, agents } : current);
    });
  };

  const connected = settings?.status === "connected";
  const canConnect = settings?.status === "signed_out" || settings?.status === "unavailable";
  const agentAccessEnabled = settings?.agents.enabled ?? false;
  const locked = loading || busy !== null || Boolean(job) || Boolean(confirmation);
  const status = connected ? `Signed in as ${settings.login ?? "a GitHub account"}`
    : settings?.status === "missing" ? "GitHub CLI is missing on the backend. Install gh and refresh."
      : settings?.status === "signed_out" ? "GitHub CLI is signed out. Connect to browse your repositories."
        : settings?.status === "unavailable"
          ? "GitHub CLI couldn't verify the backend account. Reconnect if the saved sign-in expired, or check the backend's connection to GitHub and refresh."
          : "GitHub CLI status is unavailable.";
  const statusBadge = loading || !settings ? null
    : connected ? { label: "Connected", cls: "bg-pos-soft text-pos" }
      : settings.status === "missing" ? { label: "CLI missing", cls: "bg-warn-soft text-warn" }
        : settings.status === "unavailable" ? { label: "Unavailable", cls: "bg-warn-soft text-warn" }
          : { label: "Signed out", cls: "bg-elevated text-ink-muted" };

  return <div className="space-y-3.5 text-xs">
    <section className="settings-card space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg border border-line bg-inset text-brand-ink" aria-hidden="true">
            <Github className="h-4 w-4" />
          </div>
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex flex-wrap items-center gap-1.5">
              <h3 className="settings-heading">GitHub CLI account</h3>
              {statusBadge && (
                <span className={`inline-flex items-center rounded-full px-2 py-0.5 text-xs font-medium ${statusBadge.cls}`}>
                  {statusBadge.label}
                </span>
              )}
              <HelpBubble topic="GitHub CLI account">{CREDENTIAL_DETAILS}</HelpBubble>
            </div>
            {loading && !settings ? <LoadingRows label="Checking GitHub CLI" rows={2} />
              : <p className={`break-words text-xs ${connected ? "text-ink" : "text-ink-soft"}`} role="status">{status}</p>}
          </div>
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-2">
          {canConnect && !job && (
            <button type="button" className="mh-btn-primary" disabled={locked} onClick={() => void start()}>
              {busy === "start" && <RefreshCw className="h-3.5 w-3.5 motion-safe:animate-spin" aria-hidden="true" />}
              Connect to GitHub
            </button>
          )}
          <button type="button" className="settings-button" disabled={locked} onClick={() => { setError(""); refresh((value) => value + 1); }}>
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "motion-safe:animate-spin" : ""}`} aria-hidden="true" /> Refresh
          </button>
        </div>
      </div>

      {job && (
        <div className="space-y-2.5 rounded-lg border border-line bg-inset p-3">
          {device?.status === "pending" && device.code ? (
            <>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <p className="text-xs text-ink-muted">Open GitHub and enter this one-time code.</p>
                <button type="button" className="settings-button" disabled={busy === "cancel"} onClick={() => void cancel(job)}>Cancel sign-in</button>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <code className="select-text rounded-md border border-line bg-panel px-2.5 py-1 font-mono text-sm font-semibold tracking-wider text-ink">{device.code}</code>
                <button type="button" className="settings-button" onClick={() => {
                  const code = device.code;
                  if (code) void copyPlainText(code).then(() => setNotice("One-time code copied.")).catch(() => setError("Could not copy the one-time code."));
                }}><Copy className="h-3.5 w-3.5" aria-hidden="true" /> Copy code</button>
                <a className="mh-btn-primary" href={DEVICE_URL} target="_blank" rel="noopener noreferrer">
                  Open GitHub <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
                </a>
              </div>
            </>
          ) : (
            <div className="flex flex-wrap items-center justify-between gap-2">
              <p className="text-xs text-ink-muted" role="status">Waiting for a one-time code…</p>
              <button type="button" className="settings-button" disabled={busy === "cancel"} onClick={() => void cancel(job)}>Cancel sign-in</button>
            </div>
          )}
        </div>
      )}

      {connected && !job && (
        <div className="border-t border-line pt-2">
          <Disclosure label="Switch or sign out" contentClassName="mt-2 space-y-2">
            <p className="text-xs text-ink-muted">
              Run as the backend OS user, then select Refresh. This also affects other tools using that GitHub CLI account.
            </p>
            <div className="space-y-1.5">
              {[SWITCH_COMMAND, LOGOUT_COMMAND].map((command) => (
                <div key={command} className="flex items-center justify-between gap-2 rounded-md border border-line bg-inset px-2.5 py-1.5">
                  <code className="min-w-0 overflow-x-auto whitespace-nowrap select-text font-mono text-xs text-ink-soft">{command}</code>
                  <button
                    type="button"
                    aria-label={`Copy ${command}`}
                    className="inline-flex h-6 shrink-0 items-center gap-1 rounded px-1.5 text-xs font-medium text-ink-muted transition-colors hover:bg-hover hover:text-ink"
                    onClick={() => void copyPlainText(command).then(() => setNotice("Command copied.")).catch(() => setError("Could not copy the command."))}
                  >
                    <Copy className="h-3 w-3" aria-hidden="true" />
                    <span>Copy</span>
                  </button>
                </div>
              ))}
            </div>
          </Disclosure>
        </div>
      )}
    </section>

    <section className="overflow-hidden rounded-lg border border-line bg-elevated/50 divide-y divide-line">
      <div>
        <div className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-3">
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex items-center gap-1">
              <h3 className="settings-heading">Agent access</h3>
              <HelpBubble topic="Agent access">
                {remote ? (
                  <>
                    <p>Applies across the deployment to eligible unrestricted agents in container-local workspaces, including private repositories and writes.</p>
                    <p>Turning access off may stop running agent services. Credentials copied elsewhere can still work until expiry or revocation in GitHub. SSH workspaces use the SSH host’s environment.</p>
                  </>
                ) : (
                  <p>Native agents run with the backend OS user’s permissions. SSH workspaces use the SSH host’s environment.</p>
                )}
              </HelpBubble>
            </div>
            <p id={scope} className="text-xs text-ink-muted">
              {remote
                ? "Allow unrestricted container agents to use this account’s GitHub permissions."
                : "Native agents use the backend OS user’s permissions; SSH workspaces use the SSH host."}
            </p>
            {remote && !loading && !settings?.agents.available && (
              <p className="text-xs text-ink-muted">Container agent access is unavailable.</p>
            )}
            {remote && settings?.agents.revocation_pending && (
              <p role="status" className="text-xs text-warn">Access is off. Waiting for existing agent services to stop…</p>
            )}
          </div>
          {remote && (
            <button
              type="button"
              role="switch"
              aria-label="Allow container agents to use GitHub"
              aria-checked={agentAccessEnabled}
              aria-describedby={scope}
              disabled={locked || !settings?.agents.available || settings.agents.revocation_pending || (!connected && !agentAccessEnabled)}
              onClick={() => { setNotice(""); setConfirmation(agentAccessEnabled ? "disable" : "enable"); }}
              className={`relative inline-flex h-[18px] w-8 shrink-0 items-center rounded-full transition-colors disabled:opacity-45 ${
                agentAccessEnabled ? "bg-brand hover:bg-brand-hover" : "bg-line-strong hover:bg-ink-muted/60"
              }`}
            >
              <span
                aria-hidden="true"
                className={`h-3.5 w-3.5 rounded-full bg-white shadow-xs transition-transform ${
                  agentAccessEnabled ? "translate-x-[16px]" : "translate-x-[2px]"
                }`}
              />
            </button>
          )}
        </div>
        {remote && (confirmation === "enable" || confirmation === "disable") && (
          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line bg-inset/65 px-3.5 py-2.5 text-xs">
            <span className="text-ink-soft">
              {confirmation === "enable"
                ? "Grants deployment-wide access (including private repos and writes) to eligible unrestricted agents."
                : "May stop active agent services. Copied credentials can still work until expired or revoked in GitHub."}
            </span>
            <div className="flex shrink-0 flex-wrap items-center gap-2">
              <button type="button" className="settings-button" onClick={() => setConfirmation(null)}>Cancel</button>
              <button type="button" className="mh-btn-primary" onClick={() => void apply()}>
                {confirmation === "enable" ? "Enable agent access" : "Turn off agent access"}
              </button>
            </div>
          </div>
        )}
      </div>
    </section>

    <AdvancedSettings section="github" count={1} reveal={confirmation === "setup"}>
      <div>
        <div className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-3">
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex items-center gap-1">
              <h3 className="settings-heading">Git HTTPS credential helpers</h3>
              <HelpBubble topic="Git HTTPS credential helpers">
                Configures GitHub CLI as the global HTTPS credential helper for GitHub and Gist for the backend OS user. Other Git commands run by that user are affected too.
              </HelpBubble>
            </div>
            <p className="text-xs text-ink-muted">Use GitHub CLI as the global HTTPS credential helper for GitHub and Gist.</p>
          </div>
          {confirmation !== "setup" && (
            <button type="button" className="settings-button shrink-0" disabled={!connected || locked} onClick={() => { setNotice(""); setConfirmation("setup"); }}>
              {busy === "setup" ? "Configuring…" : "Configure Git HTTPS"}
            </button>
          )}
        </div>
        {confirmation === "setup" && (
          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line bg-inset/65 px-3.5 py-2.5 text-xs">
            <span className="text-ink-soft">Applies globally for the backend OS user and affects other Git commands.</span>
            <div className="flex shrink-0 flex-wrap items-center gap-2">
              <button type="button" className="settings-button" onClick={() => setConfirmation(null)}>Cancel</button>
              <button type="button" className="mh-btn-primary" onClick={() => void apply()}>Apply Git HTTPS helpers</button>
            </div>
          </div>
        )}
      </div>

    </AdvancedSettings>
    {notice && (
      <p role="status" className="flex items-center gap-2 rounded-lg border border-pos/30 bg-pos-soft/60 px-3 py-2 text-xs text-pos">
        <Check className="h-4 w-4 shrink-0" aria-hidden="true" />
        <span>{notice}</span>
      </p>
    )}
    {error && (
      <p role="alert" className="break-words rounded-lg border border-neg/30 bg-neg-soft/60 px-3 py-2 text-xs text-neg">
        {error}
      </p>
    )}
  </div>;
}
