import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { JobPushEvent } from "../../types/api";
import { Checkbox } from "../common/FormControls";

const labels: Record<JobPushEvent, string> = {
  needs_review: "Ready for review",
  needs_approval: "Needs approval",
  failed: "Failed or timed out",
  skipped: "Skipped",
};
const supported = () => window.isSecureContext && "serviceWorker" in navigator && "PushManager" in window &&
  "Notification" in window;

export function MobileJobPushSettings() {
  const remote = useAppStore(state => state.remoteAccess);
  const [state, setState] = useState<{ public_key: string; events: JobPushEvent[] | null } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    if (!remote || !supported()) return;
    const controller = new AbortController();
    void api.jobPushStatus(controller.signal).then(info => {
      if (!controller.signal.aborted) setState(info);
    }).catch(() => { if (!controller.signal.aborted) setError("Could not load mobile push settings."); });
    return () => controller.abort();
  }, [remote]);

  if (!remote) return null;
  if (!supported()) return <p className="text-xs text-ink-muted">Mobile push needs a supported browser over HTTPS. On iPhone, open Meta-Harness from the Home Screen.</p>;

  const update = async (events: JobPushEvent[] | null) => {
    if (!state || busy) return;
    setBusy(true);
    setError("");
    try {
      if (events === null) {
        await api.removeJobPush();
        const entry = await navigator.serviceWorker.getRegistration("/");
        await (await entry?.pushManager.getSubscription())?.unsubscribe();
      } else {
        if (Notification.permission !== "granted" && await Notification.requestPermission() !== "granted") {
          throw new Error("Allow notifications on this device before enabling mobile push.");
        }
        await navigator.serviceWorker.register("/job-push-worker.js", { scope: "/" });
        const entry = await navigator.serviceWorker.ready;
        const base64 = state.public_key.replaceAll("-", "+").replaceAll("_", "/");
        const key = Uint8Array.from(atob(base64.padEnd(Math.ceil(base64.length / 4) * 4, "=")), byte => byte.charCodeAt(0));
        const subscription = await entry.pushManager.getSubscription() ??
          await entry.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
        await api.saveJobPush(subscription.toJSON(), events);
      }
      setState({ ...state, events });
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="space-y-2 border-t border-line pt-3">
      <h4 className="settings-group-label">Mobile push for scheduled jobs</h4>
      {state?.events ? (
        <>
          {Object.entries(labels).map(([id, title]) => {
            const key = id as JobPushEvent;
            return <label className="flex items-center gap-2" key={key}>
              <Checkbox checked={state.events?.includes(key) ?? false} disabled={busy}
                onChange={on => void update(on ? [...(state.events ?? []), key] : (state.events ?? []).filter(value => value !== key))} />
              {title}
            </label>;
          })}
          <button className="settings-button" type="button" disabled={busy} onClick={() => void update(null)}>Disable mobile push</button>
        </>
      ) : (
        <button className="settings-button" type="button" disabled={!state || busy}
          onClick={() => void update(Object.keys(labels) as JobPushEvent[])}>Enable mobile push</button>
      )}
      {error && <p role="alert" className="text-neg">{error}</p>}
    </section>
  );
}
