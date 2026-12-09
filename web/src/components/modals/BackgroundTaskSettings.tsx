import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import type { AdapterModelCatalog, BackgroundTaskSettings as Settings, UtilityModelRule } from "../../types/api";
import { AdvancedSettings } from "../common/AdvancedSettings";
import { Button } from "../common/Button";
import { Select, Switch } from "../common/FormControls";
import { LoadingRows } from "../common/LoadingRows";
import { HelpBubble } from "../common/HelpBubble";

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

export function BackgroundTaskSettings({ catalogs }: { catalogs: Record<string, AdapterModelCatalog> }) {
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
  const changed = tasks.filter(([id, , , effort]) => {
    const rule = settings?.utility_models[id];
    return rule && (rule.model !== "auto" || rule.effort !== effort || Object.keys(rule.overrides).length);
  }).length;
  const efforts = [...new Map(Object.values(catalogs).flatMap(catalog => catalog.efforts).map(effort => [effort.value, effort])).values()];
  const allModels = [...new Map(Object.values(catalogs).flatMap(catalog => catalog.models).map(model => [model.value, model])).values()];
  return <section className="settings-card space-y-3" aria-label="Background tasks">
    <h3 className="settings-heading">Background tasks</h3>
    <p className="text-xs text-ink-muted">Session titles, memory curation, and message routing use small, fast models by default.</p>
    {error && <p role="alert">Background settings unavailable. <Button size="sm" onClick={() => { setError(false); setAttempt(value => value + 1); }}>Retry</Button></p>}
    {!settings && !error && <LoadingRows label="Loading background settings" rows={1} />}
    {settings && <>
      <div className="flex items-center justify-between gap-2"><span>Save project memory automatically</span>
        <Switch ariaLabel="Save project memory automatically" disabled={busy} checked={settings.automatic_memory}
          onChange={automatic_memory => void save({ ...settings, automatic_memory })} /></div>
      <AdvancedSettings section="background-tasks" count={tasks.length} changed={changed}
        reset={changed ? () => void save({ ...settings, utility_models: { titles: defaults("low"), memory_curation: defaults("low"), routing: defaults("high") } }) : undefined}>
        {tasks.map(([id, label, help, defaultEffort]) => {
          const rule = settings.utility_models[id];
          return <div key={id} className="space-y-2 border-b border-line pb-3">
            <div className="grid gap-2 sm:grid-cols-[1fr_1fr_auto] sm:items-center">
              <div><p>{label}</p><p className="text-xs text-ink-muted">{help}</p></div>
              <div className="grid min-w-0 grid-cols-2 gap-2">
                <Select ariaLabel={`${label} model`} disabled={busy} value={rule.model} options={[...modelModes, ...allModels]} onChange={model => update(id, { ...rule, model })} />
                <Select ariaLabel={`${label} effort`} disabled={busy || !efforts.length} value={rule.effort}
                  options={efforts.length ? efforts : [{ value: rule.effort, label: "Harness controlled" }]} onChange={effort => update(id, { ...rule, effort })} />
              </div>
              <Button size="sm" variant="ghost" disabled={busy} onClick={() => update(id, defaults(defaultEffort))}>Reset</Button>
            </div>
            <AdvancedSettings section={`utility.${id}`} label="Per-harness models" count={Object.keys(catalogs).length}>
              {Object.entries(catalogs).map(([adapter, catalog]) => <div className="grid gap-1 sm:grid-cols-2 sm:items-center" key={adapter}>
                <span>{adapter} <HelpBubble topic={`${label} on ${adapter}`}>This choice overrides the task model for this harness.</HelpBubble></span>
                <Select ariaLabel={`${label} model for ${adapter}`} value={rule.overrides[adapter] ?? "inherit"} disabled={busy}
                  options={[{ value: "inherit", label: "Use task setting" }, ...modelModes.map(mode => mode.value === "auto"
                    ? { ...mode, label: familyModel(catalog, adapter) ?? "Auto · using harness default" } : mode), ...catalog.models]}
                  onChange={value => { const overrides = { ...rule.overrides }; if (value === "inherit") delete overrides[adapter]; else overrides[adapter] = value; update(id, { ...rule, overrides }); }} />
              </div>)}
            </AdvancedSettings>
          </div>;
        })}
      </AdvancedSettings>
    </>}
  </section>;
}
