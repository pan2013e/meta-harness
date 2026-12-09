import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useLongPress } from "./useLongPress";
import type { MenuLocation } from "./ContextMenu";

afterEach(() => { cleanup(); vi.useRealTimers(); });

function Row({ onHold, onOpen }: { onHold: (location: MenuLocation) => void; onOpen: () => void }) {
  return <button {...useLongPress(onHold)} type="button" onClick={onOpen}>Open file</button>;
}

function pointer(type: string, x: number) {
  return Object.assign(new Event(type, { bubbles: true, cancelable: true }), {
    pointerType: "touch", isPrimary: true, pointerId: 1, clientX: x, clientY: 5,
  });
}

it("cancels a moving or scrolling press and suppresses the click after a hold", () => {
  vi.useFakeTimers();
  const onHold = vi.fn();
  const onOpen = vi.fn();
  render(<Row onHold={onHold} onOpen={onOpen} />);
  const row = screen.getByRole("button", { name: "Open file" });
  fireEvent(row, pointer("pointerdown", 0));
  fireEvent(row, pointer("pointermove", 11));
  act(() => vi.advanceTimersByTime(500));
  expect(onHold).not.toHaveBeenCalled();

  fireEvent(row, pointer("pointerdown", 0));
  fireEvent.scroll(document);
  act(() => vi.advanceTimersByTime(500));
  expect(onHold).not.toHaveBeenCalled();

  fireEvent(row, pointer("pointerdown", 5));
  act(() => vi.advanceTimersByTime(500));
  expect(onHold).toHaveBeenCalledWith({ anchor: row, x: 5, y: 5 });
  fireEvent(row, pointer("pointerup", 5));
  fireEvent.click(row, { detail: 1 });
  expect(onOpen).not.toHaveBeenCalled();
  fireEvent.click(row, { detail: 0 });
  expect(onOpen).toHaveBeenCalledTimes(1);
});
