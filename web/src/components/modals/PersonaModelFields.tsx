import { useId, useMemo } from "react";
import type { AdapterModelCatalog } from "../../types/api";
import { Select } from "../common/FormControls";

export interface PersonaModel {
  active_model: string | null;
  active_effort: string | null;
}

export function PersonaModelFields({ label, catalog, model, effort, disabled, onChange }: {
  label: string;
  catalog?: AdapterModelCatalog;
  model: string | null;
  effort: string | null;
  disabled: boolean;
  onChange: (value: Partial<PersonaModel>) => void;
}) {
  const modelId = useId();
  const effortId = useId();
  const effortsFor = (value: string | null) =>
    catalog?.model_details?.find((choice) => choice.value === value)?.supported_efforts ?? catalog?.efforts ?? [];
  const models = useMemo(() => catalog?.models ?? [], [catalog?.models]);
  const efforts = useMemo(() => effortsFor(model), [catalog, model]); // eslint-disable-line react-hooks/exhaustive-deps

  const modelOptions = useMemo(() => {
    const items = [{ value: "", label: "Inherit harness default" }];
    if (model && !models.some((choice) => choice.value === model)) {
      items.push({ value: model, label: model });
    }
    for (const choice of models) {
      items.push({ value: choice.value, label: choice.label });
    }
    return items;
  }, [model, models]);

  const effortOptions = useMemo(() => {
    const items = [{ value: "", label: "Inherit harness default" }];
    if (effort && !efforts.some((choice) => choice.value === effort)) {
      items.push({ value: effort, label: effort });
    }
    for (const choice of efforts) {
      items.push({ value: choice.value, label: choice.label });
    }
    return items;
  }, [effort, efforts]);

  return (
    <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
      <div className="space-y-1">
        <label htmlFor={modelId} className="block text-[11px] font-medium text-ink-soft">
          Model
        </label>
        <Select
          id={modelId}
          ariaLabel={`${label} model`}
          value={model ?? ""}
          options={modelOptions}
          disabled={disabled}
          onChange={(next) => {
            const active_model = next || null;
            onChange({
              active_model,
              ...(effort && !effortsFor(active_model).some((choice) => choice.value === effort)
                ? { active_effort: null }
                : {}),
            });
          }}
        />
      </div>
      <div className="space-y-1">
        <label htmlFor={effortId} className="block text-[11px] font-medium text-ink-soft">
          Reasoning effort
        </label>
        <Select
          id={effortId}
          ariaLabel={`${label} effort`}
          value={effort ?? ""}
          options={effortOptions}
          disabled={disabled}
          onChange={(next) => onChange({ active_effort: next || null })}
        />
      </div>
    </div>
  );
}
