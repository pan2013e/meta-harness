import { AlertCircle } from "lucide-react";
import type { AdapterModelCatalog, AdapterModelPref } from "../../types/api";
import { Button } from "../common/Button";
import { Select } from "../common/FormControls";

type Preferences = Pick<AdapterModelPref, "default_model" | "default_effort">;

export function HarnessModelDefaults({ name, catalog, preferences, saving, loading, retrying, onRetry, onChange }: {
  name: string;
  catalog?: AdapterModelCatalog;
  preferences?: Preferences;
  saving: boolean;
  loading: boolean;
  retrying: boolean;
  onRetry: () => void;
  onChange: (values: Partial<Preferences>) => void;
}) {
  const choices = catalog?.model_details?.length ? catalog.model_details : catalog?.models ?? [];
  const details = catalog?.model_details ?? [];
  const selected = preferences?.default_model ?? "";
  const defaultLabel = catalog?.default_model_label?.trim()
    || (catalog?.live_catalog === true ? details.find((model) => model.is_default)?.label : undefined);
  const effortsFor = (model: string) => {
    const compatible = details.find(({ value }) => value === model)?.supported_efforts;
    return compatible?.length ? compatible : catalog?.efforts ?? [];
  };

  return (
    <div className="grid gap-3 border-t border-line pt-3 sm:grid-cols-2">
      <div className="min-w-0 space-y-1">
        <span className="block text-xs font-medium text-ink-soft">Default model</span>
        <Select ariaLabel={`${name} default model`} value={selected} disabled={saving}
          options={[
            { value: "", label: defaultLabel ? `Harness default · ${defaultLabel}` : "Harness default" },
            ...(selected && !choices.some(({ value }) => value === selected)
              ? [{ value: selected, label: selected }] : []),
            ...choices.map(({ value, label }) => ({ value, label })),
          ]}
          onChange={(value) => {
            const previousEffort = preferences?.default_effort;
            const clearEffort = previousEffort && !effortsFor(value).some(({ value }) => value === previousEffort);
            onChange({ default_model: value || null, ...(clearEffort ? { default_effort: null } : {}) });
          }}
        />
        {!loading && catalog?.live_catalog === false && choices.length > 0 && (
          <div className="flex items-center gap-2 text-xs text-warn">
            <AlertCircle size={14} strokeWidth={1.75} className="shrink-0" aria-hidden="true" />
            <p>Couldn’t load the live model list. Showing built-in models.</p>
            <Button size="sm" variant="ghost" loading={retrying} onClick={onRetry}>Retry</Button>
          </div>
        )}
      </div>
      <div className="min-w-0 space-y-1">
        <span className="block text-xs font-medium text-ink-soft">Default reasoning effort</span>
        <Select ariaLabel={`${name} default effort`} value={preferences?.default_effort ?? ""} disabled={saving}
          options={[{ value: "", label: "Harness default" }, ...effortsFor(selected)]}
          onChange={(value) => onChange({ default_effort: value || null })}
        />
      </div>
    </div>
  );
}
