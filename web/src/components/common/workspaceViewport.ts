import { isIOS } from "./FileDownload";

export function trackWorkspaceViewport() {
  const viewport = window.visualViewport;
  const ios = isIOS();
  if (!viewport || (!ios && !window.matchMedia?.("(pointer: coarse)").matches)) return;
  const root = document.documentElement;
  const resize = () => {
    if (Math.abs(viewport.scale - 1) > 0.02 || viewport.height <= 0) return;
    root.style.setProperty("--workspace-height", viewport.height + "px");
    root.style.setProperty("--workspace-top", Math.max(0, viewport.offsetTop) + "px");
  };
  // Safari sometimes reports the pre-keyboard geometry during focus changes.
  let keyboardAnimation: number | undefined;
  const focusChanged = (event: FocusEvent) => {
    if (!(event.target instanceof HTMLElement) ||
        !event.target.closest("[contenteditable], input, textarea")) return;
    window.clearTimeout(keyboardAnimation);
    keyboardAnimation = window.setTimeout(resize, 350);
  };
  resize();
  viewport.addEventListener("resize", resize);
  viewport.addEventListener("scroll", resize);
  window.addEventListener("resize", resize);
  window.addEventListener("pageshow", resize);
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
  if (ios) {
    document.addEventListener("focusin", focusChanged);
    document.addEventListener("focusout", focusChanged);
    document.addEventListener("touchstart", start, { passive: true });
    document.addEventListener("touchmove", move, { passive: false });
  }
  return () => {
    viewport.removeEventListener("resize", resize);
    viewport.removeEventListener("scroll", resize);
    window.removeEventListener("resize", resize);
    window.removeEventListener("pageshow", resize);
    window.clearTimeout(keyboardAnimation);
    document.removeEventListener("focusin", focusChanged);
    document.removeEventListener("focusout", focusChanged);
    document.removeEventListener("touchstart", start);
    document.removeEventListener("touchmove", move);
    root.style.removeProperty("--workspace-height");
    root.style.removeProperty("--workspace-top");
  };
}
