import { useEffect, useId, useRef, useState } from "react";
import { Check, Copy, ExternalLink, Github, RefreshCw } from "lucide-react";
import { api, ApiError } from "../../api/client";
import { copyPlainText } from "../../desktop";
import type { GitHubLoginStatus, GitHubLoginTicket, GitHubSettings as Settings } from "../../types/api";
import { useAppStore } from "../../store/useAppStore";

const DEVICE_URL = "https://github.com/login/device";
const POLL_MS = 1200;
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
  const locked = loading || busy !== null || Boolean(job) || Boolean(confirmation);
  const status = loading ? "Checking GitHub CLI…" : connected ? `Signed in as ${settings.login ?? "a GitHub account"}`
    : settings?.status === "missing" ? "GitHub CLI is missing on the backend. Install gh and refresh."
      : settings?.status === "signed_out" ? "GitHub CLI is signed out. Connect to browse your repositories."
        : settings?.status === "unavailable"
          ? "GitHub CLI couldn't verify the backend account. Reconnect if the saved sign-in expired, or check the backend's connection to GitHub and refresh."
          : "GitHub CLI status is unavailable.";

  return <div className="space-y-4">
    <section className="settings-card space-y-3 text-sm">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <Github className="h-4 w-4 shrink-0 text-brand-ink" aria-hidden="true" />
          <h3 className="settings-heading">GitHub CLI account</h3>
        </div>
        <button type="button" className="settings-button" disabled={locked} onClick={() => { setError(""); refresh((value) => value + 1); }}>
          <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" /> Refresh
        </button>
      </div>
      <p className="break-words text-ink" role="status">{status}</p>
      <p className="text-xs text-ink-muted">{CREDENTIAL_DETAILS}</p>
      {connected && <p className="text-xs text-ink-muted">
        To switch accounts or sign out, run <code className="select-text">gh auth switch --hostname github.com</code> or{" "}
        <code className="select-text">gh auth logout --hostname github.com</code> as the backend OS user, then select Refresh here.
        Other tools using that shared GitHub CLI account are affected too.
      </p>}
      {canConnect && !job &&
        <button type="button" className="settings-button" disabled={locked} onClick={() => void start()}>
          {busy === "start" && <RefreshCw className="h-3.5 w-3.5 motion-safe:animate-spin" aria-hidden="true" />}
          Connect to GitHub
        </button>}
      {job && <div className="space-y-2 rounded-lg border border-line bg-inset p-3">
        {device?.status === "pending" && device.code ? <>
          <p className="text-xs text-ink-muted">Open GitHub and enter this one-time code.</p>
          <div className="flex flex-wrap items-center gap-2">
            <code className="select-text rounded bg-panel px-2 py-1 text-sm font-semibold tracking-wide">{device.code}</code>
            <button type="button" className="settings-button" onClick={() => {
              const code = device.code;
              if (code) void copyPlainText(code).then(() => setNotice("One-time code copied.")
              ).catch(() => setError("Could not copy the one-time code."));
            }}><Copy className="h-3.5 w-3.5" aria-hidden="true" /> Copy code</button>
            <a className="settings-button" href={DEVICE_URL} target="_blank" rel="noopener noreferrer">
              Open GitHub <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
            </a>
          </div>
        </> : <p className="text-xs text-ink-muted" role="status">Waiting for a one-time code…</p>}
        <button type="button" className="settings-button" disabled={busy === "cancel"} onClick={() => void cancel(job)}>Cancel sign-in</button>
      </div>}
    </section>

    <section className="settings-card space-y-2 text-xs">
      <h3 className="settings-heading">Git HTTPS credential helpers</h3>
      <p className="text-ink-muted">Configure GitHub CLI as the global HTTPS credential helper for GitHub and Gist for the backend OS user. This affects other Git commands run by that user.</p>
      {confirmation === "setup" ? <div className="flex flex-wrap items-center gap-2">
        <button type="button" className="settings-button" onClick={() => void apply()}>Apply Git HTTPS helpers</button>
        <button type="button" className="settings-button" onClick={() => setConfirmation(null)}>Cancel</button>
      </div> : <button type="button" className="settings-button" disabled={!connected || locked} onClick={() => { setNotice(""); setConfirmation("setup"); }}>
        {busy === "setup" ? "Configuring…" : "Configure Git HTTPS"}
      </button>}
    </section>

    <section className="settings-card space-y-2 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="settings-heading">Agent access</h3>
        {remote && <button type="button" role="switch" aria-label="Allow container agents to use GitHub"
          aria-checked={settings?.agents.enabled ?? false} aria-describedby={scope}
          className="settings-button" disabled={locked || !settings?.agents.available || settings.agents.revocation_pending || (!connected && !settings.agents.enabled)}
          onClick={() => { setNotice(""); setConfirmation(settings?.agents.enabled ? "disable" : "enable"); }}>
          <span aria-hidden="true" className={`relative inline-flex h-4 w-7 shrink-0 items-center rounded-full border ${settings?.agents.enabled ? "border-brand bg-brand" : "border-line-strong bg-inset"}`}>
            <span className={`h-2.5 w-2.5 rounded-full ${settings?.agents.enabled ? "translate-x-3.5 bg-white" : "translate-x-0.5 bg-ink-muted"}`} />
          </span>
          <span aria-hidden="true">{settings?.agents.enabled ? "On" : "Off"}</span>
        </button>}
      </div>
      {remote ? <>
        <p id={scope} className="text-ink-muted">This applies across the deployment to eligible unrestricted agents in container-local workspaces. Agents can use the signed-in account’s permissions, including private repositories and writes.</p>
        <p className="text-ink-muted">Turning access off may stop agent services. Credentials copied elsewhere can still work until expiry or revocation in GitHub. SSH workspaces use the SSH host’s environment.</p>
        {!loading && !settings?.agents.available && <p className="text-ink-muted">Container agent access is unavailable.</p>}
        {settings?.agents.revocation_pending && <p role="status" className="text-warn">Access is off. Waiting for existing agent services to stop…</p>}
        {(confirmation === "enable" || confirmation === "disable") && <div className="flex flex-wrap items-center gap-2">
          <button type="button" className="settings-button" onClick={() => void apply()}>{confirmation === "enable" ? "Enable agent access" : "Turn off agent access"}</button>
          <button type="button" className="settings-button" onClick={() => setConfirmation(null)}>Cancel</button>
        </div>}
      </> : <p className="text-ink-muted">Native agents run with the backend OS user’s permissions. SSH workspaces use the SSH host’s environment.</p>}
    </section>

    {notice && <p role="status" className="flex items-center gap-2 text-xs text-pos"><Check className="h-4 w-4 shrink-0" aria-hidden="true" /> {notice}</p>}
    {error && <p role="alert" className="break-words text-xs text-neg">{error}</p>}
  </div>;
}
