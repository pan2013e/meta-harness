import { Button } from "../common/Button";
import { AdvancedSettings } from "../common/AdvancedSettings";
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
      <h3 className="settings-heading">Passkeys</h3>
      {!passkeyOrigin() ? <p className="text-sm text-ink-muted">Open your remote HTTPS hostname to manage its passkeys.</p> : error ? <p role="alert" className="text-sm">{error} <Button size="sm" onClick={() => refresh(v => v + 1)}>Retry</Button></p>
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
          <Button size="sm" icon={Trash2} disabled={busy} aria-label={"Remove " + keyName(key)}
            onClick={() => { setToken(""); setRemoving(key); }}>Remove</Button>
        </div>
        {removing?.id === key.id && <div className="space-y-2 rounded-lg bg-inset p-3">
          <p className="text-sm">Verify your identity to remove {keyName(key)}.</p>
          {capable && <Button size="sm" disabled={busy} onClick={() => void run(() => remove(key))}>Verify with a passkey</Button>}
          <AdvancedSettings label="Use pairing token instead">
          <form className="flex flex-wrap gap-2" onSubmit={e => { e.preventDefault(); void run(() => remove(key, token.trim())); }}>
            <input className="mh-input w-auto flex-1" type="password" autoComplete="off"
              placeholder="Pairing token" aria-label="Pairing token for removal" value={token} onChange={e => setToken(e.target.value)} />
            <Button size="sm" type="submit" disabled={busy || !token.trim()}>Remove with token</Button>
            <Button size="sm" disabled={busy} onClick={() => { setRemoving(null); setToken(""); }}>Cancel</Button>
          </form>
          </AdvancedSettings>
        </div>}
      </div>)}
      {capable && !verifyEnrollment && <form className="flex flex-wrap gap-2 border-t border-line pt-3" onSubmit={e => { e.preventDefault(); void run(enroll); }}>
        <input aria-label="New passkey name" placeholder="Passkey name (optional)" maxLength={64} value={name} onChange={e => setName(e.target.value)}
          className="mh-input w-auto flex-1" />
        <Button variant="primary" size="sm" type="submit" disabled={busy}>Add passkey</Button>
      </form>}
      {verifyEnrollment && <div className="space-y-2 rounded-lg bg-inset p-3">
        <p className="text-sm">Verify this login before adding a passkey.</p>
        {capable && keys.length > 0 && <Button size="sm" disabled={busy}
          onClick={() => void run(() => verify())}>Verify with an existing passkey</Button>}
        <AdvancedSettings label="Use pairing token instead">
        <form className="flex flex-wrap gap-2" onSubmit={e => { e.preventDefault(); void run(() => verify(enrollmentToken.trim())); }}>
          <input type="password" autoComplete="off" aria-label="Pairing token for enrollment" placeholder="Pairing token"
            className="mh-input w-auto flex-1"
            value={enrollmentToken} onChange={e => setEnrollmentToken(e.target.value)} />
          <Button size="sm" type="submit" disabled={busy || !enrollmentToken.trim()}>Verify with token</Button>
          <Button size="sm" disabled={busy} onClick={() => { setVerifyEnrollment(false); setEnrollmentToken(""); }}>Cancel</Button>
        </form>
        </AdvancedSettings>
      </div>}
    </section>
    <DeviceSessions />
    <Button size="sm" disabled={busy}
      onClick={() => void run(async () => { await api.logout(); window.location.reload(); })}>Log out</Button>
  </div>;
}
