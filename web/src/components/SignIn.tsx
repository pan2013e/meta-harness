import { useState } from "react";
import { ArrowRight, Fingerprint, KeyRound, Loader2, LockKeyhole } from "lucide-react";
import { api, supportsPasskeys } from "../api/client";

export function SignIn({ remote, onConnected }: { remote: boolean; onConnected: () => Promise<void> }) {
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState<"token" | "passkey" | null>(null);
  const [error, setError] = useState("");
  const reconnect = !remote && window.metaHarnessDesktop?.reconnect;
  const passkeys = remote && supportsPasskeys();

  const connect = async (method: "token" | "passkey") => {
    if (busy || (method === "token" && !reconnect && !token.trim())) return;
    setBusy(method);
    setError("");
    try {
      if (method === "passkey") await api.loginWithPasskey();
      else if (reconnect) await reconnect();
      else await api.createAuthSession(token.trim());
      setToken("");
      await onConnected();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not connect to the server.");
    } finally { setBusy(null); }
  };

  return <main className="sign-in flex min-h-0 flex-1 overflow-auto px-5 py-8">
    <section className="sign-in-card relative m-auto w-full max-w-[410px] rounded-3xl border border-line-strong bg-panel p-6 sm:p-9">
      <div className="mb-8 flex items-center gap-3">
        <img src="/meta-harness.svg" alt="" className="h-10 w-10" />
        <span className="text-base font-semibold tracking-tight text-ink">Meta-Harness</span>
      </div>
      <h1 className="text-2xl font-semibold tracking-tight text-ink">{reconnect ? "Reconnect to your workspace" : "Sign in to your workspace"}</h1>
      <p className="mt-2 flex items-center gap-2 break-all text-sm text-ink-muted">
        <LockKeyhole size={14} aria-hidden="true" />{reconnect ? "Local desktop session" : window.location.host}
      </p>
      {passkeys && <>
        <button type="button" disabled={!!busy} className="sign-in-primary mt-7"
          onClick={() => void connect("passkey")}>
          {busy === "passkey" ? <Loader2 className="animate-spin" size={18} /> : <Fingerprint size={19} />}
          Sign in with a passkey
        </button>
        <div className="my-5 flex items-center gap-3 text-xs text-ink-muted"><hr className="grow border-line" />or pair this browser<hr className="grow border-line" /></div>
      </>}
      <form className={passkeys ? "space-y-3" : "mt-7 space-y-3"} onSubmit={e => { e.preventDefault(); void connect("token"); }}>
        {!reconnect && <label className="block text-sm font-medium text-ink-soft">Pairing token
          <span className="mt-2 flex items-center gap-2 rounded-xl border border-line-strong bg-inset px-3 focus-within:border-brand">
            <KeyRound size={16} className="shrink-0 text-ink-muted" aria-hidden="true" />
            <input type="password" aria-label="Remote access token" autoComplete="off" enterKeyHint="go"
              placeholder="Token from the server" value={token} onChange={e => setToken(e.target.value)}
              className="min-w-0 flex-1 bg-transparent py-3 text-base font-normal outline-none" />
          </span>
        </label>}
        <button type="submit" disabled={!!busy || (!reconnect && !token.trim())}
          className={passkeys ? "sign-in-secondary" : "sign-in-primary"}>
          {reconnect ? "Reconnect" : "Connect"}{busy === "token" ? <Loader2 size={16} className="animate-spin" /> : <ArrowRight size={16} />}
        </button>
      </form>
      {error && <p role="alert" className="mt-4 text-sm leading-relaxed text-neg">{error}</p>}
    </section>
  </main>;
}
