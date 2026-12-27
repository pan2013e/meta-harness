import { useEffect, useRef, useState, type RefObject } from "react";
import { useAppStore } from "../../store/useAppStore";
import { api } from "../../api/client";

// Freeze the boundary for this visit. Advancing the server cursor must not
// move the divider while the reader is scrolling back through the transcript.
export function useUnreadBoundary(sessionId: string | undefined, pane: RefObject<HTMLElement | null>,
  through: number, canMark: boolean) {
  const [visit, setVisit] = useState<{ id: string; since: number; through: number }>();
  const sent = useRef(0);

  useEffect(() => {
    setVisit(undefined);
    const element = pane.current;
    if (!sessionId || !element) return;
    const controller = new AbortController();
    let requested = false;
    const initialize = () => {
      if (requested || element.closest("[hidden], [inert]") || document.visibilityState !== "visible") return;
      requested = true;
      // The activity snapshot usually has both cursors. Side chats and
      // sessions outside that snapshot still need the persisted positions.
      const activity = useAppStore.getState().sessionActivity[sessionId];
      if (activity?.seen_msg_seq !== undefined) {
        sent.current = activity.seen_msg_seq;
        setVisit({ id: sessionId, since: activity.seen_msg_seq, through: activity.latest_msg_seq });
        return;
      }
      void api.inboxRecap(sessionId, {}, controller.signal).then(({ since, through }) => {
        if (controller.signal.aborted) return;
        sent.current = since;
        setVisit({ id: sessionId, since, through });
      }).catch(() => { requested = false; });
    };
    const observer = new MutationObserver(initialize);
    for (let ancestor: HTMLElement | null = element; ancestor; ancestor = ancestor.parentElement) {
      observer.observe(ancestor, { attributes: true, attributeFilter: ["hidden", "inert"] });
    }
    initialize();
    document.addEventListener("visibilitychange", initialize);
    return () => {
      controller.abort();
      observer.disconnect();
      document.removeEventListener("visibilitychange", initialize);
    };
  }, [pane, sessionId]);

  useEffect(() => {
    if (!visit || visit.id !== sessionId || !canMark || through <= sent.current) return;
    let active = true;
    let timer: number;
    const schedule = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        if (!pane.current || document.visibilityState !== "visible" || pane.current.closest("[hidden], [inert]") ||
            document.querySelector("dialog[open]") || through <= sent.current) return;
        void api.markInboxSeen(visit.id, through).then(({ seen }) => {
          if (active) sent.current = seen;
        }).catch(() => undefined);
      }, 550);
    };
    const observer = new MutationObserver(schedule);
    observer.observe(document.body, { subtree: true, attributes: true, attributeFilter: ["open", "hidden", "inert"] });
    schedule();
    document.addEventListener("visibilitychange", schedule);
    return () => {
      active = false;
      observer.disconnect();
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", schedule);
    };
  }, [canMark, pane, sessionId, through, visit]);

  return visit?.id === sessionId ? visit : undefined;
}
