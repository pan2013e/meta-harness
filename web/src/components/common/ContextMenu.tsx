import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { DownloadLink } from "./FileDownload";
import { Button } from "./Button";
import { createPortal } from "react-dom";
import type { LucideIcon } from "lucide-react";

type ContextMenuItem = {
  label: string;
  icon: LucideIcon;
  disabled?: boolean;
  tone?: "muted" | "danger";
} & ({ action: () => void } | { href: string; download: string });

export interface MenuLocation {
  x: number;
  y: number;
  anchor: HTMLElement;
  keyboard?: boolean;
  toggleOnAnchor?: boolean;
  followAnchor?: boolean;
}

export function contextMenuLocation(event: Pick<MouseEvent, "clientX" | "clientY"> & { type?: string; detail?: number }, anchor: HTMLElement): MenuLocation {
  const toggleOnAnchor = event.type === "click";
  // WebKit supplies the button center even for keyboard-generated clicks.
  const keyboard = toggleOnAnchor ? event.detail === 0 : !event.clientX && !event.clientY;
  if (!toggleOnAnchor && !keyboard) return { x: event.clientX, y: event.clientY, anchor };
  const rect = anchor.getBoundingClientRect();
  return { x: rect.left, y: rect.bottom + 4, keyboard, anchor, toggleOnAnchor };
}

export function useContextMenu(label: string) {
  const [request, setRequest] = useState<{ location: MenuLocation; items: ContextMenuItem[] } | null>(null);
  const close = useCallback(() => setRequest(null), []);
  const openMenu = useCallback((location: MenuLocation, items: ContextMenuItem[]) => {
    setRequest(current => location.toggleOnAnchor && current?.location.anchor === location.anchor ? null : { location, items });
  }, []);
  return {
    openMenu,
    contextMenu: request && <ContextMenu {...request} label={label} onClose={close} />,
  };
}

export function ContextMenu({ location, items, label, onClose }: {
  location: MenuLocation;
  items: ContextMenuItem[];
  label: string;
  onClose: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const { x, y, anchor, followAnchor, toggleOnAnchor } = location;
  const doc = anchor.ownerDocument;
  const root = anchor.closest("dialog[open]") ?? doc.body;

  const nativePopover = typeof anchor.showPopover === "function";
  useLayoutEffect(() => {
    const node = ref.current;
    if (!nativePopover || !node) return;
    node.showPopover();
    return () => { if (node.matches(":popover-open")) node.hidePopover(); };
  }, [nativePopover, root]);

  useLayoutEffect(() => {
    const node = ref.current;
    const view = doc.defaultView;
    if (!node || !view) return;
    const position = (left: number, top: number) => {
      const width = node.offsetWidth;
      const topEdge = (doc.querySelector(".desktop-title-bar")?.getBoundingClientRect().bottom ?? 0) + 8;
      if (toggleOnAnchor) {
        // Keep the trigger clickable even when the menu opens near an edge.
        const above = anchor.getBoundingClientRect().top - 4 - topEdge;
        const below = view.innerHeight - top - 8;
        const flip = node.scrollHeight + 2 > below && above > below;
        node.style.maxHeight = `${Math.max(0, flip ? above : below)}px`;
        if (flip) top = topEdge + above - node.offsetHeight;
      }
      const height = node.offsetHeight;
      node.style.left = `${Math.max(8, Math.min(left, view.innerWidth - width - 8))}px`;
      node.style.top = `${Math.max(topEdge, Math.min(top, view.innerHeight - height - 8))}px`;
    };
    const original = anchor.getBoundingClientRect();
    position(x, y);
    if (!node.contains(doc.activeElement)) {
      opener.current = toggleOnAnchor ? anchor : doc.activeElement instanceof HTMLElement ? doc.activeElement : null;
      if (location.keyboard) (node.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? node).focus({ preventScroll: true });
    }
    if (!followAnchor) return;
    const track = () => {
      const rect = anchor.getBoundingClientRect();
      if (!anchor.isConnected || !rect.height || rect.bottom < 0 || rect.top >= view.innerHeight) {
        onClose();
        return;
      }
      position(x + rect.left - original.left, y + rect.bottom - original.bottom);
    };
    doc.addEventListener("scroll", track, true);
    view.addEventListener("resize", track);
    return () => {
      doc.removeEventListener("scroll", track, true);
      view.removeEventListener("resize", track);
    };
  }, [anchor, doc, followAnchor, location.keyboard, onClose, toggleOnAnchor, x, y]);

  useEffect(() => {
    const dismissOutside = (event: Event) => {
      const node = ref.current;
      if (event.target instanceof Node && node?.contains(event.target)) return;
      if (toggleOnAnchor && event.type === "pointerdown" && event.target instanceof Node && anchor.contains(event.target)) return;
      onClose();
    };
    const handleKey = (event: KeyboardEvent) => {
      if (ref.current?.contains(doc.activeElement)) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      } else if (event.key === "Tab") onClose();
      else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        event.stopPropagation();
        const entries = ref.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)');
        if (entries?.length) entries[event.key === "ArrowDown" ? 0 : entries.length - 1].focus();
      }
    };
    doc.addEventListener("keydown", handleKey, true);
    doc.addEventListener("pointerdown", dismissOutside, true);
    if (!followAnchor) {
      doc.addEventListener("scroll", dismissOutside, true);
      doc.defaultView?.addEventListener("resize", onClose);
    }
    return () => {
      doc.removeEventListener("keydown", handleKey, true);
      doc.removeEventListener("pointerdown", dismissOutside, true);
      doc.removeEventListener("scroll", dismissOutside, true);
      doc.defaultView?.removeEventListener("resize", onClose);
    };
  }, [anchor, doc, followAnchor, onClose, toggleOnAnchor]);

  const dismiss = () => {
    if (opener.current?.isConnected) opener.current.focus({ preventScroll: true });
    onClose();
  };

  return createPortal(
    <>
      <div
        ref={ref}
        popover={nativePopover ? "manual" : undefined}
        role="menu"
        aria-label={label}
        tabIndex={-1}
        className="action-menu fixed inset-auto m-0 text-ink z-[100] grid w-max min-w-[min(10rem,calc(100vw-1rem))] max-w-[min(20rem,calc(100vw-1rem))] max-h-[calc(100dvh-3.5rem)] overflow-y-auto rounded-menu border border-line-strong bg-panel p-1 text-xs shadow-2xl focus:outline-none"
        onContextMenu={(event) => { event.preventDefault(); event.stopPropagation(); }}
        onKeyDown={(event) => {
          if (event.key === "Escape" || event.key === "Tab") {
            if (event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
            }
            dismiss();
            return;
          }
          if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
          event.preventDefault();
          event.stopPropagation();
          const enabled = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)'));
          const current = enabled.indexOf(doc.activeElement as HTMLElement);
          if (!enabled.length) return;
          const next = event.key === "Home" ? 0 : event.key === "End" ? enabled.length - 1 :
            current < 0 ? (event.key === "ArrowDown" ? 0 : enabled.length - 1) :
            (current + (event.key === "ArrowDown" ? 1 : -1) + enabled.length) % enabled.length;
          enabled[next].focus();
        }}
      >
        {items.map((item) => {
          const Icon = item.icon;
          const danger = item.tone === "danger";
          const className = `flex items-center justify-start gap-2 rounded-md px-3 py-1.5 text-left text-sm pointer-coarse:min-h-11 motion-safe:transition-colors disabled:opacity-50 ${danger
            ? "text-neg hover:bg-neg-soft focus-visible:bg-neg-soft"
            : "text-ink hover:bg-hover focus-visible:bg-hover"}`;
          const contents = <>
            <Icon aria-hidden="true" size={16} strokeWidth={1.75} className={`shrink-0 ${danger ? "" : item.tone === "muted" ? "text-ink-muted" : "text-brand-ink"}`} />
            <span className="min-w-0 whitespace-normal wrap-break-word">{item.label}</span>
          </>;
          return "href" in item
            ? <DownloadLink key={item.label} role="menuitem" tabIndex={-1} href={item.href} download={item.download} onClick={dismiss} className={className}>{contents}</DownloadLink>
            : <Button key={item.label} role="menuitem" variant="ghost" tabIndex={-1} disabled={item.disabled} className={className}
                onClick={() => { dismiss(); item.action(); }}>{contents}</Button>;
        })}
      </div>
    </>,
    root,
  );
}
