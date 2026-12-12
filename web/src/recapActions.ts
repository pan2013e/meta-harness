export const OPEN_SESSION_RECAP = "meta-harness:open-session-recap";

export function openSessionRecap(sessionId: string) {
  window.dispatchEvent(new CustomEvent(OPEN_SESSION_RECAP, { detail: sessionId }));
}
