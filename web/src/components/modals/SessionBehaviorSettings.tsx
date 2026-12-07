import { Check } from "lucide-react";
import { useState, type CSSProperties } from "react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { Session } from "../../types/api";
import { APPROVAL_MODES } from "../common/approvalModes";
import { Select, Switch } from "../common/FormControls";
import { HelpBubble } from "../common/HelpBubble";
import { ProjectGitSettings, SessionGitSettings } from "./GitCheckSettings";

const guidanceOptions = [
  { value: "queue", label: "Queue after the current turn" },
  { value: "interrupt", label: "Interrupt the addressed agent" },
] as const;

export function SessionBehaviorSettings({ session, hops, onHopsChange }: {
  session: Session;
  hops: number;
  onHopsChange: (value: number) => void;
}) {
  const [saving, setSaving] = useState(false);
  const project = useAppStore((state) => state.projects.find((item) => item.id === session.project_id));
  const minHops = Math.min(2, session.max_hops);
  const maxHops = Math.max(16, session.max_hops);
  const update = async (change: Partial<Pick<Session, "guidance_mode" | "permission_policy" | "confirm_before_dispatch">>) => {
    setSaving(true);
    try {
      const result = await api.patchSession(session.id, change);
      useAppStore.getState().handleWsEvent({ type: "session.updated", session: result.session });
    } catch (error) {
      reportInAppError(error);
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <section aria-labelledby="turn-behavior-title" className="space-y-2">
        <h3 id="turn-behavior-title" className="settings-heading">Turn behavior</h3>
        <div className="@container divide-y divide-line rounded-[10px] border border-line bg-panel">
          <div className="grid items-center gap-2.5 px-3.5 py-2.5 @min-[30rem]:grid-cols-[minmax(0,1fr)_14rem]">
            <div className="flex items-center gap-1">
              <label htmlFor="session-guidance" className="block text-[13px] font-medium text-ink">Direct guidance</label>
              <HelpBubble topic="Direct guidance">
                For messages that begin with a busy agent’s @handle.
              </HelpBubble>
            </div>
            <Select
              id="session-guidance"
              disabled={saving}
              value={session.guidance_mode ?? "queue"}
              options={guidanceOptions}
              onChange={(value) => void update({ guidance_mode: value === "interrupt" ? "interrupt" : "queue" })}
            />
          </div>
          <div className="flex items-center justify-between gap-3 px-3.5 py-2.5">
            <div className="flex items-center gap-1">
              <label htmlFor="session-confirm-dispatch" className="cursor-pointer text-[13px] font-medium text-ink">Confirm agent dispatch</label>
              <HelpBubble topic="Confirm agent dispatch">Ask for approval before the orchestrator sends work to another agent.</HelpBubble>
            </div>
            <Switch
              id="session-confirm-dispatch"
              disabled={saving}
              checked={session.confirm_before_dispatch}
              onChange={(checked) => void update({ confirm_before_dispatch: checked })}
            />
          </div>
          <div className="px-3.5 py-2.5">
            <div className="flex items-center justify-between gap-3">
              <div className="flex items-center gap-1">
                <label htmlFor="session-hop-limit" className="text-[13px] font-medium text-ink">Agent hop limit</label>
                <HelpBubble topic="Agent hop limit">After this many agent-to-agent handoffs, you choose whether to continue.</HelpBubble>
              </div>
              <output htmlFor="session-hop-limit" className="rounded bg-brand-soft px-2 py-0.5 font-mono text-[11px] text-brand-ink">{hops} hops</output>
            </div>
            <input
              id="session-hop-limit"
              type="range"
              min={minHops}
              max={maxHops}
              value={hops}
              aria-valuetext={`${hops} hops`}
              style={{ "--range-progress": `${100 * (hops - minHops) / (maxHops - minHops)}%` } as CSSProperties}
              className="session-hop-range mt-1.5 block w-full"
              onChange={(event) => onHopsChange(event.currentTarget.valueAsNumber)}
            />
            <div aria-hidden="true" className="flex justify-between font-mono text-[10px] text-ink-muted"><span>{minHops}</span><span>{maxHops}</span></div>
          </div>
        </div>
      </section>
      <fieldset className="min-w-0" disabled={saving}>
        <legend className="settings-heading mb-2"><span className="inline-flex items-center gap-1">
          Approval mode <HelpBubble topic="Approval mode">This setting applies to each persona’s next turn.</HelpBubble>
        </span></legend>
        <div className="divide-y divide-line overflow-hidden rounded-[10px] border border-line bg-panel">
          {APPROVAL_MODES.map(({ value, label, description, Icon }) => {
            const selected = session.permission_policy === value;
            return (
              <label
                key={value}
                className={`relative flex cursor-pointer items-center gap-3 px-3.5 py-2.5 has-[:focus-visible]:outline-2 has-[:focus-visible]:-outline-offset-2 has-[:focus-visible]:outline-brand-ink ${
                  selected ? "bg-brand-soft/80" : "hover:bg-hover"
                }`}
              >
                <input
                  type="radio"
                  className="sr-only"
                  name="session-approval"
                  checked={selected}
                  value={value}
                  aria-label={label}
                  aria-describedby={`session-approval-${value}`}
                  onChange={() => void update({ permission_policy: value })}
                />
                <Icon aria-hidden="true" className={`h-4 w-4 shrink-0 ${selected ? "text-brand-ink" : "text-ink-muted"}`} />
                <span className="min-w-0 flex-1">
                  <span className="block text-[13px] font-medium text-ink">{label}</span>
                  <span id={`session-approval-${value}`} className="mt-0.5 block text-xs leading-snug text-ink-muted">{description}</span>
                </span>
                <span aria-hidden="true" className={`grid h-4 w-4 shrink-0 place-items-center rounded-full border ${selected ? "border-brand-ink text-brand-ink" : "border-line-strong"}`}>
                  {selected && <Check className="h-3 w-3" strokeWidth={3} />}
                </span>
              </label>
            );
          })}
        </div>
      </fieldset>
      {session.isolation_mode === "worktree_per_member" && <SessionGitSettings key={session.id} session={session} project={project} />}
      {project?.is_git_repo && <ProjectGitSettings key={project.id} project={project} />}
    </>
  );
}
