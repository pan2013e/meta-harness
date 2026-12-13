import { useEffect, useRef, useState, type ReactNode } from "react";
import { Disclosure } from "./FormControls";
import { Button } from "./Button";
import { confirm } from "./confirm";
import { Badge } from "./Badge";

function savedOpen(section: string | undefined, fallback: boolean) {
  try { const saved = section && localStorage.getItem(`mh.settings.advanced.${section}`); return saved ? saved === "true" : fallback; }
  catch { return fallback; }
}

export function AdvancedSettings({ children, section, changed = 0, defaultOpen = false, open, onOpenChange, reveal, reset, focusField, label = "Advanced" }: {
  children: ReactNode;
  section?: string;
  defaultOpen?: boolean;
  changed?: number;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  reveal?: boolean;
  reset?: () => void;
  focusField?: string;
  label?: string;
}) {
  const [localOpen, setLocalOpen] = useState(() => savedOpen(section, defaultOpen));
  const container = useRef<HTMLDivElement>(null);
  const expanded = reveal || (open ?? localOpen);
  useEffect(() => {
    let frame = 0;
    const showField = () => {
      if (!focusField || window.location.hash.slice(1) !== focusField) return;
      if (!expanded) {
        setLocalOpen(true);
        onOpenChange?.(true);
        return;
      }
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(() => {
        const field = document.getElementById(focusField) ??
          container.current?.querySelector<HTMLElement>("[data-advanced-field]");
        field?.focus();
      });
    };
    showField();
    window.addEventListener("hashchange", showField);
    return () => {
      window.cancelAnimationFrame(frame);
      window.removeEventListener("hashchange", showField);
    };
  }, [expanded, focusField, onOpenChange]);
  const update = (value: boolean) => {
    setLocalOpen(value);
    if (section) try { localStorage.setItem(`mh.settings.advanced.${section}`, String(value)); } catch { /* storage can be unavailable */ }
    onOpenChange?.(value);
  };

  return <div ref={container}><Disclosure
    label={<>{label}{changed > 0 && <> <span className="ml-2"><Badge>{changed} changed</Badge></span></>}</>}
    open={expanded}
    onOpenChange={update}
    className="border-t border-line"
    buttonClassName="w-full min-h-10 justify-start text-sm motion-reduce:transition-none"
    contentClassName="settings-inset motion-safe:animate-[mh-disclose_150ms_ease-out]"
  >
    {children}
    {reset && <Button size="sm" variant="ghost" onClick={async () => {
      if (await confirm({ title: "Reset advanced settings?", body: "The advanced settings in this section will return to their defaults.", confirmLabel: "Reset settings", tone: "default" })) reset();
    }}>Reset advanced settings to defaults</Button>}
  </Disclosure></div>;
}
