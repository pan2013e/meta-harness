import { useEffect, useRef, useState, type ReactNode } from "react";
import { Disclosure } from "./FormControls";
import { Button } from "./Button";
import { confirm } from "./confirm";

function savedOpen(section: string | undefined, fallback: boolean) {
  try { const saved = section && localStorage.getItem(`mh.settings.advanced.${section}`); return saved ? saved === "true" : fallback; }
  catch { return fallback; }
}

export function AdvancedSettings({ children, section, count, changed = 0, defaultOpen = false, open, onOpenChange, reveal, reset, focusField, label = "Advanced" }: {
  children: ReactNode;
  section?: string;
  count?: number;
  changed?: number;
  defaultOpen?: boolean;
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
  const countLabel = count === undefined ? "" : `${count} ${count === 1 ? "setting" : "settings"}`;
  const name = [label, countLabel, changed > 0 ? `${changed} changed` : ""].filter(Boolean).join(" · ");
  return <div ref={container}><Disclosure ariaLabel={name} label={<>{label}{countLabel && <span className="ml-2 font-normal text-ink-muted">· {countLabel}</span>}
    {changed > 0 && <span className="ml-2 rounded-md bg-elevated px-1.5 py-0.5 text-ink-soft"> {changed} changed</span>}</>}
    open={expanded} onOpenChange={update} className="border-t border-line"
    buttonClassName="w-full min-h-11 justify-start text-sm motion-reduce:transition-none" contentClassName="space-y-3 pb-2 motion-safe:animate-[mh-disclose_150ms_ease-out]">
    {expanded && <>{children}{reset && <Button size="sm" variant="ghost" onClick={async () => {
      if (await confirm({ title: "Reset advanced settings?", body: "The advanced settings in this section will return to their defaults.", confirmLabel: "Reset settings", tone: "default" })) reset();
    }}>Reset advanced settings to defaults</Button>}</>}
  </Disclosure></div>;
}
