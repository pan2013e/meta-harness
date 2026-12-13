import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { TaskGuidance } from "../../types/api";
import { Button } from "../common/Button";
import { Select, Switch } from "../common/FormControls";
import { ModalDialog } from "../modals/ModalDialog";

type Draft = Omit<TaskGuidance, "id" | "revision"> & { id?: string; revision?: number };

export function TaskGuidanceDialog({ sessionId, project, recipients, seed, onClose }: {
  sessionId: string; project: boolean; recipients: string[]; seed?: string; onClose: () => void;
}) {
  const empty: Draft = { scope: project ? "project" : "chat", topic: "", text: "", required: false };
  const [draft, setDraft] = useState<Draft | null>(() => seed === undefined ? null : { ...empty, text: seed });
  const [snapshot, setSnapshot] = useState<{ guidance: TaskGuidance[]; effective: string[] }>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    void api.taskGuidance(sessionId, controller.signal).then(setSnapshot).catch(cause => {
      if (!controller.signal.aborted) setError(cause instanceof Error ? cause.message : String(cause));
    });
    return () => controller.abort();
  }, [sessionId]);

  async function change(action: () => Promise<unknown>) {
    setBusy(true);
    setError("");
    try {
      await action();
      setDraft(null);
      setSnapshot(await api.taskGuidance(sessionId));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  }

  return <ModalDialog label="Task guidance" onClose={onClose} presentation="ios-sheet"
    className="max-w-lg space-y-3 overflow-y-auto border border-line bg-panel p-4">
    <h2 className="text-base font-semibold">{seed === undefined ? "Task guidance" : "Remember this"}</h2>
    <p className="text-xs text-ink-muted">{recipients.length
      ? `Recipients ${recipients.map(handle => `@${handle}`).join(", ")}`
      : "Applies to the agents who receive your future requests here"}</p>
    {snapshot?.guidance.length === 0 && !draft && <p className="text-sm text-ink-soft">No saved guidance for this chat.</p>}
    {!!snapshot?.guidance.length && <ul className="max-h-48 divide-y divide-line overflow-y-auto rounded-md border border-line">
      {snapshot.guidance.map(entry => <li key={entry.id} className="flex flex-wrap items-start justify-between gap-2 p-2">
        <div className="min-w-0 flex-1 text-sm">
          <p className="font-medium">{entry.topic}</p>
          <p className="whitespace-pre-wrap break-words text-ink-soft">{entry.text}</p>
          <p className="text-xs text-ink-muted">{entry.scope === "project" ? "Project" : "Chat"}
            {" · "}{entry.required ? "Requirement" : snapshot.effective.includes(entry.id) ? "Applies" : "Chat advice takes precedence"}</p>
        </div>
        <Button size="sm" variant="ghost" disabled={busy} onClick={() => setDraft(entry)}>Edit</Button>
      </li>)}
    </ul>}
    {draft && <form className="space-y-3" onSubmit={event => {
      event.preventDefault();
      void change(() => api.saveTaskGuidance(sessionId, draft));
    }}>
      <label className="block space-y-1 text-sm">Topic
        <input className="mh-input" maxLength={80} required value={draft.topic}
          onChange={event => setDraft({ ...draft, topic: event.target.value })} />
      </label>
      <label className="block space-y-1 text-sm">Guidance
        <textarea className="mh-input min-h-24" maxLength={2000} required value={draft.text}
          onChange={event => setDraft({ ...draft, text: event.target.value })} />
      </label>
      <div className="flex items-center justify-between gap-3 text-sm">
        <label htmlFor="guidance-scope">Scope</label>
        <Select id="guidance-scope" value={draft.scope} disabled={!!draft.id} options={[
          { value: "chat", label: "This chat" },
          ...(project ? [{ value: "project", label: "This project" }] : []),
        ]} onChange={scope => setDraft({ ...draft, scope: scope === "project" ? "project" : "chat" })} />
      </div>
      <label className="flex items-center justify-between gap-3 text-sm">Requirement
        <Switch checked={draft.required} onChange={required => setDraft({ ...draft, required })} />
      </label>
      <p className="text-xs text-ink-muted">Current task instructions take precedence over saved advice. Requirements apply across both scopes.</p>
      <div className="flex flex-wrap justify-end gap-2">
        {draft.id && draft.revision !== undefined && <Button type="button" variant="ghost" disabled={busy}
          onClick={() => {
            const { id, revision } = draft;
            if (id && revision !== undefined) void change(() => api.deleteTaskGuidance(sessionId, id, revision));
          }}>Remove</Button>}
        <Button type="button" variant="ghost" onClick={() => setDraft(null)}>Cancel</Button>
        <Button type="submit" variant="primary" disabled={busy || !draft.topic.trim() || !draft.text.trim()}>Save guidance</Button>
      </div>
    </form>}
    {error && <p role="alert" className="text-sm text-neg">{error}</p>}
    {!draft && <div className="flex justify-end gap-2">
      <Button type="button" variant="ghost" onClick={onClose}>Close</Button>
      <Button type="button" variant="primary" onClick={() => setDraft(empty)}>Add guidance</Button>
    </div>}
  </ModalDialog>;
}
