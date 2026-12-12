import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { Tooltip } from "./Tooltip";

afterEach(() => { cleanup(); vi.useRealTimers(); });
const advance = (ms: number) => act(() => { vi.advanceTimersByTime(ms); });
const control = (text: string) => <Tooltip asChild text={text}><button>Review</button></Tooltip>;

it("expires touch help and clears timers on release, change and unmount", () => {
  vi.useFakeTimers();
  const view = render(control("Review changes"));
  const button = screen.getByRole("button");
  const touch = () => fireEvent.pointerDown(button, { pointerType: "touch" });
  touch();
  advance(500);
  expect(screen.getByRole("tooltip")).toBeTruthy();
  advance(2500);
  expect(screen.queryByRole("tooltip")).toBeNull();
  touch();
  fireEvent.pointerUp(button, { pointerType: "touch" });
  advance(500);
  expect(screen.queryByRole("tooltip")).toBeNull();
  touch();
  advance(500);
  view.rerender(control("Review file"));
  expect(screen.queryByRole("tooltip")).toBeNull();
  touch();
  fireEvent.pointerCancel(button);
  expect(vi.getTimerCount()).toBe(0);
  touch();
  view.unmount();
  expect(vi.getTimerCount()).toBe(0);
});

it("keeps keyboard help open until Escape", () => {
  vi.useFakeTimers();
  render(control("Review changes"));
  const button = screen.getByRole("button");
  button.focus();
  advance(4000);
  expect(button.getAttribute("aria-describedby")).toBe(screen.getByRole("tooltip").id);
  fireEvent.keyDown(button, { key: "Escape" });
  expect(screen.queryByRole("tooltip")).toBeNull();
});
