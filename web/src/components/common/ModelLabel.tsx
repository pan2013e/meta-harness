import type { AdapterModelCatalog } from "../../types/api";
import { Tooltip } from "./Tooltip";

export function modelDisplayName(model: string, catalog?: AdapterModelCatalog): string {
  return (model === "default" ? catalog?.default_model_label : undefined)
    ?? catalog?.model_details?.find((choice) => choice.value === model)?.label
    ?? catalog?.models.find((choice) => choice.value === model)?.label
    ?? model;
}

export function ModelLabel({ catalog, model }: { catalog?: AdapterModelCatalog; model: string }) {
  const label = modelDisplayName(model, catalog);
  return label === model ? <span>{model}</span> : <Tooltip text={model}><span>{label}</span></Tooltip>;
}
