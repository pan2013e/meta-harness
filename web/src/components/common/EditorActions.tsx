import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { MoreHorizontal } from "lucide-react";
import { IconButton } from "./IconButton";

// A split editor can be narrow even on a wide desktop. Measure its own toolbar.
export function EditorActions({ label, width, children }: { label: string; width: number; children: ReactNode }) {
  const id = useId();
  const panel = useRef<HTMLDivElement>(null);
  const [compact, setCompact] = useState(false);
  useLayoutEffect(() => {
    const toolbar = panel.current?.parentElement;
    if (!toolbar || !toolbar.showPopover || typeof ResizeObserver === "undefined") return;
    const measure = () => {
      // Hidden tabs have no layout. Preserve their actions until the next visible measurement.
      const available = toolbar.clientWidth;
      if (available > 0) setCompact(available < width);
    };
    const observer = new ResizeObserver(measure);
    observer.observe(toolbar);
    measure();
    return () => observer.disconnect();
  }, [width]);
  return <>
    {compact && <IconButton size="sm" label={label} icon={MoreHorizontal} popoverTarget={id}
      onClick={event => {
        const rect = event.currentTarget.getBoundingClientRect();
        const menu = panel.current;
        if (!menu) return;
        menu.style.top = `${rect.bottom + 4}px`;
        menu.style.right = `${Math.max(8, window.innerWidth - rect.right)}px`;
        menu.style.maxHeight = `calc(100dvh - ${rect.bottom + 12}px - var(--mh-safe-area-bottom))`;
      }} />}
    <div id={id} ref={panel} popover={compact ? "auto" : undefined}
      className={compact ? "editor-actions fixed inset-auto m-0 w-56 overflow-y-auto rounded-menu border border-line-strong bg-elevated p-1 text-xs text-ink shadow-lg" : "contents"}
      onClick={event => {
        if (!compact || !(event.target instanceof Element)) return;
        const action = event.target.closest("button, a");
        if (action && !action.hasAttribute("aria-haspopup")) panel.current?.hidePopover();
      }}>
      {children}
    </div>
  </>;
}
