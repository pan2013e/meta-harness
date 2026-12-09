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
}

export function contextMenuLocation(event: Pick<MouseEvent, "clientX" | "clientY">, anchor: HTMLElement): MenuLocation {
  if (event.clientX || event.clientY) return { x: event.clientX, y: event.clientY, anchor };
  const rect = anchor.getBoundingClientRect();
  return { x: rect.left, y: rect.bottom + 4, anchor };
}

export function useContextMenu(label: string) {
  const [request, setRequest] = useState<{ location: MenuLocation; items: ContextMenuItem[] } | null>(null);
  const close = useCallback(() => setRequest(null), []);
  const openMenu = useCallback((location: MenuLocation, items: ContextMenuItem[]) => setRequest({ location, items }), []);
  return {
    openMenu,
    contextMenu: request && <ContextMenu {...request} label={label} onClose={close} />,
  };
}

export function ContextMenu({ location, items, label, onClose, touchSheet = true }: {
  location: MenuLocation;
  items: ContextMenuItem[];
  label: string;
  onClose: () => void;
  touchSheet?: boolean;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const { x, y, anchor } = location;
  const doc = anchor.ownerDocument;
  const root = anchor.closest("dialog[open]") ?? doc.body;

  useLayoutEffect(() => {
    const node = ref.current;
    const view = doc.defaultView;
    if (!node || !view) return;
    const { width, height } = node.getBoundingClientRect();
    const topEdge = (doc.querySelector(".desktop-title-bar")?.getBoundingClientRect().bottom ?? 0) + 8;
    node.style.left = `${Math.max(8, Math.min(x, view.innerWidth - width - 8))}px`;
    node.style.top = `${Math.max(topEdge, Math.min(y, view.innerHeight - height - 8))}px`;
    if (!node.contains(doc.activeElement)) {
      opener.current = doc.activeElement instanceof HTMLElement ? doc.activeElement : null;
      (node.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? node).focus({ preventScroll: true });
    }
  }, [anchor, doc, x, y]);

  useEffect(() => {
    const dismissOutside = (event: Event) => {
      const node = ref.current;
      if (event.target instanceof Node && node?.contains(event.target)) return;
      onClose();
    };
    doc.addEventListener("pointerdown", dismissOutside, true);
    doc.addEventListener("scroll", dismissOutside, true);
    doc.defaultView?.addEventListener("resize", onClose);
    return () => {
      doc.removeEventListener("pointerdown", dismissOutside, true);
      doc.removeEventListener("scroll", dismissOutside, true);
      doc.defaultView?.removeEventListener("resize", onClose);
    };
  }, [doc, onClose]);

  const dismiss = () => {
    if (opener.current?.isConnected) opener.current.focus({ preventScroll: true });
    onClose();
  };

  return createPortal(
    <>
      {touchSheet && <div className="action-sheet-backdrop" aria-hidden="true" onPointerDown={onClose} />}
      <div
        ref={ref}
        data-touch-sheet={touchSheet || undefined}
        role="menu"
        aria-label={label}
        tabIndex={-1}
        className="action-menu fixed z-[100] grid w-max min-w-[min(10rem,calc(100vw-1rem))] max-w-[min(20rem,calc(100vw-1rem))] max-h-[calc(100dvh-3.5rem)] overflow-y-auto rounded-menu border border-line-strong bg-panel p-1 text-xs shadow-2xl focus:outline-none"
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
        {touchSheet && <>
          <div className="action-sheet-handle" aria-hidden="true" />
          <div className="action-menu-title" aria-hidden="true">{label}</div>
        </>}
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
