import { useState, type ReactNode } from "react";
import { Disclosure } from "./FormControls";

export function AdvancedSettings({ children, defaultOpen = false, open, onOpenChange }: {
  children: ReactNode;
  defaultOpen?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}) {
  const [localOpen, setLocalOpen] = useState(defaultOpen);
  const expanded = open ?? localOpen;
  const update = (value: boolean) => { setLocalOpen(value); onOpenChange?.(value); };
  return <Disclosure label="Advanced options" open={expanded} onOpenChange={update}>
    {expanded ? children : null}
  </Disclosure>;
}
