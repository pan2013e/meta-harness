import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useState } from "react";
import { browserNotificationPermission, showNotification } from "../../notifications";
import { useAppStore } from "../../store/useAppStore";
import { Switch } from "../common/FormControls";
import { HelpBubble } from "../common/HelpBubble";
import { MobileJobPushSettings } from "./MobileJobPushSettings";

const options = [
  ["approval_requests", "Approval requests"],
  ["turn_completions", "Completed and failed turns"],
] as const;

export function NotificationSettings() {
  const prefs = useAppStore((state) => state.notificationPreferences);
  const save = useAppStore((state) => state.saveNotificationPreferences);
  const desktop = Boolean(window.metaHarnessDesktop?.notify);
  const [permission, setPermission] = useState(browserNotificationPermission);
  const [saving, setSaving] = useState(false);
  const allowed = desktop || permission === "granted";

  return (
    <section className="settings-card space-y-3 text-xs">
      <div className="flex items-center gap-1">
        <h3 className="settings-heading">Desktop and browser notifications</h3>
        <HelpBubble topic="Desktop and browser notifications">Get alerts while you’re away from the session where an approval or turn update occurs.</HelpBubble>
      </div>
      <fieldset disabled={saving} className="divide-y divide-line overflow-hidden rounded-md border border-line bg-panel">
        {options.map(([key, label]) => {
          const id = `notif-${key}`;
          return (
            <div key={key} className="flex items-center justify-between gap-4 px-3 py-2.5 text-[13px]">
              <label htmlFor={id} className="cursor-pointer font-medium text-ink">{label}</label>
              <Switch
                id={id}
                checked={prefs[key]}
                disabled={saving}
                onChange={(checked) => {
                  setSaving(true);
                  void save({ ...prefs, [key]: checked }).catch((error: unknown) => {
                    reportInAppError(error);
                  }).finally(() => setSaving(false));
                }}
              />
            </div>
          );
        })}
      </fieldset>
      {!desktop && permission === "default" && (
        <button type="button" className="settings-button"
          onClick={() => void Notification.requestPermission().then(setPermission).catch(() => notifyInApp("Could not request browser notification permission.", "error"))}>
          Enable browser notifications
        </button>
      )}
      {!desktop && permission === "denied" && <p className="text-xs text-ink-muted">Notifications are blocked for this site in your browser settings.</p>}
      {!desktop && permission === "unavailable" && <p className="text-xs text-ink-muted">Browser notifications are unavailable on this page.</p>}
      {allowed && (
        <button type="button" className="settings-button"
          onClick={() => void showNotification("This is a test notification.").then((shown) => {
            if (!shown) notifyInApp("Notifications are unavailable on this device.", "warning");
          }).catch(() => notifyInApp("Could not send a notification.", "error"))}>
          Send test notification
        </button>
      )}
      <MobileJobPushSettings />
    </section>
  );
}
