import { useEffect, useState } from "react";
import { ArrowRight, Fingerprint, KeyRound, Loader2, LockKeyhole } from "lucide-react";
import { api, ApiError, supportsPasskeys } from "../api/client";
import { Checkbox } from "./common/FormControls";
import { useAppStore } from "../store/useAppStore";

export function SignIn({ remote, onConnected }: { remote: boolean; onConnected: () => Promise<void> }) {
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState<"token" | "passkey" | "recovery" | null>(null);
  const passkeyOnly = useAppStore(state => remote && state.passkeyOnly);
  const recover = useAppStore(state => remote ? state.registerReplacement : null);
  const [registered, setRegistered] = useState(false);
  const [error, setError] = useState("");
  const [remember, setRemember] = useState(false);
  const [location, setLocation] = useState<[number, number]>();
  const [locating, setLocating] = useState(false);
  const [retryAt, setRetryAt] = useState(0);
  const [now, setNow] = useState(Date.now);
  const remaining = Math.max(0, Math.ceil((retryAt - now) / 1000));
  useEffect(() => {
    if (!retryAt) return;
    const timer = window.setInterval(() => {
      const time = Date.now(); setNow(time);
      if (time >= retryAt) setRetryAt(0);
    }, 1000);
    return () => clearInterval(timer);
  }, [retryAt]);
  const reconnect = !remote && window.metaHarnessDesktop?.reconnect;
  const passkeys = remote && supportsPasskeys();

  const connect = async (method: "token" | "passkey" | "recovery") => {
    if (busy || remaining || (method === "token" && !reconnect && !token.trim())) return;
    setBusy(method);
    setError("");
    try {
      if (method === "recovery") {
        if (!recover) return;
        await recover();
        useAppStore.setState({ registerReplacement: null });
        setRegistered(true);
        return;
      }
      const device = { remember, time_zone: Intl.DateTimeFormat().resolvedOptions().timeZone,
        approximate_location: location, ipad: navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1 };
      if (method === "passkey") await api.loginWithPasskey(device);
      else if (reconnect) await reconnect();
      else if (remote) await api.createAuthSession(token.trim(), device);
      else await api.createAuthSession(token.trim());
      setToken("");
      await onConnected();
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 429 && cause.retryAfter > 0) {
        const time = Date.now(); setNow(time); setRetryAt(time + cause.retryAfter * 1000);
      } else setError(cause instanceof Error ? cause.message : "Could not connect to the server.");
    } finally { setBusy(null); }
  };

  return <main className="sign-in flex min-h-0 flex-1 overflow-auto px-5 py-8">
    <section className="sign-in-card relative m-auto w-full max-w-[410px] rounded-lg border border-line-strong bg-panel p-6 sm:p-9">
      <div className="mb-8 flex items-center gap-3">
        <img src="/meta-harness.svg" alt="" className="h-10 w-10" />
        <span className="text-base font-semibold tracking-tight text-ink">Meta-Harness</span>
      </div>
      <h1 className="text-2xl font-semibold tracking-tight text-ink">{recover ? "Recover your workspace" : reconnect ? "Reconnect to your workspace" : "Sign in to your workspace"}</h1>
      <p className="mt-2 flex items-center gap-2 break-all text-sm text-ink-muted">
        <LockKeyhole size={14} aria-hidden="true" />{reconnect ? "Local desktop session" : window.location.host}
      </p>
      {passkeyOnly && !passkeys && <p role="alert" className="mt-5 text-sm text-neg">
        Open this HTTPS address in a browser that supports passkeys.
      </p>}
      {recover && passkeys && <>
        <p className="mt-5 text-sm leading-relaxed text-ink-soft">
          This link expires ten minutes after it was issued. Registering a new passkey disables the previous passkeys for this address. You’ll sign in separately.
        </p>
        <button type="button" className="sign-in-primary mt-5" disabled={!!busy || remaining > 0}
          onClick={() => void connect("recovery")}>
          {busy ? <Loader2 size={18} className="animate-spin" /> : <Fingerprint size={19} />}
          Register replacement passkey
        </button>
        <button type="button" className="sign-in-secondary mt-3" disabled={!!busy}
          onClick={() => { setError(""); useAppStore.setState({ registerReplacement: null }); }}>Back to sign-in</button>
      </>}
      {registered && <p role="status" className="mt-5 text-sm text-pos">Passkey registered. Sign in with your new passkey.</p>}
      {remote && !recover && <div className="mt-5 space-y-2 text-sm text-ink-soft">
        {window.location.protocol === "https:" && <label className="flex cursor-pointer items-center gap-2"><Checkbox checked={remember} onChange={setRemember} />
          Remember this device for 30 days</label>}
        {navigator.geolocation && <button type="button" className="text-xs text-ink-muted underline underline-offset-2" disabled={locating}
          onClick={() => {
            if (location) { setLocation(undefined); return; }
            setLocating(true);
            navigator.geolocation.getCurrentPosition(pos => {
              setLocation([Math.round(pos.coords.latitude), Math.round(pos.coords.longitude)]); setLocating(false);
            }, () => { setLocating(false); setError("Location unavailable. You can still sign in."); },
            { maximumAge: 300000, timeout: 7000 });
          }}>{locating ? "Getting location…" : location ? "Remove approximate location" : "Include approximate location"}</button>}
      </div>}
      {passkeys && !recover && <>
        <button type="button" disabled={!!busy || remaining > 0} className="sign-in-primary mt-7"
          onClick={() => void connect("passkey")}>
          {busy === "passkey" ? <Loader2 className="animate-spin" size={18} /> : <Fingerprint size={19} />}
          Sign in with a passkey
        </button>
        {!passkeyOnly && <div className="my-5 flex items-center gap-3 text-xs text-ink-muted"><hr className="grow border-line" />or pair this browser<hr className="grow border-line" /></div>}
      </>}
      {!passkeyOnly && <form className={passkeys ? "space-y-3" : "mt-7 space-y-3"} onSubmit={e => { e.preventDefault(); void connect("token"); }}>
        {!reconnect && <label className="block text-sm font-medium text-ink-soft">Pairing token
          <span className="mt-2 flex items-center gap-2 rounded-lg border border-line-strong bg-inset px-3 focus-within:border-brand">
            <KeyRound size={16} className="shrink-0 text-ink-muted" aria-hidden="true" />
            <input type="password" aria-label="Remote access token" autoComplete="off" enterKeyHint="go"
              placeholder="Token from the server" value={token} onChange={e => setToken(e.target.value)}
              className="min-w-0 flex-1 bg-transparent py-3 text-base font-normal outline-none" />
          </span>
        </label>}
        <button type="submit" disabled={!!busy || remaining > 0 || (!reconnect && !token.trim())}
          className={passkeys ? "sign-in-secondary" : "sign-in-primary"}>
          {reconnect ? "Reconnect" : "Connect"}{busy === "token" ? <Loader2 size={16} className="animate-spin" /> : <ArrowRight size={16} />}
        </button>
      </form>}
      {error && <p role="alert" className="mt-4 text-sm leading-relaxed text-neg">{error}</p>}
      {remaining > 0 && <p className="mt-4 text-sm text-warn">Too many attempts. Try again in {Math.floor(remaining / 60)}m {remaining % 60}s.</p>}
    </section>
  </main>;
}
