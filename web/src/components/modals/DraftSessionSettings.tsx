import { composerDraftKey, useAppStore, type DraftSettings } from "../../store/useAppStore";
import { APPROVAL_MODES } from "../common/approvalModes";
import { Select, Switch } from "../common/FormControls";
import { OrchestratorPicker } from "../common/OrchestratorPicker";
import { UNLIMITED_HOPS } from "../../hopLimit";

export function DraftSessionSettings() {
  const key = useAppStore(s => composerDraftKey(undefined, s.activeProjectId));
  const draft = useAppStore(s => s.composerDrafts[key]);
  const update = useAppStore(s => s.updateComposerDraft);
  const settings = draft?.settings ?? {};
  const change = (patch: DraftSettings) => update(key, d => ({ settings: { ...d.settings, ...patch } }));
  return <fieldset disabled={draft?.sending} className="settings-card space-y-4 text-sm">
    <h2 className="settings-heading">New session</h2>
    <p className="text-xs text-ink-muted">These choices apply on first send. Closing the draft discards them.</p>
    <div className="flex items-center justify-between gap-2">Orchestrator <OrchestratorPicker className="inline-flex" /></div>
    <label className="flex items-center justify-between gap-2">Confirm agent dispatch
      <Switch checked={settings.confirm_before_dispatch ?? false} onChange={value => change({ confirm_before_dispatch: value })} />
    </label>
    <div className="space-y-1"><label htmlFor="draft-mode">Approval mode</label>
      <Select id="draft-mode" value={settings.permission_policy ?? "approve_for_me"}
        options={APPROVAL_MODES.map(({label, value}) => ({label, value}))}
        onChange={value => change({ permission_policy: APPROVAL_MODES.find(m => m.value === value)?.value })} />
    </div>
    <div className="space-y-1"><label htmlFor="draft-guidance">Direct guidance</label>
      <Select id="draft-guidance" value={settings.guidance_mode ?? "queue"}
        options={[{value: "queue", label: "Queue after the current turn"}, {value: "interrupt", label: "Interrupt the addressed agent"}]}
        onChange={value => change({ guidance_mode: value === "queue" ? "queue" : "interrupt" })} />
    </div>
    <div className="space-y-1"><label htmlFor="draft-hops">Agent hop limit</label>
      <Select id="draft-hops" value={String(settings.max_hops ?? "")}
        options={[{value: "", label: "Use app default"}, ...Array.from({length: 31}, (_, i) => ({ value: String(i+2), label: String(i+2) })),
          {value: String(UNLIMITED_HOPS), label: "Unlimited"}]}
        onChange={value => change({max_hops: value ? Number(value) : undefined})} />
    </div>
  </fieldset>;
}
