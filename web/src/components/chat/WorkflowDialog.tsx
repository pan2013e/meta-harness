import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useChatStoreApi } from "../../store/chatStore";
import type { Session, SessionMember, WorkflowRole, WorkflowStep, WorkflowTemplate } from "../../types/api";
import { Button } from "../common/Button";
import { Select, Switch } from "../common/FormControls";
import { ModalDialog } from "../modals/ModalDialog";

import { workflowTitles } from "./workflowTemplates";

const stepLabels: Record<WorkflowRole, string> = {
  implement: "Implement", review: "Review", test: "Test", investigate: "Investigate", explain: "Explain",
};

const stepInstructions: Record<WorkflowRole, string> = {
  implement: "Implement the requested change and integrate the result.",
  review: "Review the integrated changes against the request.",
  test: "",
  investigate: "Investigate the evidence and report the findings.",
  explain: "Explain the findings and any remaining uncertainty.",
};

export function WorkflowDialog({ session, members, preferred, seed, onClose }: {
  session: Session; members: SessionMember[]; preferred?: string; seed: string; onClose: () => void;
}) {
  const store = useChatStoreApi();
  const [template, setTemplate] = useState<WorkflowTemplate>("implement_review_test");
  const [task, setTask] = useState(seed);
  const [command, setCommand] = useState("");
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [steps, setSteps] = useState(() => makeSteps("implement_review_test"));
  const project = session.archived_at == null && !session.side_chat_parent_id && session.isolation_mode === "worktree_per_member";

  function makeSteps(kind: WorkflowTemplate): WorkflowStep[] {
    const writer = members.find(member => member.handle === preferred && !member.read_only) ?? members.find(member => !member.read_only);
    const investigator = members.find(member => member.handle === preferred) ?? members[0];
    const roles: WorkflowRole[] = kind === "implement_review_test" ? ["implement", "review", "test"] : ["investigate", "explain"];
    return roles.map(role => ({
      role, instruction: stepInstructions[role], optional: false,
      assignee: (role === "implement" ? writer : role === "review" ? members.find(member => member.handle !== writer?.handle)
        : role === "test" ? undefined : investigator)?.handle ?? null,
    }));
  }

  useEffect(() => {
    const controller = new AbortController();
    void api.workflowOptions(session.id, controller.signal).then(result => {
      if (!controller.signal.aborted) setCommand(result.check_command ?? "");
    }).catch(cause => {
      if (!controller.signal.aborted) setError(cause instanceof Error ? cause.message : String(cause));
    }).finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [session.id]);

  function change(role: WorkflowRole, patch: Partial<WorkflowStep>) {
    setSteps(current => current.map(step => step.role === role ? { ...step, ...patch } : step));
  }

  const builder = steps.find(step => step.role === "implement")?.assignee;
  const reviewer = steps.find(step => step.role === "review")?.assignee;
  const builderAdapter = members.find(member => member.handle === builder)?.adapter_id;
  const reviewerAdapter = members.find(member => member.handle === reviewer)?.adapter_id;

  async function run() {
    setBusy(true);
    setError("");
    try {
      const result = await api.startWorkflow(session.id, {
        template, task, steps, check_command: template === "implement_review_test" ? command : null,
      });
      store.getState().handleWsEvent({ type: "sketchboard.plan_updated", session_id: session.id, run: result });
      onClose();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally { setBusy(false); }
  }

  return <ModalDialog label="Workflow preview" onClose={onClose} presentation="mobile-full-height"
    className="max-w-xl overflow-y-auto border border-line bg-panel">
    <div className="space-y-3 p-4">
      <h2 className="text-base font-semibold">Workflow preview</h2>
      {!project ? <p role="status" className="text-sm text-warn">Open a group chat with isolated Git worktrees to run a workflow.</p> : <>
        <Select ariaLabel="Workflow template" className="pointer-coarse:min-h-11" value={template} options={Object.entries(workflowTitles).map(([value, label]) => ({ value, label }))}
          onChange={value => {
            const next = value as WorkflowTemplate;
            setTemplate(next);
            setSteps(makeSteps(next));
          }} />
        <label className="block space-y-1 text-sm">Task
          <textarea className="mh-input min-h-20! py-2!" maxLength={12000} value={task} onChange={event => setTask(event.target.value)} />
        </label>
        <ol className="divide-y divide-line rounded-md border border-line">
          {steps.map((step, index) => <li key={step.role} className="space-y-2 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="text-sm font-semibold">{stepLabels[step.role]}</h3>
              <span className="text-xs text-ink-muted">{index > 0 ? `After ${stepLabels[steps[index - 1].role]} · ` : ""}
                {step.role === "test" ? "Server check" : step.role === "implement" ? "Current permissions" : "Read only"}
              </span>
            </div>
            {step.role === "test" ? <label className="block space-y-1 text-sm">Check command
              <input className="mh-input font-mono" maxLength={8000} disabled={loading} value={command} onChange={event => setCommand(event.target.value)} />
            </label> : <>
              <Select size="sm" className="pointer-coarse:min-h-11" ariaLabel={`${stepLabels[step.role]} assignee`} value={step.assignee ?? ""}
                options={[{ value: "", label: "Unassigned · wait for a member" }, ...members
                  .filter(member => step.role === "implement" ? !member.read_only : step.role !== "review" || member.handle !== builder)
                  .map(member => ({ value: member.handle, label: `@${member.handle}` }))]}
                onChange={assignee => change(step.role, { assignee: assignee || null })} />
              <textarea aria-label={`${stepLabels[step.role]} instructions`} className="mh-input min-h-20! py-2!"
                maxLength={8000} value={step.instruction} onChange={event => change(step.role, { instruction: event.target.value })} />
            </>}
            {step.role === "explain" && <label className="flex items-center justify-between gap-2 text-sm">Optional step
              <Switch checked={step.optional} onChange={optional => change("explain", { optional })} />
            </label>}
            {step.role === "review" && !step.assignee && <p className="text-xs text-warn">The workflow pauses here until a distinct reviewer is assigned.</p>}
            {step.role === "review" && builderAdapter && reviewerAdapter === builderAdapter && <p className="text-xs text-warn">
              These members share the {builderAdapter} quota pool.
            </p>}
          </li>)}
        </ol>
      </>}
      {error && <p role="alert" className="text-sm text-neg">{error}</p>}
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" className="pointer-coarse:min-h-11" onClick={onClose} disabled={busy}>Cancel</Button>
        <Button type="button" variant="primary" className="pointer-coarse:min-h-11" disabled={!project || busy || loading || !task.trim()
          || template === "implement_review_test" && (!command.trim() || !!builder && builder === reviewer)}
          onClick={() => void run()}>Run workflow</Button>
      </div>
    </div>
  </ModalDialog>;
}
