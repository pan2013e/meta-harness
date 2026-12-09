import { cloneElement, useEffect, useId, useRef, useState, type ReactElement, type SyntheticEvent } from "react";
import { createPortal } from "react-dom";

export function Tooltip({ text, children, className = "" }: {
  text: string;
  children: ReactElement<{ "aria-describedby"?: string }>;
  className?: string;
}) {
  const id = useId();
  const tooltip = useRef<HTMLSpanElement>(null);
  const delay = useRef<number | undefined>(undefined);
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState({ left: 0, top: 0, above: false });

  const hide = () => {
    window.clearTimeout(delay.current);
    setOpen(false);
  };

  const show = (event: SyntheticEvent<HTMLSpanElement>, timeout = 400) => {
    const source = event.currentTarget;
    window.clearTimeout(delay.current);
    delay.current = window.setTimeout(() => {
      const rect = source.getBoundingClientRect();
      const above = rect.bottom + 72 > window.innerHeight;
      setPosition({
        left: Math.max(90, Math.min(window.innerWidth - 90, (rect.left + rect.right) / 2)),
        top: above ? rect.top - 6 : rect.bottom + 6,
        above,
      });
      setOpen(true);
    }, timeout);
  };

  useEffect(() => () => window.clearTimeout(delay.current), []);
  useEffect(() => {
    const node = tooltip.current;
    if (!open || !node || typeof node.showPopover !== "function") return;
    node.showPopover();
    return () => { if (node.matches(":popover-open")) node.hidePopover(); };
  }, [open]);

  return (
    <span
      className={`inline-flex max-w-full ${className}`}
      onPointerEnter={(event) => { if (event.pointerType !== "touch") show(event); }}
      onPointerLeave={hide}
      onPointerDown={(event) => { if (event.pointerType === "touch") show(event, 500); }}
      onPointerUp={(event) => { if (event.pointerType === "touch") hide(); }}
      onPointerCancel={hide}
      onFocus={(event) => show(event)}
      onBlur={hide}
      onKeyDown={(event) => { if (event.key === "Escape") hide(); }}
    >
      {open ? cloneElement(children, {
        "aria-describedby": [children.props["aria-describedby"], id].filter(Boolean).join(" "),
      }) : children}
      {open && createPortal(
        <span
          ref={tooltip}
          id={id}
          role="tooltip"
          popover={typeof HTMLElement.prototype.showPopover === "function" ? "manual" : undefined}
          className="pointer-events-none fixed inset-auto z-50 m-0 w-max max-w-44 rounded-lg border border-line-strong bg-elevated px-2 py-1 text-xs text-ink shadow-sm"
          style={{ left: position.left, top: position.top, transform: position.above ? "translate(-50%, -100%)" : "translateX(-50%)" }}
        >{text}</span>,
        document.body,
      )}
    </span>
  );
}
