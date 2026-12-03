import { CircleHelp, X } from "lucide-react";
import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

const margin = 12;
const gap = 6;
const maxWidth = 320;
const minIdleTime = 5_000;
const maxIdleTime = 15_000;

function positionBubble(anchor: HTMLElement, bubble: HTMLElement) {
  const viewport = window.visualViewport;
  const styles = getComputedStyle(bubble);
  const inset = (edge: string) => Number.parseFloat(styles.getPropertyValue(`--help-inset-${edge}`)) || 0;
  const viewportLeft = viewport?.offsetLeft ?? 0;
  const viewportTop = viewport?.offsetTop ?? 0;
  const left = viewportLeft + margin + inset("left");
  const top = viewportTop + margin + inset("top");
  const right = viewportLeft + (viewport?.width ?? window.innerWidth) - margin - inset("right");
  const bottom = viewportTop + (viewport?.height ?? window.innerHeight) - margin - inset("bottom");
  const width = Math.max(1, Math.min(maxWidth, right - left));
  const rect = anchor.getBoundingClientRect();

  bubble.style.width = `${width}px`;
  bubble.style.maxHeight = `${Math.max(1, bottom - top)}px`;
  const naturalHeight = bubble.getBoundingClientRect().height;
  const below = Math.max(0, bottom - rect.bottom - gap);
  const above = Math.max(0, rect.top - top - gap);
  const opensAbove = naturalHeight > below && above > below;
  const available = opensAbove ? above : below;
  if (available >= 96) bubble.style.maxHeight = `${available}px`;

  const height = bubble.getBoundingClientRect().height;
  const suggestedTop = opensAbove ? rect.top - gap - height : rect.bottom + gap;
  const suggestedLeft = styles.direction === "rtl" ? rect.right - width : rect.left;
  bubble.style.top = `${Math.max(top, Math.min(suggestedTop, bottom - height))}px`;
  bubble.style.left = `${Math.max(left, Math.min(suggestedLeft, right - width))}px`;
}

export function HelpBubble({ topic, children }: { topic: string; children: ReactNode }) {
  const id = useId();
  const titleId = `${id}-title`;
  const anchor = useRef<HTMLButtonElement>(null);
  const bubble = useRef<HTMLDivElement>(null);
  const explanation = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const native = typeof HTMLElement !== "undefined" && typeof HTMLElement.prototype.showPopover === "function";
  // Keep the fallback within the active native dialog so its contents stay interactive.
  const host = open ? anchor.current?.closest("dialog") ?? document.body : null;

  const close = () => {
    setOpen(false);
    anchor.current?.focus({ preventScroll: true });
  };

  useLayoutEffect(() => {
    const node = bubble.current;
    const button = anchor.current;
    if (!open || !node || !button) return;

    if (native) node.showPopover();
    const position = () => positionBubble(button, node);
    position();
    node.focus({ preventScroll: true });

    let timer: number | undefined;
    let hovered = false;
    let dismissed = false;
    const dismiss = (restoreFocus: boolean) => {
      if (dismissed) return;
      dismissed = true;
      window.clearTimeout(timer);
      setOpen(false);
      if (restoreFocus) button.focus({ preventScroll: true });
    };
    const restartTimer = () => {
      window.clearTimeout(timer);
      const focused = document.activeElement;
      if (dismissed || hovered || (focused !== node && node.contains(focused))) return;
      const characters = explanation.current?.textContent?.trim().replace(/\s+/g, " ").length ?? 0;
      const idleTime = Math.min(maxIdleTime, Math.max(minIdleTime, 4_000 + characters * 30));
      timer = window.setTimeout(() => dismiss(node.contains(document.activeElement)), idleTime);
    };
    const dismissOutside = (event: Event) => {
      const path = event.composedPath();
      if (!path.includes(button) && !path.includes(node)) dismiss(false);
    };
    const onFocus = (event: FocusEvent) => { dismissOutside(event); restartTimer(); };
    const onPointerEnter = (event: PointerEvent) => {
      if (event.pointerType === "touch") return;
      hovered = true;
      restartTimer();
    };
    const onPointerLeave = (event: PointerEvent) => {
      if (event.pointerType === "touch") return;
      hovered = false;
      restartTimer();
    };
    const dismissOnEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      dismiss(true);
    };
    const viewport = window.visualViewport;
    document.addEventListener("pointerdown", dismissOutside, true);
    document.addEventListener("focusin", onFocus);
    document.addEventListener("keydown", dismissOnEscape, true);
    node.addEventListener("pointerenter", onPointerEnter);
    node.addEventListener("pointerleave", onPointerLeave);
    node.addEventListener("pointerdown", restartTimer);
    node.addEventListener("scroll", restartTimer);
    window.addEventListener("resize", position);
    window.addEventListener("scroll", position, true);
    viewport?.addEventListener("resize", position);
    viewport?.addEventListener("scroll", position);
    restartTimer();
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("pointerdown", dismissOutside, true);
      document.removeEventListener("focusin", onFocus);
      document.removeEventListener("keydown", dismissOnEscape, true);
      node.removeEventListener("pointerenter", onPointerEnter);
      node.removeEventListener("pointerleave", onPointerLeave);
      node.removeEventListener("pointerdown", restartTimer);
      node.removeEventListener("scroll", restartTimer);
      window.removeEventListener("resize", position);
      window.removeEventListener("scroll", position, true);
      viewport?.removeEventListener("resize", position);
      viewport?.removeEventListener("scroll", position);
      if (native && node.matches(":popover-open")) node.hidePopover();
    };
  }, [open, native]);

  return <>
    <button ref={anchor} type="button" className="context-help-button" aria-label={`Help for ${topic}`}
      aria-haspopup="dialog" aria-expanded={open} aria-controls={open ? id : undefined}
      onClick={() => open ? close() : setOpen(true)}>
      <CircleHelp aria-hidden="true" size={15} />
    </button>
    {host && createPortal(
      <div ref={bubble} id={id} popover={native ? "manual" : undefined} role="dialog" aria-labelledby={titleId}
        tabIndex={-1} className="context-help-bubble">
        <div className="context-help-header">
          <div id={titleId} className="min-w-0 break-words font-semibold text-ink">{topic}</div>
          <button type="button" className="context-help-button" aria-label="Close help" onClick={close}>
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <div ref={explanation} className="space-y-2 break-words">{children}</div>
      </div>, host,
    )}
  </>;
}
