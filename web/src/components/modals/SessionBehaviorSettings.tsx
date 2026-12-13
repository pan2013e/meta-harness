import { Check } from "lucide-react";
import { useState, type CSSProperties } from "react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { Session } from "../../types/api";
import { APPROVAL_MODES } from "../common/approvalModes";
import { Select, Switch } from "../common/FormControls";
import { HelpBubble } from "../common/HelpBubble";
import { AdvancedSettings } from "../common/AdvancedSettings";
import { ProjectGitSettings, SessionGitSettings } from "./GitCheckSettings";
import { hopLimitLabel, isUnlimitedHops, UNLIMITED_HOPS } from "../../hopLimit";

const guidanceOptions = [
  { value: "queue", label: "Queue after the current turn" },
  { value: "interrupt", label: "Interrupt the addressed agent" },
] as const;
const DEFAULT_MAX_HOPS = 12;

export function SessionBehaviorSettings({ session, hops, onHopsChange, advanced }: {
  session: Session;
  hops: number;
  onHopsChange: (value: number) => void;
  advanced?: boolean;
}) {
  const [saving, setSaving] = useState(false);
  const project = useAppStore((state) => state.projects.find((item) => item.id === session.project_id));
  const unlimited = isUnlimitedHops(hops);
  const [lastFiniteHops, setLastFiniteHops] = useState(unlimited ? DEFAULT_MAX_HOPS : hops);
  const sliderHops = unlimited ? lastFiniteHops : hops;
  const minHops = Math.min(2, sliderHops);
  const maxHops = Math.max(32, sliderHops);
  const update = async (change: Partial<Pick<Session, "guidance_mode" | "permission_policy" | "confirm_before_dispatch" |
    "max_hops" | "auto_handoff_on_rate_limit" | "workspace_backend_override" | "check_command_override">>) => {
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

  const changed = Number((session.guidance_mode ?? "queue") !== "queue") + Number(hops !== DEFAULT_MAX_HOPS)
    + Number(!!session.workspace_backend_override) + Number(session.check_command_override != null);
  if (advanced) return <>
    <AdvancedSettings section="session" focusField="session-guidance"
      changed={changed}
      reset={changed ? () => void update({
        guidance_mode: "queue", max_hops: DEFAULT_MAX_HOPS,
        ...(session.isolation_mode === "worktree_per_member" && {
          workspace_backend_override: null, check_command_override: null,
        }),
      }) : undefined}>
      <div className="grid gap-2 sm:grid-cols-2 sm:items-center">
        <label htmlFor="session-guidance">Direct guidance <HelpBubble topic="Direct guidance">Choose how messages beginning with a busy agent’s handle are delivered.</HelpBubble></label>
        <Select id="session-guidance" disabled={saving} value={session.guidance_mode ?? "queue"} options={guidanceOptions}
          onChange={value => void update({ guidance_mode: value === "interrupt" ? "interrupt" : "queue" })} />
      </div>
      <div className="space-y-1">
        <div className="flex items-center gap-1">
          <label htmlFor="session-hop-limit" className="text-sm font-medium">Agent hop limit</label>
          <span className="text-sm tabular-nums text-ink-soft">· {hopLimitLabel(hops)}</span>
          <HelpBubble topic="Agent hop limit">Choose when to confirm another agent-to-agent handoff.</HelpBubble>
        </div>
        <input id="session-hop-limit" type="range" min={minHops} max={maxHops} value={sliderHops} disabled={unlimited}
          aria-valuetext={hopLimitLabel(sliderHops)}
          style={{ "--range-progress": `${100 * (sliderHops - minHops) / (maxHops - minHops)}%` } as CSSProperties}
          className="session-hop-range block w-full disabled:opacity-50" onChange={event => onHopsChange(event.currentTarget.valueAsNumber)} />
        <div className="flex justify-between text-xs tabular-nums text-ink-muted" aria-hidden="true">
          <span>{minHops}</span><span>{maxHops}</span>
        </div>
        <label className="flex min-h-11 items-center justify-between gap-3 text-sm">
          <span>Unlimited hops</span>
          <Switch checked={unlimited} onChange={checked => {
            if (checked) setLastFiniteHops(hops);
            onHopsChange(checked ? UNLIMITED_HOPS : lastFiniteHops);
          }} />
        </label>
        {unlimited && <p className="text-xs text-warn">Agents keep handing off without asking. Use Stop to end a long chain.</p>}
      </div>
      {session.isolation_mode === "worktree_per_member" && <SessionGitSettings key={session.id} session={session} project={project} />}
    </AdvancedSettings>
    {project?.is_git_repo && <ProjectGitSettings key={project.id} project={project} />}
  </>;

  return (
    <>
      <section aria-labelledby="turn-behavior-title" className="space-y-2">
        <h3 id="turn-behavior-title" className="settings-heading">Turn behavior</h3>
        <div className="@container divide-y divide-line rounded-lg border border-line bg-panel">
          <div className="flex items-center justify-between gap-3 px-3.5 py-2.5">
            <div className="flex items-center gap-1">
              <label htmlFor="session-auto-handoff" className="cursor-pointer text-sm font-medium text-ink">Hand off automatically on rate limit</label>
              <HelpBubble topic="Automatic rate-limit handoff">Continue with another eligible agent after verified read-only activity. Work that might have changed files or external state pauses for review.</HelpBubble>
            </div>
            <Switch id="session-auto-handoff" disabled={saving} checked={session.auto_handoff_on_rate_limit ?? false}
              onChange={checked => void update({ auto_handoff_on_rate_limit: checked })} />
          </div>
          <div className="flex items-center justify-between gap-3 px-3.5 py-2.5">
            <div className="flex items-center gap-1">
              <label htmlFor="session-confirm-dispatch" className="cursor-pointer text-sm font-medium text-ink">Confirm agent dispatch</label>
              <HelpBubble topic="Confirm agent dispatch">Ask for approval before the orchestrator sends work to another agent.</HelpBubble>
            </div>
            <Switch
              id="session-confirm-dispatch"
              disabled={saving}
              checked={session.confirm_before_dispatch}
              onChange={(checked) => void update({ confirm_before_dispatch: checked })}
            />
          </div>
        </div>
      </section>
      <fieldset className="min-w-0" disabled={saving}>
        <legend className="settings-heading mb-2"><span className="inline-flex items-center gap-1">
          Approval mode <HelpBubble topic="Approval mode">This setting applies to each persona’s next turn.</HelpBubble>
        </span></legend>
        <div className="divide-y divide-line overflow-hidden rounded-lg border border-line bg-panel">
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
                  <span className="block text-sm font-medium text-ink">{label}</span>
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
    </>
  );
}
