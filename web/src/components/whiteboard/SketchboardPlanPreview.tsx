import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../api/client";
import type { SessionMember, SketchboardPlanControl, SketchboardPlanPreview as Preview, SketchboardPlanRun, SketchboardPlanSelection, WhiteboardDetail } from "../../types/api";
import { Checkbox, Select } from "../common/FormControls";
import { ModalDialog } from "../modals/ModalDialog";
import { TurnActivityTimeline } from "../chat/TurnActivityTimeline";
import { useAppStore } from "../../store/useAppStore";
import { Button } from "../common/Button";
import { IconButton } from "../common/IconButton";
import { X } from "lucide-react";
import { LoadingRows } from "../common/LoadingRows";

export function SketchboardPlanPreview({ sessionId, board, members, onPlanChange, onPreviewCards, selectedCard, openRequest }: {
  sessionId: string; board: WhiteboardDetail; members: SessionMember[];
  onPlanChange: (plan: SketchboardPlanRun | null) => void;
  onPreviewCards: (ids: string[]) => void;
  selectedCard: string | null;
  openRequest: number;
}) {
  const [plan, setPlan] = useState<SketchboardPlanRun | null>(null);
  const livePlan = useAppStore(state => state.sketchboardPlanRuns[sessionId]);
  useEffect(() => { if (livePlan) setPlan(livePlan); }, [livePlan]);
  useEffect(() => onPlanChange(plan), [plan, onPlanChange]);
  const [busy, setBusy] = useState(false);
  const [showRun, setShowRun] = useState(false);
  const [useCards, setUseCards] = useState(false);
  const [cardIds, setCardIds] = useState<string[]>([]);
  const [assignments, setAssignments] = useState<Record<string, string>>({});
  const groups = board.document.nodes.filter(node => node.kind === "group");
  const [open, setOpen] = useState(false);
  const previousOpenRequest = useRef(openRequest);
  useEffect(() => {
    if (previousOpenRequest.current !== openRequest) {
      previousOpenRequest.current = openRequest;
      if (plan?.status !== "running" && plan?.status !== "paused") {
        const selected = board.document.nodes.find(node => node.id === selectedCard);
        setUseCards(!!selected && selected.kind !== "group");
        setCardIds(selected && selected.kind !== "group" ? [selected.id] : []);
        if (selected?.kind === "group") setSelection(selected.id);
        setOpen(true);
      }
    }
  }, [openRequest, plan?.status, selectedCard, board.document.nodes]);
  const [selection, setSelection] = useState("");
  const [preview, setPreview] = useState<Preview | null>(null);
  useEffect(() => {
    onPreviewCards(open && preview ? preview.tasks.map(task => task.card_id) : []);
    return () => onPreviewCards([]);
  }, [open, preview, onPreviewCards]);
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
    return () => controller.abort();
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
  const cards = board.document.nodes.filter(node => (node.kind === "note" || node.kind === "checklist") && node.status !== "done" &&
    !(node.checklist?.length && node.checklist.every(item => item.done)));
  if (!cards.length && !plan) return null;
  const active = plan?.status === "running" || plan?.status === "paused";
  const memberOptions = [{ value: "", label: "Automatic" }, ...members.filter(member => !member.read_only)
    .map(member => ({ value: member.handle, label: `@${member.handle}` }))];
  const adapters = [...new Set((preview?.tasks ?? []).flatMap(task => {
    const member = members.find(member => member.handle === assignments[task.card_id]);
    return member ? [member.display_name || member.adapter_id] : [];
  }))];
  return (
    <div className={plan?.board_id === board.id ? "border-b border-line px-3 py-1" : "contents"}>
      {plan?.board_id === board.id && (
        <div className="space-y-1 py-1 text-xs">
          <div className="flex flex-wrap items-center gap-2">
            <span className="rounded-full bg-skill-soft px-2 py-1 text-skill">
              {active ? `Plan ${plan.tasks.filter(task => task.status === "done" || task.status === "skipped").length}/${plan.tasks.length}` : `Plan ${plan.status}`}
            </span>
            <Button size="sm" variant="ghost" aria-expanded={showRun} onClick={() => setShowRun(value => !value)}>{showRun ? "Hide" : "View"}</Button>
            {active && <button type="button" className="settings-button" disabled={busy}
              onClick={() => void control({ action: "cancel" })}>Cancel plan</button>}
            {plan.status === "paused" && <button type="button" className="settings-button" disabled={busy}
              onClick={() => void control({ action: "resume" })}>Resume plan</button>}
          </div>
          {showRun && <ul className="max-h-36 space-y-1 overflow-auto">
            {plan.tasks.map(task => <li className="flex flex-wrap items-center gap-2" key={task.card_id}>
              <span>{task.title}</span><span className="capitalize text-ink-muted">{task.status}</span>
              {task.assignee && <span className="text-ink-muted">@{task.assignee}</span>}
              {task.turn_id && <div className="w-full">
                <TurnActivityTimeline turnId={task.turn_id} sessionId={sessionId} streaming={false}
                  waitingForApproval={false} intermediateNotes={[]} actor={task.assignee ?? "Plan"} compact />
              </div>}
              {task.status === "interrupted" && <p className="w-full text-warn">Review its work before retrying this task.</p>}
              {active && (task.status === "blocked" || task.status === "failed" || task.status === "interrupted") && <>
                <button type="button" className="settings-button" disabled={busy}
                  onClick={() => void control({ action: "retry", card_id: task.card_id, assignee: assignments[task.card_id] || undefined })}>Retry</button>
                <Select ariaLabel={`Retry assignee for ${task.title}`} size="sm" value={assignments[task.card_id] ?? (task.assignee ?? "")}
                  options={memberOptions} onChange={assignee => setAssignments(previous => ({ ...previous, [task.card_id]: assignee }))} />
                <button type="button" className="settings-button" disabled={busy}
                  onClick={() => void control({ action: "skip", card_id: task.card_id })}>Skip</button>
              </>}
            </li>)}
          </ul>}
          {!open && error && <p role="alert" className="text-neg">{error}</p>}
        </div>
      )}
      {open && <ModalDialog label="Sketchboard plan preview" onClose={() => setOpen(false)} presentation="responsive-panel"
        className="max-w-sm space-y-3 overflow-y-auto rounded-xl border border-line bg-panel p-4 shadow-xl">
        <div className="flex items-center justify-between gap-2">
          <h2 className="text-lg font-semibold text-ink">Plan preview</h2>
          <div className="dialog-actions"><IconButton icon={X} label="Close plan preview" onClick={() => setOpen(false)} /></div>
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
          <LoadingRows label="Checking dependencies" rows={2} />
        ) : (
          <>
            <p className="text-sm text-ink-soft">Each card runs as a task in its own worktree. Arrows mean “run after.”</p>
            <p className="text-xs text-ink-muted">{preview.tasks.length} {preview.tasks.length === 1 ? "task" : "tasks"} · {adapters.length ? `Uses ${adapters.join(" and ")} quota` : "Uses agent quota"}</p>
            <ol className="max-h-72 list-decimal space-y-2 overflow-y-auto ps-5 text-xs">
              {preview.tasks.map(task => <li key={task.card_id}>
                <span className="text-ink">{task.title}</span>
                <Select ariaLabel={`Assignee for ${task.title}`} size="sm"
                  value={assignments[task.card_id] ?? ""} options={memberOptions}
                  onChange={assignee => setAssignments(previous => ({ ...previous, [task.card_id]: assignee }))} />
                {task.dependencies.length > 0 && <p className="text-ink-muted">
                  After {task.dependencies.map(id => preview.tasks.find(parent => parent.card_id === id)?.title ?? id).join(", ")}
                </p>}
              </li>)}
            </ol>
            <div className="dialog-actions flex justify-end"><Button variant="primary" size="lg" disabled={busy || active}
              onClick={() => void deployPlan()}>Run {preview.tasks.length} {preview.tasks.length === 1 ? "task" : "tasks"}</Button></div>
          </>
        )}
      </ModalDialog>}
    </div>
  );
}
