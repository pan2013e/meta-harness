import { useState } from "react";
import { api, supportsPasskeys } from "../../api/client";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";

export function AuthenticationSettings() {
  const [authBusy, setAuthBusy] = useState(false);
  return (
    <section className="settings-card space-y-3">
      <h2 className="settings-heading">Browser sign-in</h2>
      <div className="flex flex-wrap gap-2">
        {supportsPasskeys() && <button type="button" className="settings-button" disabled={authBusy}
          onClick={async () => {
            setAuthBusy(true);
            try { await api.registerPasskey(); notifyInApp("Passkey added.", "success"); }
            catch (error) { reportInAppError(error); }
            finally { setAuthBusy(false); }
          }}>Add passkey</button>}
        <button type="button" className="settings-button" disabled={authBusy} onClick={async () => {
          setAuthBusy(true);
          try { await api.logout(); window.location.reload(); }
          catch (error) { reportInAppError(error); setAuthBusy(false); }
        }}>Log out</button>
      </div>
    </section>
  );
}
