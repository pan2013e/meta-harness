import { api } from "../api/client";

/** Keep the grant out of history, the general token exchange and persisted state. */
export function takeRecoveryLink() {
  const url = new URL(window.location.href);
  const fragment = new URLSearchParams(url.hash.slice(1));
  if (!fragment.has("recover")) return null;
  const codes = fragment.getAll("recover");
  url.hash = "";
  url.searchParams.delete("token");
  window.history.replaceState({}, "", url.pathname + url.search);
  const code = codes[0];
  if (codes.length !== 1 || !/^[a-f0-9]{48}$/.test(code)) return null;
  return () => api.registerPasskey(undefined, { recoveryCode: code });
}
