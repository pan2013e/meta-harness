import type { AdapterModelCatalog } from "../../types/api";
import { Tooltip } from "./Tooltip";

export function ModelLabel({ catalog, model }: { catalog?: AdapterModelCatalog; model: string }) {
  const label = catalog?.model_details?.find((choice) => choice.value === model)?.label
    ?? catalog?.models.find((choice) => choice.value === model)?.label
    ?? model;
  return label === model ? <span>{model}</span> : <Tooltip text={model}><span>{label}</span></Tooltip>;
}
