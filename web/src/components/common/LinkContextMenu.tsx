import { Copy, ExternalLink, FileCode2, LayoutTemplate, Link } from "lucide-react";
import { useRef, type MouseEvent } from "react";
import { copyPlainText } from "../../desktop";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { contextMenuLocation, useContextMenu, type MenuLocation } from "./ContextMenu";
import { useLongPress } from "./useLongPress";

const findLink = (target: Element) => target.closest<HTMLAnchorElement>("a[href]");

export function copyAddress(value: string, message: string) {
  void copyPlainText(value).then(() => notifyInApp(message, "success")).catch(reportInAppError);
}

export function linkMenuItems(link: HTMLAnchorElement) {
  const open = () => link.click();
  const copy = (label: string, value: string, message = "Link copied.") => ({
    label, icon: Link, action: () => copyAddress(value, message),
  });
  const text = { label: "Copy link text", icon: Copy, action: () => copyAddress(link.textContent?.trim() ?? "", "Link text copied.") };
  switch (link.dataset.linkKind) {
    case "file": return [{ label: "Open file", icon: FileCode2, action: open }, copy("Copy path", link.dataset.linkPath ?? "", "Path copied."), text];
    case "sketchboard": return [{ label: "Open Sketchboard", icon: LayoutTemplate, action: open }, copy("Copy link", link.getAttribute("href") ?? link.href)];
    case "preview": return [{ label: "Open preview", icon: LayoutTemplate, action: open },
      { label: "Open in new tab", icon: ExternalLink, action: () => window.open(link.href, "_blank", "noopener,noreferrer") }, copy("Copy URL", link.href)];
    default: return [{ label: "Open link", icon: ExternalLink, action: open }, copy("Copy link address", link.getAttribute("href") ?? link.href), text];
  }
}

export function useLinkContextMenu() {
  const { openMenu, contextMenu } = useContextMenu("Link actions");
  const selecting = useRef(false);
  const show = (location: MenuLocation) => {
    if (location.anchor instanceof HTMLAnchorElement) openMenu(location, linkMenuItems(location.anchor));
  };
  const hold = useLongPress(show, findLink);
  const hasSelectionInLink = (link: HTMLAnchorElement) => {
    const selected = link.ownerDocument.getSelection();
    return !!selected && !selected.isCollapsed && selected.containsNode(link, true);
  };
  return { contextMenu, handlers: { ...hold,
    onPointerDown(event: Parameters<typeof hold.onPointerDown>[0]) {
      const link = event.target instanceof Element ? findLink(event.target) : null;
      selecting.current = !!link && hasSelectionInLink(link);
      hold.onPointerDown(event);
    },
    onContextMenu(event: MouseEvent<HTMLElement>) {
    if (event.defaultPrevented || !(event.target instanceof Element)) return;
    const link = findLink(event.target);
    if (!link) return;
    // WebKit can select the target word as part of the context-menu gesture.
    if (hasSelectionInLink(link) && (selecting.current || event.button !== 2)) return;
    if ((event.nativeEvent as PointerEvent).pointerType === "touch" ||
      (!event.nativeEvent.clientX && !event.nativeEvent.clientY && window.matchMedia("(pointer: coarse)").matches)) {
      event.preventDefault();
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    show(contextMenuLocation(event.nativeEvent, link));
  } } };
}
