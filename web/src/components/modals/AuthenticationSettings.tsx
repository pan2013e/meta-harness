import { useEffect, useState } from "react";
import { Fingerprint, Trash2 } from "lucide-react";
import { DeviceSessions } from "./DeviceSessions";
import { LoadingRows } from "../common/LoadingRows";
import { api, ApiError, passkeyOrigin, supportsPasskeys, type PasskeySummary } from "../../api/client";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";

const keyName = (key: PasskeySummary) => key.label || `Passkey · ${key.id.slice(-8)}`;

export function AuthenticationSettings() {
  const [keys, setKeys] = useState<PasskeySummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [revision, refresh] = useState(0);
  const [busy, setBusy] = useState(false);
  const [name, setName] = useState("");
  const [verifyEnrollment, setVerifyEnrollment] = useState(false);
  const [enrollmentToken, setEnrollmentToken] = useState("");
  const [removing, setRemoving] = useState<PasskeySummary | null>(null);
  const [token, setToken] = useState("");
  const capable = supportsPasskeys();

  useEffect(() => {
    if (!passkeyOrigin()) { setLoading(false); return; }
    const controller = new AbortController();
    setError("");
    setLoading(true);
    void api.passkeys(controller.signal).then(({ passkeys }) => {
      if (!controller.signal.aborted) setKeys(passkeys);
    }).catch((cause) => {
      if (!controller.signal.aborted) setError(cause instanceof Error ? cause.message : "Could not load passkeys.");
    }).finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [revision]);

  async function run(action: () => Promise<void>) {
    setBusy(true);
    try { await action(); } catch (cause) { reportInAppError(cause); } finally { setBusy(false); }
  }
  async function remove(key: PasskeySummary, pairingToken?: string) {
    await api.removePasskey(key.id, pairingToken);
    setToken("");
    setRemoving(null);
    refresh((v) => v + 1);
    notifyInApp("Passkey removed.", "success");
  }
  async function enroll() {
    try { await api.registerPasskey(name.trim()); }
    catch (e) {
      if (e instanceof ApiError && e.status === 428) { setVerifyEnrollment(true); return; }
      throw e;
    }
    setName(""); refresh(v => v + 1); notifyInApp("Passkey added.", "success");
  }
  async function verify(token?: string) {
    await api.verifyLogin(token);
    setEnrollmentToken(""); setVerifyEnrollment(false);
    notifyInApp("Identity verified. You can now add the passkey.", "success");
  }

  return <div className="space-y-4">
    <section className="settings-card space-y-3">
      <h2 className="settings-heading">Passkeys</h2>
      {!passkeyOrigin() ? <p className="text-sm text-ink-muted">Open your remote HTTPS hostname to manage its passkeys.</p> : error ? <p role="alert" className="text-sm">{error} <button className="settings-button" onClick={() => refresh(v => v + 1)}>Retry</button></p>
        : loading ? <LoadingRows label="Loading passkeys" rows={2} />
        : !keys.length && <p className="text-sm text-ink-muted">No passkeys registered for this address.</p>}
      {keys.map(key => <div key={key.id} className="space-y-3 border-t border-line pt-3">
        <div className="flex items-center gap-2">
          <Fingerprint className="h-5 w-5 shrink-0 text-brand-ink" aria-hidden="true" />
          <div className="min-w-0 flex-1">
            <p className="break-words text-sm font-medium">{keyName(key)}
              {key.label && <span className="ml-2 font-mono text-xs text-ink-muted">{key.id.slice(-8)}</span>}
            </p>
            <p className="text-xs text-ink-muted">{key.last_used_at ? "Last used " + new Date(key.last_used_at * 1000).toLocaleDateString()
              : key.created_at ? "Added " + new Date(key.created_at * 1000).toLocaleDateString() : "Previously registered"}</p>
          </div>
          <button type="button" disabled={busy} className="settings-button" aria-label={"Remove " + keyName(key)}
            onClick={() => { setToken(""); setRemoving(key); }}><Trash2 className="h-4 w-4" />Remove</button>
        </div>
        {removing?.id === key.id && <div className="space-y-2 rounded-lg bg-inset p-3">
          <p className="text-sm">Verify your identity to remove {keyName(key)}.</p>
          {capable && <button className="settings-button" disabled={busy} onClick={() => void run(() => remove(key))}>Verify with a passkey</button>}
          <AdvancedSettings label="Use pairing token instead" section="authentication-token">
          <form className="flex flex-wrap gap-2" onSubmit={e => { e.preventDefault(); void run(() => remove(key, token.trim())); }}>
            <input className="min-w-0 flex-1 rounded-lg border border-line bg-panel px-2 py-1 text-sm" type="password" autoComplete="off"
              placeholder="Pairing token" aria-label="Pairing token for removal" value={token} onChange={e => setToken(e.target.value)} />
            <button className="settings-button" disabled={busy || !token.trim()}>Remove with token</button>
            <button type="button" className="settings-button" disabled={busy} onClick={() => { setRemoving(null); setToken(""); }}>Cancel</button>
          </form>
          </AdvancedSettings>
        </div>}
      </div>)}
      {capable && !verifyEnrollment && <form className="flex flex-wrap gap-2 border-t border-line pt-3" onSubmit={e => { e.preventDefault(); void run(enroll); }}>
        <input aria-label="New passkey name" placeholder="Passkey name (optional)" maxLength={64} value={name} onChange={e => setName(e.target.value)}
          className="min-w-0 flex-1 rounded-lg border border-line bg-inset px-2 py-1 text-sm" />
        <button className="settings-button" disabled={busy}>Add passkey</button>
      </form>}
      {verifyEnrollment && <div className="space-y-2 rounded-lg bg-inset p-3">
        <p className="text-sm">Verify this login before adding a passkey.</p>
        {capable && keys.length > 0 && <button className="settings-button" disabled={busy}
          onClick={() => void run(() => verify())}>Verify with an existing passkey</button>}
        <AdvancedSettings label="Use pairing token instead" section="authentication-token">
        <form className="flex flex-wrap gap-2" onSubmit={e => { e.preventDefault(); void run(() => verify(enrollmentToken.trim())); }}>
          <input type="password" autoComplete="off" aria-label="Pairing token for enrollment" placeholder="Pairing token"
            className="min-w-0 flex-1 rounded-lg border border-line bg-panel px-2 py-1 text-sm"
            value={enrollmentToken} onChange={e => setEnrollmentToken(e.target.value)} />
          <button className="settings-button" disabled={busy || !enrollmentToken.trim()}>Verify with token</button>
          <button type="button" className="settings-button" disabled={busy} onClick={() => { setVerifyEnrollment(false); setEnrollmentToken(""); }}>Cancel</button>
        </form>
        </AdvancedSettings>
      </div>}
    </section>
    <DeviceSessions />
    <button type="button" className="settings-button" disabled={busy}
      onClick={() => void run(async () => { await api.logout(); window.location.reload(); })}>Log out</button>
  </div>;
}
import { AdvancedSettings } from "../common/AdvancedSettings";
