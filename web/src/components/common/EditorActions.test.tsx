import { act, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { EditorActions } from "./EditorActions";

it("preserves the last measured toolbar layout while a tab is hidden", () => {
  let measure!: () => void;
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: () => void) { measure = callback; }
    observe() {}
    disconnect() {}
  });
  const popover = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "showPopover");
  Object.defineProperty(HTMLElement.prototype, "showPopover", { configurable: true, value: vi.fn() });
  try {
    const toolbar = document.createElement("header");
    document.body.append(toolbar);
    let width = 1024;
    Object.defineProperty(toolbar, "clientWidth", { get: () => width });
    render(<EditorActions label="More diff actions" width={840}>Actions</EditorActions>, { container: toolbar });
    const resize = (pixels: number) => act(() => { width = pixels; measure(); });
    const menu = () => screen.queryByRole("button", { name: "More diff actions" });
    expect(menu()).toBeNull();
    resize(0);
    expect(menu()).toBeNull();
    resize(390);
    expect(menu()).not.toBeNull();
    resize(0);
    expect(menu()).not.toBeNull();
    resize(1024);
    expect(menu()).toBeNull();
  } finally {
    vi.unstubAllGlobals();
    if (popover) Object.defineProperty(HTMLElement.prototype, "showPopover", popover);
    else Reflect.deleteProperty(HTMLElement.prototype, "showPopover");
  }
});
