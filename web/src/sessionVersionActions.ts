export const OPEN_SESSION_VERSIONS = "meta-harness:open-session-versions";

export interface SessionVersionsTarget {
  sessionId: string;
  revision?: string;
}

export function openSessionVersions(sessionId: string, revision?: string) {
  window.dispatchEvent(new CustomEvent<SessionVersionsTarget>(
    OPEN_SESSION_VERSIONS, { detail: { sessionId, revision } },
  ));
}
