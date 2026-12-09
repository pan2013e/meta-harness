import { useCallback, useEffect, useRef, type MouseEvent, type PointerEvent } from "react";
import type { MenuLocation } from "./ContextMenu";

interface Press {
  pointerId: number;
  location: MenuLocation;
  timer: number;
}

export function useLongPress(open: (location: MenuLocation) => void, findAnchor?: (target: Element) => HTMLElement | null) {
  const press = useRef<Press | null>(null);
  const suppressClick = useRef(0);
  const cancel = useCallback(() => {
    const current = press.current;
    if (!current) return;
    const doc = current.location.anchor.ownerDocument;
    doc.defaultView?.clearTimeout(current.timer);
    doc.removeEventListener("scroll", cancel, true);
    press.current = null;
  }, []);

  useEffect(() => cancel, [cancel]);

  return {
    onPointerDown(event: PointerEvent<HTMLElement>) {
      cancel();
      suppressClick.current = 0;
      if (event.pointerType !== "touch" || !event.isPrimary) return;
      const { currentTarget, clientX, clientY, pointerId } = event;
      const nestedControl = event.target instanceof Element
        ? event.target.closest("a, button, input, select, textarea, [role=button]") : null;
      if (!findAnchor && nestedControl && nestedControl !== currentTarget &&
        nestedControl.matches("a, input, select, textarea, [aria-label], [aria-haspopup]")) return;
      const anchor = findAnchor ? event.target instanceof Element && findAnchor(event.target) : currentTarget;
      if (!anchor || !currentTarget.contains(anchor)) return;
      const doc = currentTarget.ownerDocument;
      const view = doc.defaultView;
      if (!view) return;
      const location = { anchor, x: clientX, y: clientY };
      press.current = {
        pointerId,
        location,
        timer: view.setTimeout(() => {
          cancel();
          if (!anchor.isConnected || (findAnchor && doc.getSelection()?.isCollapsed === false)) return;
          suppressClick.current = performance.now() + 750;
          view.navigator.vibrate?.(10);
          open(location);
        }, 500),
      };
      doc.addEventListener("scroll", cancel, { capture: true, passive: true, once: true });
    },
    onPointerMove(event: PointerEvent<HTMLElement>) {
      const current = press.current;
      if (current?.pointerId === event.pointerId &&
        Math.hypot(event.clientX - current.location.x, event.clientY - current.location.y) > 8) cancel();
    },
    onPointerUp: cancel,
    onPointerCancel: cancel,
    onClickCapture(event: MouseEvent<HTMLElement>) {
      if (!event.detail || performance.now() >= suppressClick.current) return;
      suppressClick.current = 0;
      event.preventDefault();
      event.stopPropagation();
    },
  };
}
