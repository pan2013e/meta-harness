import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { JobPushEvent } from "../../types/api";
import { Switch } from "../common/FormControls";
import { Button } from "../common/Button";
import { LoadingRows } from "../common/LoadingRows";
import { notifyInApp } from "../../inAppNotifications";
import { notificationDeviceLabel } from "../common/platformAppearance";

const labels: Record<JobPushEvent, string> = {
  needs_review: "Ready for review",
  needs_approval: "Needs approval",
  failed: "Failed or timed out",
  skipped: "Skipped",
};
const descriptions: Record<JobPushEvent, string> = {
  needs_review: "Results are ready for you to inspect.",
  needs_approval: "The run is waiting for a decision.",
  failed: "The run encountered an error or exceeded its time limit.",
  skipped: "A scheduled run could not start.",
};
const supported = () => window.isSecureContext && "serviceWorker" in navigator && "PushManager" in window &&
  "Notification" in window;

export function MobileJobPushSettings() {
  const remote = useAppStore(state => state.remoteAccess);
  const [state, setState] = useState<Awaited<ReturnType<typeof api.jobPushStatus>> | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    if (!remote) return;
    const controller = new AbortController();
    void api.jobPushStatus(controller.signal).then(info => {
      if (!controller.signal.aborted) setState(info);
    }).catch(() => { if (!controller.signal.aborted) setError("Could not load mobile push settings."); });
    return () => controller.abort();
  }, [remote]);

  if (!remote) return null;
  const available = supported();
  const enabled = state?.events != null;
  const date = state?.added_at ? new Date(state.added_at * 1000).toLocaleDateString(undefined, { month: "short", day: "numeric" }) : "";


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
        const saved = await api.saveJobPush(subscription.toJSON(), events);
        setState({ ...state, events, added_at: saved.added_at });
        return;
      }
      setState(await api.jobPushStatus());
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  const sendTest = async () => {
    setBusy(true);
    setError("");
    try { await api.sendJobPushTest(); notifyInApp("Test mobile push sent.", "success"); }
    catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setBusy(false); }
  };

  return <section className="settings-card space-y-3 text-sm" aria-label="Mobile push (scheduled jobs)">
    <div className="flex items-start justify-between gap-2">
      <div className="space-y-1">
        <h3 className="settings-heading">Mobile push (scheduled jobs)</h3>
        <p className="text-xs text-ink-muted">{enabled ? `On · ${notificationDeviceLabel()}${date ? ", added " + date : ""}`
          : state ? state.any_devices ? "Off on this device" : "Not set up on any device" : "Status unavailable"}</p>
      </div>
      <Switch ariaLabel="Mobile push notifications" checked={enabled} disabled={!available || !state || busy}
        onChange={value => void update(value ? Object.keys(labels) as JobPushEvent[] : null)} />
    </div>
    <p className="text-xs text-ink-muted">Mobile push notifies you about scheduled jobs only.</p>
    {!available && <p className="text-xs text-ink-muted">Mobile push needs a supported browser over HTTPS. On iPhone, open Meta-Harness from the Home Screen.</p>}
    {!state && available && !error && <LoadingRows label="Loading mobile push settings" rows={4} />}
    {(state || !available || error) && <fieldset disabled={!enabled || busy} className="divide-y divide-line disabled:opacity-50">
      {Object.entries(labels).map(([id, title]) => {
        const key = id as JobPushEvent;
        const description = "mobile-push-" + key;
        return <div className="flex items-center justify-between gap-4 py-2" key={key}>
          <div><label htmlFor={description + "-toggle"} className="font-medium">{title}</label>
            <p id={description} className="text-xs text-ink-muted">{descriptions[key]}</p></div>
          <Switch id={description + "-toggle"} ariaDescribedBy={description} checked={state?.events?.includes(key) ?? false}
            disabled={!enabled || busy} onChange={on => void update(on ? [...(state?.events ?? []), key] : (state?.events ?? []).filter(value => value !== key))} />
        </div>;
      })}
    </fieldset>}
    <Button disabled={!enabled || busy} onClick={() => void sendTest()}>Send test</Button>
    {error && <p role="alert" className="text-xs text-neg">{error}</p>}
  </section>;
}
