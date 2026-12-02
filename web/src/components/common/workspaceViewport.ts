import { isIOS } from "./FileDownload";

export function trackWorkspaceViewport() {
  const viewport = window.visualViewport;
  if (!viewport || !window.matchMedia?.("(pointer: coarse)").matches) return;
  const root = document.documentElement;
  const resize = () => {
    if (viewport.scale !== 1) return;
    root.style.setProperty("--workspace-height", viewport.height + "px");
    root.style.setProperty("--workspace-top", viewport.offsetTop + "px");
  };
  resize();
  viewport.addEventListener("resize", resize);
  viewport.addEventListener("scroll", resize);
  // iOS can pan the visual viewport at a scroll boundary when the keyboard is open.
  // Allow inner scroll areas, text selection, horizontal gestures and pinch zoom.
  let last: { x: number; y: number } | null = null;
  const start = (e: TouchEvent) => {
    const t = e.touches[0];
    last = e.touches.length === 1 ? { x: t.clientX, y: t.clientY } : null;
  };
  const move = (e: TouchEvent) => {
    if (!last || e.touches.length !== 1 || viewport.scale !== 1 || !e.cancelable) return;
    const touch = e.touches[0];
    const dy = touch.clientY - last.y, dx = touch.clientX - last.x;
    last = { x: touch.clientX, y: touch.clientY };
    if (!dy || Math.abs(dx) >= Math.abs(dy) || document.getSelection()?.isCollapsed === false) return;
    if (e.target instanceof Element && e.target.closest(".xterm, .monaco-editor, input[type=range], select")) return;
    for (const node of e.composedPath()) {
      if (!(node instanceof HTMLElement)) continue;
      if (!/(auto|scroll|overlay)/.test(getComputedStyle(node).overflowY)) continue;
      if (dy > 0 ? node.scrollTop > 0 : node.scrollTop + node.clientHeight < node.scrollHeight - 1) return;
    }
    e.preventDefault();
  };
  if (isIOS()) {
    document.addEventListener("touchstart", start, { passive: true });
    document.addEventListener("touchmove", move, { passive: false });
  }
  return () => {
    viewport.removeEventListener("resize", resize);
    viewport.removeEventListener("scroll", resize);
    document.removeEventListener("touchstart", start);
    document.removeEventListener("touchmove", move);
    root.style.removeProperty("--workspace-height");
    root.style.removeProperty("--workspace-top");
  };
}
