import { useState } from "react";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { useChatStore, useChatStoreApi } from "../../store/chatStore";
import type { AccessScope, ChatMessage, TurnRecovery, TurnRecoveryAction, TurnRecoveryCandidate } from "../../types/api";
import { Button } from "../common/Button";
import { ModalDialog } from "../modals/ModalDialog";
import { Switch } from "../common/FormControls";

type Dialog = "wait" | "resume" | "handoff" | null;

const titles = {
  paused: "Task paused",
  waiting: "Waiting for quota",
  confirm: "Review before continuing",
  expired: "Wait expired",
  handing_off: "Handoff in progress",
  handed_off: "Task handed off",
  resumed: "Task resumed",
  stopped: "Task stopped",
};

function Scope({ label, scope }: { label: string; scope: AccessScope }) {
  if (!scope.writable_paths?.length && !scope.read_only_paths?.length) return null;
  return <div className="break-words">
    <dt className="font-medium text-ink">{label}</dt>
    {!!scope.writable_paths?.length && <dd>Writable paths <span className="font-mono">{scope.writable_paths.join(", ")}</span></dd>}
    {!!scope.read_only_paths?.length && <dd>Read-only paths <span className="font-mono">{scope.read_only_paths.join(", ")}</span></dd>}
  </div>;
}

export function TurnRecoveryCard({ message, actionsEnabled }: { message: ChatMessage; actionsEnabled: boolean }) {
  const recovery = message.metadata.turn_recovery as TurnRecovery;
  const store = useChatStoreApi();
  const session = useChatStore(state => state.activeSession);
  const [dialog, setDialog] = useState<Dialog>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [hours, setHours] = useState(24);
  const [resumeWhenAvailable, setResumeWhenAvailable] = useState(false);
  const [candidates, setCandidates] = useState<TurnRecoveryCandidate[] | null>(null);
  const [target, setTarget] = useState("");
  const candidate = candidates?.find(option => option.target === target);
  const open = ["paused", "waiting", "confirm", "expired"].includes(recovery.state);
  const canAct = actionsEnabled && session?.id === message.session_id && session.archived_at == null;
  const reset = recovery.reset_at == null ? "Reset unknown" : `Resets ${new Date(recovery.reset_at).toLocaleString()}`;

  function selectDialog(next: Dialog) {
    setDialog(next);
    setError("");
    if (next === "wait") {
      setResumeWhenAvailable(recovery.state === "waiting");
      setHours(recovery.expires_at ? Math.max(1, Math.ceil((recovery.expires_at - Date.now()) / 3_600_000)) : 24);
    }
    if (next !== "handoff") return;
    setBusy(true);
    setCandidates(null);
    void api.previewTurnRecovery(message.session_id, message.id).then(result => {
      setCandidates(result.candidates);
      setTarget(result.candidates[0]?.target ?? "");
    }).catch(cause => {
      setError(cause instanceof Error ? cause.message : "Could not load eligible agents.");
    }).finally(() => setBusy(false));
  }

  async function act(action: TurnRecoveryAction) {
    setBusy(true);
    setError("");
    try {
      const { message: updated } = await api.decideTurnRecovery(message.session_id, message.id, action);
      store.getState().handleWsEvent({ type: "chat.message_completed", message: updated });
      setDialog(null);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not update the recovery.");
    } finally {
      setBusy(false);
    }
  }

  const recordedWork = <div className="space-y-1 text-sm text-ink-soft">
    {recovery.revision && dialog !== "handoff" && <p>Saved revision <code>{recovery.revision.slice(0, 12)}</code></p>}
    {recovery.evidence.map(reason => <p key={reason}>{reason}</p>)}
    {recovery.remaining_steps.length > 0 && <div>
      <p className="font-medium text-ink">Remaining steps</p>
      <ul className="list-disc space-y-1 pl-4">
        {recovery.remaining_steps.map((step, index) => <li key={index}>{step}</li>)}
      </ul>
    </div>}
  </div>;

  return <section aria-label="Turn recovery" className="space-y-2 rounded-lg border border-line bg-elevated p-3">
    <div>
      <h3 className="text-sm font-semibold text-ink">{recovery.automatic_transfer && recovery.state === "handing_off"
        ? "Automatic handoff in progress" : recovery.automatic_transfer && recovery.state === "handed_off"
          ? "Task handed off automatically" : titles[recovery.state]}</h3>
      {open && <p className="text-xs text-ink-soft">{recovery.sign_in
        ? `@${message.sender_id} needs to sign in to ${recovery.adapter}.`
        : `${recovery.adapter} quota pool · ${reset}`}</p>}
      {recovery.recipient && <p className="text-xs text-ink-soft">Recipient @{recovery.recipient}</p>}
      {recovery.expires_at && recovery.state === "waiting" && <p className="text-xs text-ink-soft">
        Wait ends {new Date(recovery.expires_at).toLocaleString()}
      </p>}
      {recovery.outcome && <p className="text-xs text-ink-soft">{recovery.outcome}</p>}
    </div>
    {open && <details className="text-xs text-ink-muted">
      <summary className="cursor-pointer">Saved work and remaining steps</summary>
      <div className="mt-2">{recordedWork}</div>
    </details>}
    {error && !dialog && <p role="alert" className="text-xs text-neg">{error}</p>}
    {canAct && (open || recovery.state === "handing_off") && <div className="flex flex-wrap justify-end gap-2">
      <Button size="sm" variant="ghost" disabled={busy} onClick={() => void act({ action: "stop" })}>Stop</Button>
      {open && <>
        {!recovery.sign_in && <Button size="sm" disabled={busy} onClick={() => selectDialog("wait")}>
          {recovery.state === "waiting" ? "Edit wait" : "Wait"}
        </Button>}
        <Button size="sm" disabled={busy} onClick={() => selectDialog("handoff")}>Hand off</Button>
        {recovery.sign_in && <Button size="sm" disabled={busy} onClick={() => {
          const app = useAppStore.getState();
          app.setSettingsSection("harnesses");
          app.setSettingsOpen(true);
        }}>Sign in</Button>}
        <Button size="sm" variant="primary" disabled={busy} onClick={() => selectDialog("resume")}>Resume</Button>
      </>}
    </div>}
    {dialog && <ModalDialog label={dialog === "handoff" ? "Review handoff" : dialog === "wait" ? "Wait for quota" : "Review resume"}
      onClose={() => { if (!busy) selectDialog(null); }} presentation="ios-sheet"
      className="max-w-lg space-y-3 overflow-y-auto border border-line bg-panel p-4">
      <h3 className="text-base font-semibold">{dialog === "handoff" ? "Review handoff" : dialog === "wait" ? "Wait for quota" : "Review resume"}</h3>
      {dialog === "wait" ? <>
        <label className="flex items-center justify-between gap-3 text-sm">
          Resume when available
          <Switch checked={resumeWhenAvailable} disabled={busy} onChange={setResumeWhenAvailable} />
        </label>
        {resumeWhenAvailable && <>
          <p className="text-sm text-ink-soft">Saving this wait authorizes one attempt after the server verifies available quota. Keep the server running. If the task or checkout changes, you’ll be asked to review it.</p>
          {recordedWork}
          {recovery.revision == null && <p className="text-sm text-warn">This checkout needs your review before the task can resume.</p>}
          <label className="flex items-center gap-3 text-sm">Wait limit in hours
            <input type="number" min={1} max={168} value={hours || ""} onChange={event => setHours(Number(event.target.value))}
              className="w-20 rounded-md border border-line bg-elevated px-2 py-1" />
          </label>
        </>}
      </> : recordedWork}
      {dialog === "handoff" && <>
        {!candidates && busy && <p role="status" className="text-sm">Checking available agents…</p>}
        {candidates?.length === 0 && <p className="text-sm text-ink-soft">No eligible agent has usable quota and access to this saved revision.</p>}
        {candidate && <div className="space-y-2 text-sm text-ink-soft">
          <label className="flex flex-wrap items-center gap-2">Recipient
            <select value={target} onChange={event => setTarget(event.target.value)} className="rounded-md border border-line bg-elevated px-2 py-1">
              {candidates?.map(option => <option key={option.target} value={option.target}>@{option.target}</option>)}
            </select>
          </label>
          <p>{candidate.adapter} quota pool · {Math.floor(candidate.quota)}% available</p>
          <p>Revision <code>{candidate.revision.slice(0, 12)}</code> · {candidate.read_only ? "Read only" : "Write access within the original scope"}</p>
          <p>{candidate.context}</p>
          <dl className="space-y-1">
            <Scope label="Task scope" scope={candidate.task_scope} />
            {candidate.inherited_scope.map((scope, index) => <Scope key={index} label="Inherited restrictions" scope={scope} />)}
            <Scope label="Recipient restrictions" scope={candidate.member_scope} />
          </dl>
        </div>}
      </>}
      {error && <p role="alert" className="text-sm text-neg">{error}</p>}
      <div className="flex justify-end gap-2">
        <Button variant="ghost" disabled={busy} onClick={() => selectDialog(null)}>Cancel</Button>
        {dialog === "wait" && <Button variant="primary" disabled={busy || (resumeWhenAvailable && (!Number.isInteger(hours) || hours < 1 || hours > 168))}
          onClick={() => void act({ action: "wait", resume_when_available: resumeWhenAvailable, hours: resumeWhenAvailable ? hours : undefined })}>
          Save wait
        </Button>}
        {dialog === "resume" && <Button variant="primary" disabled={busy} onClick={() => void act({ action: "resume" })}>Resume task</Button>}
        {dialog === "handoff" && candidate && <Button variant="primary" disabled={busy}
          onClick={() => void act({ action: "hand_off", target: candidate.target, preview: candidate.preview })}>Hand off to @{candidate.target}</Button>}
      </div>
    </ModalDialog>}
  </section>;
}
