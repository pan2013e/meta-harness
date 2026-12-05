import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@fontsource-variable/plus-jakarta-sans";
import "@fontsource-variable/jetbrains-mono";
import "./index.css";
import { App } from "./App";

const rootEl = document.getElementById("root");
if (rootEl) {
  // Trackpad pinch appears as a modified wheel event in Chromium. Keep the
  // event available to the Sketchboard and cancel only browser zoom.
  document.addEventListener("wheel", (event) => {
    if (event.ctrlKey || event.metaKey) event.preventDefault();
  }, { capture: true, passive: false });
  const preventGestureZoom = (event: Event) => event.preventDefault();
  document.addEventListener("gesturestart", preventGestureZoom, { passive: false });
  document.addEventListener("gesturechange", preventGestureZoom, { passive: false });
  document.addEventListener("keydown", (event) => {
    if ((event.ctrlKey || event.metaKey) && !event.altKey && ["+", "=", "-", "0"].includes(event.key)) {
      event.preventDefault();
    }
  });
  createRoot(rootEl).render(
    <StrictMode>
      <App />
    </StrictMode>
  );
}
