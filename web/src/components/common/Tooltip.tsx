import { cloneElement, useEffect, useId, useRef, useState, type HTMLAttributes, type ReactElement, type SyntheticEvent } from "react";
import { createPortal } from "react-dom";

export function Tooltip({ text, children, className = "", asChild = false }: {
  text: string | null | undefined;
  children: ReactElement<HTMLAttributes<HTMLElement>>;
  asChild?: boolean;
  className?: string;
}) {
  const id = useId();
  const tooltip = useRef<HTMLSpanElement>(null);
  const delay = useRef<number | undefined>(undefined);
  const dismiss = useRef<number | undefined>(undefined);
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState({ left: 0, top: 0, above: false });

  const clearTimers = () => {
    window.clearTimeout(delay.current);
    window.clearTimeout(dismiss.current);
  };
  const hide = () => {
    clearTimers();
    setOpen(false);
  };

  const show = (event: SyntheticEvent<HTMLElement>, touch = false) => {
    if (!text) return;
    const source = event.currentTarget;
    clearTimers();
    delay.current = window.setTimeout(() => {
      const rect = source.getBoundingClientRect();
      const above = rect.bottom + 72 > window.innerHeight;
      setPosition({
        left: Math.max(90, Math.min(window.innerWidth - 90, (rect.left + rect.right) / 2)),
        top: above ? rect.top - 6 : rect.bottom + 6,
        above,
      });
      setOpen(true);
      if (touch) dismiss.current = window.setTimeout(hide, 2500);
    }, touch ? 500 : 400);
  };

  useEffect(() => {
    setOpen(false);
    return clearTimers;
  }, [text, children.type, children.key, asChild]);
  useEffect(() => {
    const node = tooltip.current;
    if (!open || !node || typeof node.showPopover !== "function") return;
    node.showPopover();
    return () => { if (node.matches(":popover-open")) node.hidePopover(); };
  }, [open]);

  const events: HTMLAttributes<HTMLElement> = {
    onPointerEnter: (event) => { if (event.pointerType !== "touch") show(event); },
    onPointerLeave: hide,
    onPointerDown: (event) => { if (event.pointerType === "touch") show(event, true); },
    onPointerUp: (event) => { if (event.pointerType === "touch") hide(); },
    onPointerCancel: hide,
    onFocus: (event) => { if (event.currentTarget.matches(":focus-visible")) show(event); },
    onBlur: hide,
    onKeyDown: (event) => { if (event.key === "Escape") hide(); },
  };
  const describedBy = open ? [children.props["aria-describedby"], id].filter(Boolean).join(" ") : children.props["aria-describedby"];
  const child = asChild ? cloneElement(children, {
    "aria-describedby": describedBy,
    onPointerEnter: (event) => { children.props.onPointerEnter?.(event); events.onPointerEnter?.(event); },
    onPointerLeave: (event) => { children.props.onPointerLeave?.(event); hide(); },
    onPointerDown: (event) => { children.props.onPointerDown?.(event); events.onPointerDown?.(event); },
    onPointerUp: (event) => { children.props.onPointerUp?.(event); events.onPointerUp?.(event); },
    onPointerCancel: (event) => { children.props.onPointerCancel?.(event); hide(); },
    onFocus: (event) => { children.props.onFocus?.(event); events.onFocus?.(event); },
    onBlur: (event) => { children.props.onBlur?.(event); hide(); },
    onKeyDown: (event) => { children.props.onKeyDown?.(event); events.onKeyDown?.(event); },
  }) : open ? cloneElement(children, { "aria-describedby": describedBy }) : children;

  return (
    <>
      {asChild ? child : <span className={`inline-flex max-w-full ${className}`} {...events}>{child}</span>}
      {open && createPortal(
        <span
          ref={tooltip}
          id={id}
          role="tooltip"
          popover={typeof HTMLElement.prototype.showPopover === "function" ? "manual" : undefined}
          className="pointer-events-none fixed inset-auto z-50 m-0 w-max max-w-44 [overflow-wrap:anywhere] rounded-md border border-line-strong bg-elevated px-2 py-1 text-xs text-ink shadow-sm"
          style={{ left: position.left, top: position.top, transform: position.above ? "translate(-50%, -100%)" : "translateX(-50%)" }}
        >{text}</span>,
        document.body,
      )}
    </>
  );
}
