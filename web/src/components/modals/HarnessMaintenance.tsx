import { IconButton } from "../common/IconButton";
import { X } from "lucide-react";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { Button } from "../common/Button";
import { confirm } from "../common/confirm";
import { useEffect, useState, type ReactNode } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { HarnessCliVersion, HarnessOperation } from "../../types/api";

type VersionCheck = { version: HarnessCliVersion | null };
const operationLabels: Record<HarnessOperation["kind"], string> = {
  sign_in: "Profile sign-in",
  sign_out: "Profile sign-out",
  upgrade: "CLI upgrade",
  upgrade_wrapper: "ACP wrapper update",
};

function signInLinks(output: string): string[] {
  const trustedDomains = ["openai.com", "chatgpt.com", "google.com", "antigravity.google", "claude.com", "claude.ai", "anthropic.com"];
  return [...new Set(output.match(/https:\/\/[^\s<>"']+/g) ?? [])].flatMap((link) => {
    try {
      const url = new URL(link.replace(/[),;]+$/, ""));
      if (trustedDomains.some((domain) => url.hostname === domain || url.hostname.endsWith("."+domain))) {
        return [url.toString()];
      }
    } catch {
      // Partial terminal output may contain an unfinished URL.
    }
    return [];
  });
}

export function HarnessMaintenance({ adapterId, profile, signedIn, hasSavedProfile, offersSignIn, offersSignOut, offersDeviceCode, updates, header }: {
  adapterId: string;
  profile?: string | null;
  signedIn?: boolean;
  hasSavedProfile?: boolean;
  offersSignIn?: boolean;
  offersSignOut?: boolean;
  offersDeviceCode?: boolean;
  updates?: { displayName: string; check?: VersionCheck };
  header?: ReactNode;
}) {
  const imageManaged = useAppStore(s => s.remoteAccess);
  const checkedVersion = updates?.check;
  const showsUpdates = Boolean(updates);
  const [versionCheck, setVersionCheck] = useState(checkedVersion);
  useEffect(() => setVersionCheck(checkedVersion), [checkedVersion]);
  const version = versionCheck?.version;
  const [operation, setOperation] = useState<HarnessOperation | null>(null);
  const [working, setWorking] = useState<HarnessOperation["kind"] | "profile" | "cancel" | "code" | null>(null);
  const [signInMenu, setSignInMenu] = useState(false);
  const [code, setCode] = useState("");
  const selectProfile = useAppStore((state) => state.selectHarnessProfile);
  const running = operation?.status === "running";

  useEffect(() => {
    let active = true;
    void api.harnessOperation(adapterId).then(({ operation }) => {
      if (active) setOperation(current => current ?? operation);
    }).catch(() => undefined);
    return () => { active = false; };
  }, [adapterId]);

  useEffect(() => {
    if (!running) return;
    let active = true;
    let pending = false;
    const timer = window.setInterval(async () => {
      if (pending) return;
      pending = true;
      try {
        const { operation: next } = await api.harnessOperation(adapterId);
        if (!active) return;
        setOperation(next);
        if (next?.status === "failed") {
          notifyInApp(`${operationLabels[next.kind]} failed for @${adapterId}.`, "error");
        }
        if (next?.status === "completed") {
          notifyInApp(`${operationLabels[next.kind]} completed for @${adapterId}.`, "success");
          setCode("");
          if (showsUpdates && (next.kind === "upgrade" || next.kind === "upgrade_wrapper")) {
            void api.checkHarnessVersion(adapterId).then(setVersionCheck).catch((cause: unknown) => {
              setVersionCheck({ version: null });
              reportInAppError(cause);
            });
          }
          void useAppStore.getState().refreshQuotasLive();
        }
      } catch (cause) {
        if (active) reportInAppError(cause);
      } finally {
        pending = false;
      }
    }, 900);
    return () => { active = false; window.clearInterval(timer); };
  }, [adapterId, running, showsUpdates]);

  const run = async (kind: NonNullable<typeof working>, action: () => Promise<void>) => {
    setWorking(kind);
    try {
      await action();
    } catch (cause) {
      reportInAppError(cause);
    } finally {
      setWorking(null);
    }
  };

  const start = (kind: HarnessOperation["kind"], loginMode?: "device_code") => run(kind, async () => {
    setSignInMenu(false);
    const { operation } = await api.startHarnessOperation(adapterId, kind, loginMode);
    setCode("");
    setOperation(operation);
  });

  const accountOperation = operation?.kind === "sign_in" || operation?.kind === "sign_out";
  const visibleOperation = operation && (showsUpdates ? !accountOperation : accountOperation || running);
  if (showsUpdates ? !versionCheck && !visibleOperation : !offersSignIn && (imageManaged || !hasSavedProfile) && !running) return header ?? null;
  const switchAccount = async () => {
    if (offersDeviceCode) setSignInMenu(open => !open);
    else await start("sign_in");
  };
  const signOut = async () => {
    const scope = profile || imageManaged
      ? "Sign out of this separate profile on this machine."
      : "Sign out of the default CLI profile, including when you use the CLI in your terminal.";
    if (await confirm({
      title: "Sign out of this harness?",
      body: `${scope} Wait for running turns for @${adapterId} to finish first. This closes the harness’s saved connections. Chats stay saved.`,
      confirmLabel: "Sign out",
      tone: "danger",
    })) await start("sign_out");
  };
  const output = (operation?.output ?? "").replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "");
  const authorization = operation?.authorization_url;
  const links = operation?.kind === "sign_in" && running
    ? authorization
      ? operation.accepts_input ? signInLinks(authorization) : []
      : signInLinks(output.slice(0, output.lastIndexOf("\n") + 1))
    : [];

  return (
    <div className={updates ? "settings-inset text-xs" : "space-y-2 text-xs"}>
      {updates && <h4 className="text-sm font-medium">{updates.displayName}</h4>}
      {updates && version === null && <p className="text-xs text-neg">Version check failed</p>}
      <div className={header ? "grid min-w-0 items-start gap-2 sm:grid-cols-[minmax(0,1fr)_auto]" : "flex flex-wrap items-start gap-2"}>
        {header && <div className="min-w-0">{header}</div>}
        <div className="flex flex-wrap items-center gap-2">
        {offersSignIn && (
          <div className="relative" onBlur={(event) => {
            if (!event.currentTarget.contains(event.relatedTarget)) setSignInMenu(false);
          }} onKeyDown={(event) => {
            if (event.key === "Escape" && signInMenu) {
              event.stopPropagation();
              setSignInMenu(false);
              event.currentTarget.querySelector("button")?.focus();
            }
          }}>
            <Button variant={signedIn ? "secondary" : "primary"} size="sm" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11"
              loading={working === "sign_in" || (running && operation.kind === "sign_in")} disabled={running || working !== null}
              aria-expanded={offersDeviceCode ? signInMenu : undefined}
              onClick={() => signInMenu ? setSignInMenu(false) : void switchAccount()}>
              {signedIn ? "Switch account…" : imageManaged ? "Sign in" : "Sign in to separate profile"}
            </Button>
            {signInMenu && offersDeviceCode && (
              <div className="absolute left-0 z-10 mt-1 w-max min-w-full space-y-0.5 rounded-menu border border-line bg-panel p-1 shadow-xl">
                <Button variant="ghost" size="sm" className="w-full justify-start"
                  onClick={() => void start("sign_in")}>Sign in with browser</Button>
                <Button variant="ghost" size="sm" className="w-full justify-start"
                  onClick={() => void start("sign_in", "device_code")}>Use device code</Button>
              </div>
            )}
          </div>
        )}
        {signedIn && offersSignOut && (
          <Button variant="secondary" size="sm" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" loading={working === "sign_out" || (running && operation.kind === "sign_out")}
            disabled={working !== null || running} onClick={() => void signOut()}>Sign out</Button>
        )}
        {!imageManaged && hasSavedProfile && (
          <Button size="sm" loading={working === "profile"} disabled={working !== null || running}
            onClick={() => void run("profile", async () => {
              await selectProfile(adapterId, profile ? "default" : "separate");
              setOperation(null);
              notifyInApp(profile ? "Using the default CLI profile." : "Using the saved separate profile.", "success");
            })}>
            {profile ? "Use default CLI profile" : "Use saved separate profile"}
          </Button>
        )}
        {version && (
          <div className="w-full space-y-1 text-ink-muted">
            <div>CLI · Installed {version.installed ?? "unavailable"} · Published {version.published ?? "unavailable"}</div>
            {version.wrapper && <div>ACP wrapper · Installed {version.wrapper.installed ?? "unavailable"} · Published {version.wrapper.published ?? "unavailable"}</div>}
            {imageManaged ? <p>Replace the Docker image to update bundled versions.</p> :
              version.wrapper?.bundled_cli && <p>Updating this wrapper also updates its bundled Codex CLI.</p>}
          </div>
        )}
        {!imageManaged && version?.wrapper?.can_upgrade && (
          <Button size="sm" loading={working === "upgrade_wrapper" || (running && operation.kind === "upgrade_wrapper")}
            disabled={running || working !== null} onClick={() => void start("upgrade_wrapper")}>
            Update ACP wrapper
          </Button>
        )}
        {!imageManaged && version?.can_upgrade && (
          <Button size="sm" loading={working === "upgrade" || (running && operation.kind === "upgrade")}
            disabled={running || working !== null} onClick={() => void start("upgrade")}>
            Upgrade CLI
          </Button>
        )}
        </div>
      </div>
      {visibleOperation && (
        <div className="space-y-2 rounded-lg border border-line bg-inset px-2.5 py-2">
          <div className="flex items-center justify-between gap-2">
            <span role="status" className={operation.status === "failed" ? "text-neg" : "text-ink"}>
              {operationLabels[operation.kind]} · {operation.status}
            </span>
            {!running && <IconButton icon={X} label="Dismiss operation result" onClick={() => setOperation(null)} />}
            {running && <Button size="sm" loading={working === "cancel"} disabled={working !== null}
              onClick={() => void run("cancel", async () => { await api.cancelHarnessOperation(adapterId); })}>Cancel</Button>}
          </div>
          {links.map((link, index) => <a className="block text-brand-ink underline" key={link} href={link} target="_blank" rel="noreferrer noopener">
            {index === 0 ? "Open provider sign-in" : "Open alternate sign-in link"}
          </a>)}
          {authorization ? (
            <p className="text-ink-soft">{operation.accepts_input
              ? "Finish Google sign-in, then paste the authorization code or the full Antigravity callback URL."
              : "Verifying sign-in…"}</p>
          ) : output.trim() && <pre className="max-h-36 overflow-auto whitespace-pre-wrap break-all text-xs text-ink-soft">{output}</pre>}
          {running && operation.accepts_input && (
            <div className="flex gap-2">
              <input
                aria-label={authorization ? "Authorization code or callback URL" : "Provider authorization code"}
                type="password"
                autoComplete="off"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                value={code}
                onChange={(event) => setCode(event.target.value)}
                placeholder={authorization ? "Paste code or callback URL" : "Authorization code, if requested"}
                className="mh-input w-auto flex-1"
              />
              <Button size="sm" loading={working === "code"} disabled={!code.trim() || working !== null}
                onClick={() => void run("code", async () => {
                  await api.sendHarnessSignInInput(adapterId, code);
                  setCode("");
                  if (authorization) setOperation((current) => current ? { ...current, accepts_input: false } : current);
                })}>
                Submit code
              </Button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export function HarnessUpdates() {
  const probes = useAppStore(state => state.probes).filter(probe => probe.installed);
  const [checking, setChecking] = useState(false);
  const [versions, setVersions] = useState<Record<string, VersionCheck>>({});
  if (!probes.length) return null;
  const check = async () => {
    setChecking(true);
    const results = await Promise.allSettled(probes.map(probe => api.checkHarnessVersion(probe.adapter_id)));
    setVersions(Object.fromEntries(results.map((result, index) => [
      probes[index].adapter_id, result.status === "fulfilled" ? result.value : { version: null },
    ])));
    const failures = results.filter(result => result.status === "rejected").length;
    notifyInApp(failures ? `Version check failed for ${failures} of ${results.length} harnesses.` : "Harness version checks complete.",
      failures ? "error" : "success");
    setChecking(false);
  };
  return (
    <section className="space-y-2">
      <div className="flex flex-wrap gap-2">
        <Button size="sm" loading={checking} onClick={() => void check()}>
          {checking ? "Checking…" : "Check all CLIs and ACP wrappers"}
        </Button>
      </div>
      {probes.map(({ adapter_id, display_name }) => <HarnessMaintenance key={adapter_id} adapterId={adapter_id}
        updates={{ displayName: display_name, check: versions[adapter_id] }} />)}
    </section>
  );
}
