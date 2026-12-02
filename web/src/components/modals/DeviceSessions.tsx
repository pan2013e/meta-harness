import { useEffect, useState } from "react";
import { MonitorSmartphone } from "lucide-react";
import { api, type DeviceLogin } from "../../api/client";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { LoadingRows } from "../common/LoadingRows";

const time = (seconds: number) => new Date(seconds * 1000).toLocaleString();

export function DeviceSessions() {
  const [devices, setDevices] = useState<DeviceLogin[] | null>(null);
  const [error, setError] = useState(false);
  const [version, refresh] = useState(0);
  const [pending, setPending] = useState<string | null>(null);
  useEffect(() => {
    const controller = new AbortController();
    const read = () => api.devices(controller.signal).then(({ devices }) => {
      if (!controller.signal.aborted) { setDevices(devices); setError(false); }
    }).catch(() => { if (!controller.signal.aborted) setError(true); });
    void read();
    const timer = window.setInterval(() => { if (!document.hidden) void read(); }, 30000);
    return () => { clearInterval(timer); controller.abort(); };
  }, [version]);
  async function revoke(device: DeviceLogin) {
    setPending(device.id);
    try {
      await api.revokeDevice(device.id);
      setDevices(list => list?.filter(d => d.id !== device.id) ?? null);
      refresh(n => n + 1);
      notifyInApp("Device signed out.", "success");
    } catch (e) { reportInAppError(e); } finally { setPending(null); }
  }
  return <section className="settings-card space-y-3">
    <h2 className="settings-heading">Signed-in devices</h2>
    {error && <p role="alert" className="text-sm">Could not load devices. <button className="settings-button" onClick={() => refresh(n => n + 1)}>Retry</button></p>}
    {!devices && !error && <LoadingRows label="Loading signed-in devices" />}
    {devices?.map(d => <div key={d.id} className="flex items-start gap-2 border-t border-line pt-3">
      <MonitorSmartphone size={17} aria-hidden="true" className="mt-0.5 shrink-0 text-brand-ink" />
      <div className="min-w-0 flex-1 space-y-1 text-xs text-ink-muted">
        <div className="text-sm font-medium text-ink">{d.browser} on {d.os}{d.current && <span className="ml-2 text-xs text-brand-ink">This device</span>}</div>
        <p>{d.location ?? "Location unavailable"}</p>
        <p>Signed in {time(d.created_at)} · Last request {time(d.last_seen_at)}</p>
        <p>{d.remembered ? "Remembered until" : "Expires by"} {time(d.expires_at)}</p>
      </div>
      {!d.current && <button type="button" className="settings-button" disabled={pending !== null}
        aria-label={`Revoke ${d.browser} on ${d.os}`}
        onClick={() => void revoke(d)}>Revoke</button>}
    </div>)}
    {devices?.length === 0 && <p className="text-sm text-ink-muted">No signed-in browsers.</p>}
  </section>;
}
