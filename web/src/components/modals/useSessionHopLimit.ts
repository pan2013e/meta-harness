import { useEffect, useRef, useState } from "react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { Session } from "../../types/api";

type HopDraft = { id: string; value: number };

export function useSessionHopLimit(session: Session | null) {
  const [hopDraft, setHopDraft] = useState<HopDraft | null>(null);
  const hopWrites = useRef(Promise.resolve());
  const hopTimer = useRef<number | undefined>(undefined);

  const saveHops = (draft: HopDraft) => {
    window.clearTimeout(hopTimer.current);
    hopTimer.current = undefined;
    hopWrites.current = hopWrites.current.then(async () => {
      try {
        const { session } = await api.patchSession(draft.id, { max_hops: draft.value });
        useAppStore.setState((state) => ({
          activeSession: state.activeSession?.id === draft.id
            ? { ...state.activeSession, max_hops: session.max_hops }
            : state.activeSession,
        }));
      } catch (error) {
        reportInAppError(error);
      } finally {
        setHopDraft((current) => current === draft ? null : current);
      }
    });
  };

  useEffect(() => () => window.clearTimeout(hopTimer.current), []);

  function setHops(value: number) {
    if (!session) return;
    const draft = { id: session.id, value };
    setHopDraft(draft);
    window.clearTimeout(hopTimer.current);
    hopTimer.current = window.setTimeout(() => saveHops(draft), 250);
  }

  function flushHops() {
    if (hopDraft && hopTimer.current !== undefined) saveHops(hopDraft);
  }

  const maxHops = hopDraft && hopDraft.id === session?.id ? hopDraft.value : session?.max_hops;
  return { maxHops, setHops, flushHops };
}
