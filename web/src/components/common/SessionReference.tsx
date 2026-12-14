import { Button } from "./Button";
import { useEffect, useState } from "react";
import { sessionReference } from "../../sessionReferences";
import { useAppStore } from "../../store/useAppStore";

export function SessionReference({ id, onNavigate }: { id: string; onNavigate?: () => void }) {
  const [title, setTitle] = useState<string | null>(null);
  const knownTitle = useAppStore((state) => state.sessions.find((session) => session.id === id)?.title);
  useEffect(() => {
    if (knownTitle) return;
    let current = true;
    void sessionReference(id).then((session) => { if (current) setTitle(session.title); })
      .catch(() => undefined);
    return () => { current = false; };
  }, [id, knownTitle]);

  const open = async () => {
    try {
      const reference = await sessionReference(id);
      const store = useAppStore.getState();
      if (store.activeProjectId !== reference.project_id) {
        await store.selectProject(reference.project_id, id);
      } else {
        await store.openSessionTab(id, false);
      }
      if (useAppStore.getState().activeSession?.id === id) onNavigate?.();
    } catch {
      useAppStore.getState().setError("Could not open this session.");
    }
  };

  return (
    <Button variant="plain" type="button" tooltip={id} onClick={() => void open()}
      className="inline rounded-md bg-brand-soft px-1.5 text-brand-ink hover:underline">
      {knownTitle ?? title ?? id}
    </Button>
  );
}
