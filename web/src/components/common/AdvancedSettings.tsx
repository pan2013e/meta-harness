import { useState, type ReactNode } from "react";
import { Disclosure } from "./FormControls";
import { Button } from "./Button";
import { confirm } from "./confirm";
import { Badge } from "./Badge";

export function AdvancedSettings({ children, changed = 0, open, onOpenChange, reveal, reset, label = "Advanced" }: {
  children: ReactNode;
  changed?: number;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  reveal?: boolean;
  reset?: () => void;
  label?: string;
}) {
  const [localOpen, setLocalOpen] = useState(false);
  const expanded = reveal || (open ?? localOpen);
  return <Disclosure
    label={<>{label}{changed > 0 && <span className="ml-2"><Badge>{changed} changed</Badge></span>}</>}
    open={expanded}
    onOpenChange={value => { setLocalOpen(value); onOpenChange?.(value); }}
    className="border-t border-line"
    buttonClassName="w-full min-h-10 justify-start text-sm motion-reduce:transition-none"
    contentClassName="settings-inset motion-safe:animate-[mh-disclose_150ms_ease-out]"
  >
    {children}
    {reset && <Button size="sm" variant="ghost" onClick={async () => {
      if (await confirm({ title: "Reset advanced settings?", body: "The advanced settings in this section will return to their defaults.", confirmLabel: "Reset settings", tone: "default" })) reset();
    }}>Reset advanced settings to defaults</Button>}
  </Disclosure>;
}
