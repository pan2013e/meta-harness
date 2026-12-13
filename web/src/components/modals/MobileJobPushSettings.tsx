import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { ChatPushPreferences, JobPushEvent } from "../../types/api";
import { Switch } from "../common/FormControls";
import { Button } from "../common/Button";
import { LoadingRows } from "../common/LoadingRows";
import { notifyInApp } from "../../inAppNotifications";
import { appearancePlatform, notificationDeviceLabel } from "../common/platformAppearance";
import { SettingRow } from "../common/SettingRow";
import { rememberChatPush } from "../../mobilePush";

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

const ordinaryDefaults: ChatPushPreferences = { blockers: true, failures: true, reviews: false, replies: false, quiet_hours: null };
const chatLabels = { blockers: "Waiting for you", failures: "Failures", reviews: "Ready to review", replies: "Finished replies" } as const;
const chatDescriptions = {
  blockers: "An agent needs your input or approval.",
  failures: "A turn or check failed.",
  reviews: "Integrated changes are ready for you.",
  replies: "An agent finished its reply.",
} as const;
const formatTime = (minutes: number) => [Math.floor(minutes / 60), minutes % 60].map(value => String(value).padStart(2, "0")).join(":");

export function MobileJobPushSettings() {
  const remote = useAppStore(state => state.remoteAccess);
  const [state, setState] = useState<Awaited<ReturnType<typeof api.jobPushStatus>> | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    if (!remote) return;
    const controller = new AbortController();
    void api.jobPushStatus(controller.signal).then(info => {
      if (!controller.signal.aborted) { rememberChatPush(info.chat); setState(info); }
    }).catch(() => { if (!controller.signal.aborted) setError("Could not load mobile push settings."); });
    return () => controller.abort();
  }, [remote]);

  if (!remote) return null;
  const needsHomeScreen = appearancePlatform(navigator) === "ios"
    && !(navigator as Navigator & { standalone?: boolean }).standalone
    && !window.matchMedia("(display-mode: standalone)").matches;
  const available = supported() && window.location.protocol === "https:" && !needsHomeScreen;
  const enabled = state?.events != null;
  const date = state?.added_at ? new Date(state.added_at * 1000).toLocaleDateString(undefined, { month: "short", day: "numeric" }) : "";


  const update = async (events: JobPushEvent[] | null) => {
    if (!state || busy) return;
    setBusy(true);
    setError("");
    try {
      if (events === null) {
        await api.removeJobPush();
        rememberChatPush(null);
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
        const chat = state.events === null ? ordinaryDefaults : undefined;
        const saved = await api.saveJobPush(subscription.toJSON(), events, chat);
        if (chat) rememberChatPush(chat);
        setState({ ...state, events, chat: chat ?? state.chat, added_at: saved.added_at });
        return;
      }
      setState(await api.jobPushStatus());
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  const updateChat = async (chat: ChatPushPreferences | null) => {
    if (!enabled || busy) return;
    setBusy(true);
    setError("");
    try {
      const saved = await api.saveChatPush(chat);
      rememberChatPush(saved.chat);
      setState(previous => previous && { ...previous, chat: saved.chat });
    } catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setBusy(false); }
  };

  const sendTest = async () => {
    setBusy(true);
    setError("");
    try { await api.sendJobPushTest(); notifyInApp("Test mobile push sent.", "success"); }
    catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setBusy(false); }
  };

  const chat = state?.chat;
  const quiet = chat?.quiet_hours;
  return <section className="settings-card space-y-3 text-sm" aria-label="Mobile push">
    <div className="flex items-start justify-between gap-2">
      <div className="space-y-1">
        <h3 className="settings-heading">Mobile push</h3>
        <p className="text-xs text-ink-muted">{enabled ? `On · ${notificationDeviceLabel()}${date ? ", added " + date : ""}`
          : state ? state.any_devices ? "Off on this device" : "Not set up on any device" : "Status unavailable"}</p>
      </div>
      <Switch className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" ariaLabel="Mobile push notifications" checked={enabled} disabled={!available || !state || busy}
        onChange={value => void update(value ? Object.keys(labels) as JobPushEvent[] : null)} />
    </div>
    {needsHomeScreen ? <p className="text-xs text-ink-muted">On iPhone or iPad, tap Share, then Add to Home Screen. Launch Meta-Harness from its Home Screen icon and enable notifications here.</p>
      : !available && <p className="text-xs text-ink-muted">Mobile push needs a supported browser over HTTPS.</p>}
    {!state && available && !error && <LoadingRows label="Loading mobile push settings" rows={4} />}
    {(state || !available || error) && <section className="space-y-1 border-t border-line pt-3" aria-labelledby="job-alerts-heading">
      <h4 id="job-alerts-heading" className="text-xs font-semibold text-ink-soft">Scheduled jobs</h4>
      <fieldset aria-labelledby="job-alerts-heading" disabled={!enabled || busy} className="min-w-0 divide-y divide-line border-l border-line pl-3 disabled:opacity-50">
        {Object.entries(labels).map(([id, title]) => {
          const key = id as JobPushEvent;
          const description = "mobile-push-" + key;
          return <div className="py-2" key={key}>
            <SettingRow label={title} htmlFor={description + "-toggle"} description={descriptions[key]} descriptionId={description}>
              <Switch className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" id={description + "-toggle"} ariaDescribedBy={description} checked={state?.events?.includes(key) ?? false}
                disabled={!enabled || busy} onChange={on => void update(on ? [...(state?.events ?? []), key] : (state?.events ?? []).filter(value => value !== key))} />
            </SettingRow>
          </div>;
        })}
      </fieldset>
    </section>}
    {enabled && <section className="space-y-1 border-t border-line pt-3" aria-labelledby="chat-alerts-heading">
      <h4 id="chat-alerts-heading" className="sr-only">Chat alerts</h4>
      <div className="py-2">
        <SettingRow label="Chat alerts" htmlFor="mobile-chat-alerts" description="Lock-screen alerts show the event type only.">
          <Switch className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" id="mobile-chat-alerts" checked={!!chat} disabled={busy} onChange={on => void updateChat(on ? ordinaryDefaults : null)} />
        </SettingRow>
      </div>
      {chat && <div className="min-w-0 divide-y divide-line border-l border-line pl-3">
        {(Object.keys(chatLabels) as (keyof typeof chatLabels)[]).map(key => <div key={key} className="py-2">
          <SettingRow label={chatLabels[key]} htmlFor={"chat-push-" + key} description={chatDescriptions[key]}>
            <Switch className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" id={"chat-push-" + key} checked={chat[key]} disabled={busy} onChange={on => void updateChat({ ...chat, [key]: on })} />
          </SettingRow>
        </div>)}
        <div className="py-2">
          <SettingRow label="Quiet hours" htmlFor="chat-push-quiet" description="Pause chat alerts and get one catch-up alert for work that still needs you.">
            <Switch className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" id="chat-push-quiet" checked={!!quiet} disabled={busy} onChange={on => void updateChat({ ...chat,
              quiet_hours: on ? { start: 1320, end: 420, time_zone: Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC" } : null,
            })} />
          </SettingRow>
        </div>
        {quiet && <div className="flex flex-wrap items-center gap-2 py-2 text-xs">
          {(["start", "end"] as const).map(key => <label key={key} className="flex items-center gap-2">
            {key === "start" ? "From" : "Until"}
            <input type="time" className="mh-input" value={formatTime(quiet[key])} disabled={busy} onChange={event => {
              const [hour, minute] = event.target.value.split(":").map(Number);
              if (Number.isInteger(hour) && Number.isInteger(minute)) void updateChat({ ...chat, quiet_hours: { ...quiet, [key]: hour * 60 + minute } });
            }} />
          </label>)}
          <span className="text-ink-muted">{quiet.time_zone}</span>
        </div>}
      </div>}
    </section>}
    <Button disabled={!enabled || busy} onClick={() => void sendTest()}>Send test</Button>
    {error && <p role="alert" className="text-xs text-neg">{error}</p>}
  </section>;
}
