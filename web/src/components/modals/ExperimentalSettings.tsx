import { useId } from "react";
import { useExperimentalSettings } from "../../store/useExperimentalSettings";
import { Switch } from "../common/FormControls";

export function ExperimentalSettings() {
  const id = useId();
  const enabled = useExperimentalSettings((state) => state.sketchboardPlans);
  const setEnabled = useExperimentalSettings((state) => state.setSketchboardPlans);

  return (
    <section className="flex items-center justify-between gap-4 rounded-lg border border-line bg-panel p-4">
      <div className="space-y-1">
        <label htmlFor={id} className="text-sm font-medium">Run Sketchboard cards as a plan</label>
        <p id={id + "-help"} className="text-xs text-ink-muted">
          Preview related cards and run them as tasks in a group chat.
        </p>
      </div>
      <Switch id={id} ariaDescribedBy={id + "-help"} checked={enabled} onChange={setEnabled} />
    </section>
  );
}
