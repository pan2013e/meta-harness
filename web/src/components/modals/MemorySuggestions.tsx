import { useEffect, useState } from "react";
import { Brain } from "lucide-react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import type { ProjectFact } from "../../types/api";
import { Button } from "../common/Button";
import { EmptyState } from "../common/EmptyState";
import { LoadingRows } from "../common/LoadingRows";

export function useMemorySuggestions(project: string | null) {
  const [suggestions, setSuggestions] = useState<ProjectFact[]>();
  useEffect(() => {
    if (!project) return;
    const controller = new AbortController();
    void api.suggestedProjectFacts(project, controller.signal).then(rows => {
      if (!controller.signal.aborted) setSuggestions(rows);
    }).catch(error => {
      if (!controller.signal.aborted) { reportInAppError(error); setSuggestions([]); }
    });
    return () => { controller.abort(); setSuggestions(undefined); };
  }, [project]);
  return { suggestions, setSuggestions };
}

export function MemorySuggestions({ suggestions, onDecide }: {
  suggestions: ProjectFact[] | undefined;
  onDecide: (fact: ProjectFact, accept: boolean, summary?: string) => Promise<void>;
}) {
  const [edit, setEdit] = useState<{ id: string; summary: string }>();
  const [busy, setBusy] = useState<string>();
  const decide = async (fact: ProjectFact, accept: boolean, summary?: string) => {
    setBusy(fact.id);
    try { await onDecide(fact, accept, summary); setEdit(undefined); }
    catch (error) { reportInAppError(error); }
    finally { setBusy(undefined); }
  };
  if (!suggestions) return <LoadingRows label="Loading suggested facts" />;
  if (!suggestions.length) return <EmptyState icon={Brain} title="No suggested facts" hint="New project facts suggested by agents appear here." />;
  return <ul className="space-y-2">{suggestions.map(fact => <li key={fact.id} className="space-y-2 rounded-lg border border-line bg-panel p-3 sm:p-4">
    {edit?.id === fact.id ? <textarea className="mh-textarea" aria-label="Edit suggested fact" value={edit.summary}
      onChange={event => setEdit({ id: fact.id, summary: event.target.value })} /> : <p className="text-sm">{fact.summary}</p>}
    <p className="text-xs text-ink-muted">@{fact.author_id} · {new Date(fact.created_at).toLocaleDateString()}</p>
    <div className="flex flex-wrap gap-2">
      <Button size="sm" variant="secondary" disabled={!!busy || (edit?.id === fact.id && !edit.summary.trim())}
        onClick={() => void decide(fact, true, edit?.id === fact.id ? edit.summary : undefined)}>{edit?.id === fact.id ? "Accept edit" : "Accept"}</Button>
      <Button size="sm" variant="ghost" disabled={!!busy} onClick={() => setEdit(edit?.id === fact.id ? undefined : { id: fact.id, summary: fact.summary })}>
        {edit?.id === fact.id ? "Cancel" : "Edit"}</Button>
      <Button size="sm" variant="ghost" disabled={!!busy} onClick={() => void decide(fact, false)}>Dismiss</Button>
    </div>
  </li>)}</ul>;
}
