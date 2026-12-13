import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useState } from "react";
import { browserNotificationPermission, showNotification } from "../../notifications";
import { useAppStore } from "../../store/useAppStore";
import { Button } from "../common/Button";
import { SettingRow } from "../common/SettingRow";
import { Switch } from "../common/FormControls";
import { MobileJobPushSettings } from "./MobileJobPushSettings";
import { notificationDeviceLabel } from "../common/platformAppearance";

const options = [
  ["approval_requests", "Approval requests", "Tell me when an agent needs a decision."],
  ["turn_completions", "Completed and failed turns", "Tell me when an agent finishes or encounters an error."],
] as const;

export function NotificationSettings() {
  const prefs = useAppStore(state => state.notificationPreferences);
  const save = useAppStore(state => state.saveNotificationPreferences);
  const desktop = Boolean(window.metaHarnessDesktop?.notify);
  const [permission, setPermission] = useState(browserNotificationPermission);
  const [saving, setSaving] = useState(false);
  const allowed = desktop || permission === "granted";
  const enabled = prefs.enabled ?? (prefs.approval_requests || prefs.turn_completions);
  const on = allowed && enabled;
  const saveEvent = async (key: typeof options[number][0], checked: boolean) => {
    setSaving(true);
    try { await save({ ...prefs, [key]: checked }); }
    catch (error) { reportInAppError(error); }
    finally { setSaving(false); }
  };

  const toggle = async (checked: boolean) => {
    setSaving(true);
    try {
      if (checked && !desktop && permission !== "granted") {
        const next = await Notification.requestPermission();
        setPermission(next);
        if (next !== "granted") return;
      }
      await save({ ...prefs, enabled: checked });
    } catch (error) { reportInAppError(error); }
    finally { setSaving(false); }
  };

  return <div className="space-y-6">
    <section className="settings-card space-y-3 text-sm" aria-label={desktop ? "This desktop app" : "This browser"}>
      <div className="flex items-start justify-between gap-2">
        <div className="space-y-1">
          <h3 className="settings-heading">{desktop ? "This desktop app" : "This browser"}</h3>
          <p className="text-xs text-ink-muted">{on ? "On" : "Off"} · {desktop ? "Meta-Harness" : notificationDeviceLabel()}</p>
        </div>
        <Switch ariaLabel={desktop ? "Desktop notifications" : "Browser notifications"} checked={on}
          disabled={saving || (!desktop && (permission === "denied" || permission === "unavailable"))} onChange={value => void toggle(value)} />
      </div>
      <fieldset disabled={!on || saving} className="min-w-0 divide-y divide-line border-l border-line pl-3 disabled:opacity-50">
        {options.map(([key, label, description]) => <div key={key} className="py-2.5">
          <SettingRow label={label} htmlFor={"notif-" + key} description={description} descriptionId={"desc-" + key}>
            <Switch id={"notif-" + key} ariaDescribedBy={"desc-" + key} checked={prefs[key]} disabled={!on || saving}
              onChange={checked => void saveEvent(key, checked)} />
          </SettingRow>
        </div>)}
      </fieldset>
      {!desktop && permission === "denied" && <p className="text-xs text-ink-muted">Your browser has blocked notifications for this site.</p>}
      {!desktop && permission === "unavailable" && <p className="text-xs text-ink-muted">This browser cannot show notifications on this page.</p>}
      <Button disabled={!on || saving} onClick={() => void showNotification("This is a test notification.").then(shown => {
        notifyInApp(shown ? "Test notification sent." : "Notifications are unavailable on this device.", shown ? "success" : "warning");
      }).catch(reportInAppError)}>Send test</Button>
    </section>
    <MobileJobPushSettings />
  </div>;
}
