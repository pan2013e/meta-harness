import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import type { AdapterModelCatalog, AdapterConfig, BackgroundTaskSettings as Settings, UtilityModelRule } from "../../types/api";
import { AdvancedSettings } from "../common/AdvancedSettings";
import { Button } from "../common/Button";
import { Select, Switch } from "../common/FormControls";
import { LoadingRows } from "../common/LoadingRows";
import { SettingRow } from "../common/SettingRow";

const tasks = [
  ["titles", "Session titles", "Names new sessions from the first message.", "low"],
  ["memory_curation", "Memory curation", "Chooses what to save to project memory after each job.", "low"],
  ["routing", "Message routing", "Works out who an ambiguous message is for.", "high"],
] as const;
const defaults = (effort: string): UtilityModelRule => ({ model: "auto", effort, overrides: {} });
const modelModes = [
  { value: "auto", label: "Auto · latest small model" },
  { value: "member", label: "Same as the member’s model" },
  { value: "harness_default", label: "Harness default" },
];

function familyModel(catalog: AdapterModelCatalog, adapter: string) {
  const family = ({ claude: "haiku", codex: "luna", antigravity: "hydrogen" } as Record<string, string>)[adapter];
  return family && catalog.models.filter(choice => choice.value.toLowerCase().includes(family))
    .sort((a, b) => b.value.localeCompare(a.value, undefined, { numeric: true }))[0]?.label;
}

export function BackgroundTaskSettings({ catalogs, adapters }: { catalogs: Record<string, AdapterModelCatalog>; adapters: Record<string, AdapterConfig> }) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    const request = new AbortController();
    void api.backgroundTasks(request.signal).then(setSettings).catch(() => { if (!request.signal.aborted) setError(true); });
    return () => request.abort();
  }, [attempt]);
  const save = async (next: Settings) => {
    setBusy(true);
    try { setSettings(await api.saveBackgroundTasks(next)); notifyInApp("Saved.", "success"); }
    catch (cause) { reportInAppError(cause); }
    finally { setBusy(false); }
  };
  const update = (task: typeof tasks[number][0], rule: UtilityModelRule) => {
    if (settings && !busy) void save({ ...settings, utility_models: { ...settings.utility_models, [task]: rule } });
  };
  const efforts = [...new Map(Object.values(catalogs).flatMap(catalog => catalog.efforts).map(effort => [effort.value, effort])).values()];
  const allModels = [...new Map(Object.values(catalogs).flatMap(catalog => catalog.models).map(model => [model.value, model])).values()];
  return <section className="settings-card space-y-3" aria-label="Background tasks">
    <h3 className="settings-heading">Background tasks</h3>
    <p className="text-xs text-ink-muted">Session titles, memory curation, and message routing use small, fast models by default.</p>
    {error && <p role="alert">Background settings unavailable. <Button size="sm" onClick={() => { setError(false); setAttempt(value => value + 1); }}>Retry</Button></p>}
    {!settings && !error && <LoadingRows label="Loading background settings" rows={1} />}
    {settings && <>
      <SettingRow label="Save project memory automatically" htmlFor="background-memory"
        description="Save useful outcomes from completed project work.">
        <Switch id="background-memory" disabled={busy} checked={settings.automatic_memory}
          onChange={automatic_memory => void save({ ...settings, automatic_memory })} />
      </SettingRow>
      <div className="divide-y divide-line border-t border-line">
        {tasks.map(([id, label, help, defaultEffort]) => {
          const rule = settings.utility_models[id];
          const changed = rule.model !== "auto" || rule.effort !== defaultEffort || Object.keys(rule.overrides).length > 0;
          const effortOptions = efforts.some(choice => choice.value === rule.effort)
            ? efforts
            : [{ value: rule.effort, label: efforts.length ? rule.effort : "Harness controlled" }, ...efforts];
          return <div key={id} className="py-3">
            <SettingRow label={label} description={help} stacked>
              <div className="@container">
                <div className="grid min-w-0 gap-2 @sm:grid-cols-[minmax(0,1fr)_minmax(7rem,auto)]">
                  <Select ariaLabel={`${label} model`} disabled={busy} value={rule.model}
                    options={[...modelModes, ...allModels]} onChange={model => update(id, { ...rule, model })} />
                  <Select ariaLabel={`${label} effort`} disabled={busy || !efforts.length} value={rule.effort}
                    options={effortOptions} onChange={effort => update(id, { ...rule, effort })} />
                </div>
              </div>
              {changed && <Button size="sm" variant="ghost" className="mt-2" disabled={busy}
                aria-label={`Reset ${label.toLowerCase()} to defaults`} onClick={() => update(id, defaults(defaultEffort))}>Reset</Button>}
            </SettingRow>
          </div>;
        })}
      </div>
      {Object.keys(catalogs).length > 0 && <AdvancedSettings label="Per-harness models">
        {tasks.map(([id, label]) => {
          const rule = settings.utility_models[id];
          return <fieldset key={id} className="space-y-2 border-b border-line pb-3 last:border-b-0 last:pb-0">
            <legend className="mb-2 text-sm font-semibold text-ink">{label}</legend>
            {Object.entries(catalogs).map(([adapter, catalog]) => {
              const name = adapters[adapter]?.display_name ?? adapter;
              const controlId = `background-${id}-${adapter}`;
              return <SettingRow key={adapter} label={name} htmlFor={controlId} stacked>
                <Select id={controlId} ariaLabel={`${label} model for ${name}`} value={rule.overrides[adapter] ?? "inherit"} disabled={busy}
                  options={[{ value: "inherit", label: "Use task setting" }, ...modelModes.map(mode => mode.value === "auto"
                    ? { ...mode, label: familyModel(catalog, adapter) ?? "Auto · using harness default" } : mode), ...catalog.models]}
                  onChange={value => {
                    const overrides = { ...rule.overrides };
                    if (value === "inherit") delete overrides[adapter];
                    else overrides[adapter] = value;
                    update(id, { ...rule, overrides });
                  }} />
              </SettingRow>;
            })}
          </fieldset>;
        })}
      </AdvancedSettings>}
    </>}
  </section>;
}
