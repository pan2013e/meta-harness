import { useState } from "react";
import { api } from "../../api/client";
import { useChatStore, useChatStoreApi } from "../../store/chatStore";
import type { SketchboardPlanControl, SketchboardPlanRun } from "../../types/api";
import { Button } from "../common/Button";
import { Select } from "../common/FormControls";

export function WorkflowControls({ plan }: { plan: SketchboardPlanRun }) {
  const store = useChatStoreApi();
  const members = useChatStore(state => state.members);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [replacement, setReplacement] = useState("");
  const workflow = plan.workflow;
  if (!workflow || plan.status === "completed" || plan.status === "cancelled") return null;
  const paused = plan.status === "paused";
  const step = plan.tasks.find(task => !["done", "skipped"].includes(task.status));
  const role = workflow.steps.find(item => item.role === step?.card_id);
  const builder = plan.tasks.find(task => task.card_id === "implement")?.assignee;
  const choices = members.filter(member => role?.role === "implement" ? !member.read_only
    : role?.role !== "review" || member.handle !== builder);

  async function act(action: SketchboardPlanControl) {
    setError("");
    setBusy(true);
    try {
      const run = await api.controlSketchboardPlan(plan.session_id, plan.id, action);
      store.getState().handleWsEvent({ type: "sketchboard.plan_updated", session_id: plan.session_id, run });
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally { setBusy(false); }
  }

  return <div className="space-y-2 border-t border-line pt-2">
    {workflow.reviewers_shared_quota && <p className="text-warn">The implementer and reviewer share a quota pool.</p>}
    {paused && !workflow.requested_fixes && step && role?.role !== "test" && <div className="flex flex-wrap items-center gap-2">
      <Select size="sm" ariaLabel="Replacement member" value={replacement}
        options={[{ value: "", label: "Choose replacement" }, ...choices.map(member => ({ value: member.handle, label: `@${member.handle}` }))]}
        onChange={setReplacement} />
      <Button type="button" size="sm" disabled={!replacement || busy} onClick={() => void act({ action: "retry", card_id: step.card_id, assignee: replacement })}>Assign</Button>
    </div>}
    {paused && workflow.requested_fixes && <p className="whitespace-pre-wrap break-words text-warn">{workflow.requested_fixes}</p>}
    {error && <p role="alert" className="text-neg">{error}</p>}
    <div className="flex flex-wrap gap-2">
      <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => void act({ action: "cancel" })}>Stop workflow</Button>
      {paused && workflow.requested_fixes && <Button type="button" size="sm" variant="primary" disabled={busy}
        onClick={() => void act({ action: "fix" })}>Fix and re-review</Button>}
      {paused && !workflow.requested_fixes && <>
        {step?.status === "failed" || step?.status === "interrupted" ? <Button type="button" size="sm" disabled={busy}
          onClick={() => step && void act({ action: "retry", card_id: step.card_id })}>Reset step</Button> : null}
        {role?.optional && step && <Button type="button" size="sm" disabled={busy}
          onClick={() => void act({ action: "skip", card_id: step.card_id })}>Skip optional step</Button>}
        <Button type="button" size="sm" variant="primary" disabled={busy} onClick={() => void act({ action: "resume" })}>Resume workflow</Button>
      </>}
    </div>
  </div>;
}
