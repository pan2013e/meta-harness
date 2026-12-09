import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../api/client";
import type { SessionMember, SketchboardPlanControl, SketchboardPlanPreview as Preview, SketchboardPlanRun, SketchboardPlanSelection, WhiteboardDetail } from "../../types/api";
import { Checkbox, Select } from "../common/FormControls";
import { ModalDialog } from "../modals/ModalDialog";
import { TurnActivityTimeline } from "../chat/TurnActivityTimeline";

export function SketchboardPlanPreview({ sessionId, board, members, onPlanChange, openRequest }: {
  sessionId: string; board: WhiteboardDetail; members: SessionMember[];
  onPlanChange: (plan: SketchboardPlanRun | null) => void;
  openRequest: number;
}) {
  const [plan, setPlan] = useState<SketchboardPlanRun | null>(null);
  useEffect(() => onPlanChange(plan), [plan, onPlanChange]);
  const [busy, setBusy] = useState(false);
  const [useCards, setUseCards] = useState(false);
  const [cardIds, setCardIds] = useState<string[]>([]);
  const [assignments, setAssignments] = useState<Record<string, string>>({});
  const groups = board.document.nodes.filter(node => node.kind === "group");
  const [open, setOpen] = useState(false);
  const previousOpenRequest = useRef(openRequest);
  useEffect(() => {
    if (previousOpenRequest.current !== openRequest) {
      previousOpenRequest.current = openRequest;
      if (plan?.status !== "running" && plan?.status !== "paused") setOpen(true);
    }
  }, [openRequest, plan?.status]);
  const [selection, setSelection] = useState("");
  const [preview, setPreview] = useState<Preview | null>(null);
  const [error, setError] = useState("");
  const groupId = groups.some(node => node.id === selection) ? selection : groups[0]?.id;
  const previewSelection = useMemo<SketchboardPlanSelection | null>(() =>
    (useCards || !groupId) ? (cardIds.length ? { kind: "cards", card_ids: cardIds } : null) :
      groupId ? { kind: "group", group_id: groupId } : null,
  [useCards, groupId, cardIds]);
  useEffect(() => {
    if (!open || !previewSelection) return;
    const controller = new AbortController();
    setPreview(null);
    setError("");
    void api.previewSketchboardPlan(sessionId, board.id, previewSelection, controller.signal).then(result => {
      if (!controller.signal.aborted) setPreview(result);
    }).catch((cause: unknown) => {
      if (!controller.signal.aborted) setError(cause instanceof Error ? cause.message : String(cause));
    });
    return () => controller.abort();
  }, [open, previewSelection, sessionId, board.id, board.revision]);

  useEffect(() => {
    const controller = new AbortController();
    const load = () => void api.sketchboardPlan(sessionId, controller.signal).then(result => {
      if (!controller.signal.aborted) setPlan(result);
    }).catch(() => undefined);
    load();
    const timer = setInterval(load, 2000);
    return () => { controller.abort(); clearInterval(timer); };
  }, [sessionId]);

  const control = async (action: SketchboardPlanControl) => {
    if (!plan) return;
    setBusy(true);
    try { setPlan(await api.controlSketchboardPlan(sessionId, plan.id, action)); }
    catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setBusy(false); }
  };
  const deployPlan = async () => {
    if (!previewSelection || !preview) return;
    setBusy(true);
    try {
      const selected = Object.fromEntries(preview.tasks.flatMap(task =>
        assignments[task.card_id] ? [[task.card_id, assignments[task.card_id]]] : []));
      setPlan(await api.startSketchboardPlan(sessionId, board.id, previewSelection, preview.revision, selected));
      setOpen(false);
    } catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setBusy(false); }
  };
  const cards = board.document.nodes.filter(node => node.kind === "note" || node.kind === "checklist");
  if (!cards.length && !plan) return null;
  const active = plan?.status === "running" || plan?.status === "paused";
  const memberOptions = [{ value: "", label: "Automatic" }, ...members.filter(member => !member.read_only)
    .map(member => ({ value: member.handle, label: `@${member.handle}` }))];
  const estimatedByAdapter = new Map<string, number>();
  for (const task of preview?.tasks ?? []) {
    const adapter = members.find(member => member.handle === assignments[task.card_id])?.adapter_id ?? "Automatic";
    estimatedByAdapter.set(adapter, (estimatedByAdapter.get(adapter) ?? 0) + task.estimated_input_tokens);
  }
  return (
    <div className={`${plan?.board_id === board.id ? "" : "hidden sm:block "}border-b border-line px-3 py-1`}>
      <button type="button" className="settings-button max-sm:hidden" disabled={active} onClick={() => setOpen(true)}>Preview plan</button>
      {plan?.board_id === board.id && (
        <div className="space-y-1 py-1 text-xs">
          <div className="flex flex-wrap items-center gap-2">
            <span className="capitalize">Plan {plan.status}</span>
            {active && <button type="button" className="settings-button" disabled={busy}
              onClick={() => void control({ action: "cancel" })}>Cancel plan</button>}
            {plan.status === "paused" && <button type="button" className="settings-button" disabled={busy}
              onClick={() => void control({ action: "resume" })}>Resume plan</button>}
          </div>
          <ul className="max-h-36 space-y-1 overflow-auto">
            {plan.tasks.map(task => <li className="flex flex-wrap items-center gap-2" key={task.card_id}>
              <span>{task.title}</span><span className="capitalize text-ink-muted">{task.status}</span>
              {task.assignee && <span className="text-ink-muted">@{task.assignee}</span>}
              {task.turn_id && <div className="w-full">
                <TurnActivityTimeline turnId={task.turn_id} sessionId={sessionId} streaming={false}
                  waitingForApproval={false} intermediateNotes={[]} actor={task.assignee ?? "Plan"} compact />
              </div>}
              {active && (task.status === "blocked" || task.status === "failed") && <>
                <button type="button" className="settings-button" disabled={busy}
                  onClick={() => void control({ action: "retry", card_id: task.card_id, assignee: assignments[task.card_id] || undefined })}>Retry</button>
                <Select ariaLabel={`Retry assignee for ${task.title}`} size="sm" value={assignments[task.card_id] ?? (task.assignee ?? "")}
                  options={memberOptions} onChange={assignee => setAssignments(previous => ({ ...previous, [task.card_id]: assignee }))} />
                <button type="button" className="settings-button" disabled={busy}
                  onClick={() => void control({ action: "skip", card_id: task.card_id })}>Skip</button>
              </>}
            </li>)}
          </ul>
          {!open && error && <p role="alert" className="text-neg">{error}</p>}
        </div>
      )}
      {open && <ModalDialog label="Sketchboard plan preview" onClose={() => setOpen(false)}
        className="max-w-lg space-y-3 rounded-xl border border-line bg-panel p-4">
        <div className="flex items-center justify-between gap-2">
          <h2 className="settings-heading">Plan preview</h2>
          <button type="button" className="settings-button" onClick={() => setOpen(false)}>Close</button>
        </div>
        {groups.length > 0 && <label className="flex items-center gap-2 text-xs"><Checkbox checked={useCards} onChange={setUseCards} />Choose individual cards</label>}
        {useCards || !groups.length ? (
          <div className="max-h-32 overflow-auto">
            {cards.map(card => <label key={card.id} className="flex items-center gap-2 text-xs">
              <Checkbox checked={cardIds.includes(card.id)}
                onChange={selected => setCardIds(previous => selected ? [...previous, card.id] : previous.filter(id => id !== card.id))} />
              {card.title}
            </label>)}
          </div>
        ) : <Select ariaLabel="Group" value={groupId ?? ""} onChange={setSelection}
          options={groups.map(group => ({ value: group.id, label: group.title }))} />}

        {!previewSelection ? <p className="text-xs text-ink-soft">Select cards to preview their dependencies.</p> : error ? <p role="alert" className="text-xs text-neg">{error}</p> : !preview ? (
          <p role="status" className="text-xs text-ink-soft">Checking dependencies…</p>
        ) : (
          <>
            <p className="text-xs text-ink-soft">{preview.hop_budget} hops available for this plan</p>
            <p className="text-xs text-ink-soft">
              About {preview.tasks.reduce((total, task) => total + task.estimated_input_tokens, 0).toLocaleString()} input tokens from cards.
              Agent output and tools can use additional quota.
            </p>
            {estimatedByAdapter.size > 0 && <ul className="flex flex-wrap gap-x-3 gap-y-1 text-xs text-ink-muted">
              {Array.from(estimatedByAdapter, ([adapter, estimate]) => (
                <li key={adapter}>{adapter} · {estimate.toLocaleString()} input tokens</li>
              ))}
            </ul>}
            <ol className="max-h-72 list-decimal space-y-2 overflow-y-auto ps-5 text-xs">
              {preview.tasks.map(task => <li key={task.card_id}>
                <span className="text-ink">{task.title}</span>
                <span className="ml-2 text-ink-muted">~{task.estimated_input_tokens} input tokens</span>
                <Select ariaLabel={`Assignee for ${task.title}`} size="sm"
                  value={assignments[task.card_id] ?? ""} options={memberOptions}
                  onChange={assignee => setAssignments(previous => ({ ...previous, [task.card_id]: assignee }))} />
                {task.dependencies.length > 0 && <p className="text-ink-muted">
                  After {task.dependencies.map(id => preview.tasks.find(parent => parent.card_id === id)?.title ?? id).join(", ")}
                </p>}
              </li>)}
            </ol>
            <button type="button" className="mh-btn-primary" disabled={busy || active}
              onClick={() => void deployPlan()}>Run plan</button>
          </>
        )}
      </ModalDialog>}
    </div>
  );
}
