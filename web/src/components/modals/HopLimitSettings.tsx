import { useState } from "react";
import { isUnlimitedHops, UNLIMITED_HOPS } from "../../hopLimit";
import { Button } from "../common/Button";
import { Switch } from "../common/FormControls";
import { NumberStepper } from "../common/NumberStepper";
import { SettingRow } from "../common/SettingRow";

export const DEFAULT_HOPS = 12;

export function HopLimitSettings({ id, value, appDefault, onChange }: {
  id: string;
  value: number;
  appDefault: number;
  onChange: (hops: number | undefined) => void;
}) {
  const unlimited = isUnlimitedHops(value);
  const [lastFinite, setLastFinite] = useState(isUnlimitedHops(appDefault) ? DEFAULT_HOPS : appDefault);
  const finite = unlimited ? lastFinite : value;
  return <div className="divide-y divide-line">
    <div className="space-y-2 py-2">
      <SettingRow label="Agent hop limit" htmlFor={id} stacked="mobile" description="Pause for confirmation after this many agent handoffs.">
        <NumberStepper id={id} label="Agent hop limit" unit="hops" value={finite} min={Math.min(2, finite)}
          max={Math.max(32, finite)} disabled={unlimited} onChange={onChange} />
      </SettingRow>
      {value === appDefault ? <p className="text-xs text-ink-muted">App default</p> :
        <Button size="sm" variant="ghost" onClick={() => onChange(undefined)}>
          Use app default ({isUnlimitedHops(appDefault) ? "unlimited" : appDefault})
        </Button>}
    </div>
    <div className="py-2">
      <SettingRow label="Unlimited hops" htmlFor={`${id}-unlimited`}
        description={unlimited ? "Use Stop to end a long chain." : undefined}>
        <Switch id={`${id}-unlimited`} checked={unlimited} className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" onChange={checked => {
          if (checked) setLastFinite(value);
          onChange(checked ? UNLIMITED_HOPS : lastFinite);
        }} />
      </SettingRow>
    </div>
  </div>;
}
