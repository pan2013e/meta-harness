import { Minus, Plus } from "lucide-react";
import { useState } from "react";
import { IconButton } from "./IconButton";

export function NumberStepper({ id, label, value, min, max, unit, disabled, onChange }: {
  id?: string;
  label: string;
  value: number;
  min: number;
  max: number;
  unit?: string;
  disabled?: boolean;
  onChange: (value: number) => void;
}) {
  const [draft, setDraft] = useState<string>();
  const clamp = (number: number) => Math.min(max, Math.max(min, Math.round(number)));
  const step = (delta: number) => {
    setDraft(undefined);
    onChange(clamp(value + delta));
  };
  return (
    <div className="flex items-center gap-1">
      <IconButton icon={Minus} label={`Decrease ${label.toLowerCase()}`} size="sm"
        className="pointer-coarse:min-h-11 pointer-coarse:min-w-11"
        disabled={disabled || value <= min} onClick={() => step(-1)} />
      <div className="flex items-center gap-1 rounded-control border border-line bg-inset px-1.5 focus-within:border-brand">
        <input id={id} aria-label={label} type="number" min={min} max={max} value={draft ?? value}
          aria-valuetext={unit ? `${draft ?? value} ${unit}` : undefined}
          disabled={disabled} inputMode="numeric" className="number-stepper-input h-7 w-12 bg-transparent text-center text-sm tabular-nums focus:outline-none pointer-coarse:min-h-11"
          onChange={event => setDraft(event.currentTarget.value)}
          onKeyDown={event => {
            if (event.key === "Enter") {
              event.preventDefault();
              event.currentTarget.blur();
            } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
              event.preventDefault();
              step(event.key === "ArrowUp" ? 1 : -1);
            }
          }}
          onBlur={event => {
            const number = event.currentTarget.valueAsNumber;
            setDraft(undefined);
            if (Number.isFinite(number) && clamp(number) !== value) onChange(clamp(number));
          }} />
        {unit && <span aria-hidden="true" className="text-xs text-ink-muted">{unit}</span>}
      </div>
      <IconButton icon={Plus} label={`Increase ${label.toLowerCase()}`} size="sm"
        className="pointer-coarse:min-h-11 pointer-coarse:min-w-11"
        disabled={disabled || value >= max} onClick={() => step(1)} />
    </div>
  );
}
