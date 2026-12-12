import { isIOS } from "./FileDownload";
import { appearancePlatform } from "./platformAppearance";

const KEYBOARD_INPUT = 'input, textarea, [contenteditable]:not([contenteditable="false"])';

export function trackWorkspaceViewport() {
  const root = document.documentElement;
  const ios = isIOS();
  const platform = appearancePlatform(navigator);
  if (platform) root.dataset.platform = platform;
  const viewport = window.visualViewport;
  const clearPlatform = () => { if (platform) delete root.dataset.platform; };
  if (!viewport) return clearPlatform;
  const mobile = ios || window.matchMedia?.("(any-pointer: coarse)").matches;
  let last: { x: number; y: number } | null = null;
  let height = 0, top = 0;
  const resize = () => {
    if (Math.abs(viewport.scale - 1) > 0.02 || viewport.height <= 0 ||
        (mobile && viewport.width > 0 && Math.abs(viewport.width - root.clientWidth) > 2 && root.clientWidth > 0)) return;
    const nextHeight = viewport.height;
    const field = document.activeElement;
    const editing = field instanceof HTMLElement && field.matches(KEYBOARD_INPUT);
    const nextTop = editing || !mobile ? Math.max(0, viewport.offsetTop) : 0;
    if (height === nextHeight && top === nextTop) return;
    const shrinking = nextHeight < height;
    height = nextHeight;
    top = nextTop;
    root.style.setProperty("--workspace-height", height + "px");
    root.style.setProperty("--workspace-top", top + "px");
    if (shrinking && editing) {
      field.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    }
  };
  // Sample from the first frame in case the browser delays the viewport resize event.
  let keyboardFrame = 0;
  let sampleUntil = 0;
  const sampleKeyboard = () => {
    resize();
    keyboardFrame = performance.now() < sampleUntil ? requestAnimationFrame(sampleKeyboard) : 0;
  };
  const focusChanged = (event: FocusEvent) => {
    if (!(event.target instanceof HTMLElement) || !event.target.closest(KEYBOARD_INPUT)) return;
    resize();
    sampleUntil = performance.now() + 800;
    if (!keyboardFrame) keyboardFrame = requestAnimationFrame(sampleKeyboard);
  };
  const rotate = () => {
    // WebKit can retain the keyboard's pan and touch coordinates after rotation.
    last = null;
    if (ios && window.scrollY !== 0) window.scrollTo(0, 0);
    height = 0;
    top = 0;
    root.style.removeProperty("--workspace-height");
    root.style.removeProperty("--workspace-top");
    sampleUntil = performance.now() + 800;
    if (!keyboardFrame) keyboardFrame = requestAnimationFrame(sampleKeyboard);
  };
  resize();
  window.addEventListener("orientationchange", rotate);
  window.screen.orientation?.addEventListener?.("change", rotate);
  viewport.addEventListener("resize", resize);
  viewport.addEventListener("scroll", resize);
  window.addEventListener("resize", resize);
  window.addEventListener("scroll", resize);
  window.addEventListener("pageshow", resize);
  if (mobile) {
    document.addEventListener("focusin", focusChanged);
    document.addEventListener("focusout", focusChanged);
  }
  // iOS can pan the visual viewport at a scroll boundary when the keyboard is open.
  // Allow inner scroll areas, text selection, horizontal gestures and pinch zoom.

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
    if (e.target instanceof Element && e.target.closest(".xterm, .monaco-editor, input[type=range], select, .workspace-header, [data-wb-viewport]")) return;
    for (const node of e.composedPath()) {
      if (!(node instanceof HTMLElement)) continue;
      if (!/(auto|scroll|overlay)/.test(getComputedStyle(node).overflowY)) continue;
      if (dy > 0 ? node.scrollTop > 0 : node.scrollTop + node.clientHeight < node.scrollHeight - 1) return;
    }
    e.preventDefault();
  };
  if (ios) {
    document.addEventListener("touchstart", start, { passive: true });
    document.addEventListener("touchmove", move, { passive: false });
  }
  return () => {
    window.removeEventListener("orientationchange", rotate);
    window.screen.orientation?.removeEventListener?.("change", rotate);
    viewport.removeEventListener("resize", resize);
    viewport.removeEventListener("scroll", resize);
    window.removeEventListener("resize", resize);
    window.removeEventListener("scroll", resize);
    window.removeEventListener("pageshow", resize);
    cancelAnimationFrame(keyboardFrame);
    document.removeEventListener("focusin", focusChanged);
    document.removeEventListener("focusout", focusChanged);
    document.removeEventListener("touchstart", start);
    document.removeEventListener("touchmove", move);
    root.style.removeProperty("--workspace-height");
    root.style.removeProperty("--workspace-top");
    clearPlatform();
  };
}
