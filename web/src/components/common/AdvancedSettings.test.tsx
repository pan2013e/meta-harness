import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useEffect } from "react";
import { AdvancedSettings } from "./AdvancedSettings";

afterEach(() => { cleanup(); localStorage.removeItem("mh.settings.advanced.fixture"); });

it("mounts controls only when opened and remembers the expanded state", () => {
  const load = vi.fn();
  function Fields() { useEffect(load, []); return <span>Background details</span>; }
  const content = <AdvancedSettings section="fixture" count={3} changed={2}><Fields /></AdvancedSettings>;
  const first = render(content);
  const disclosure = screen.getByRole("button", { name: /Advanced.*3 settings.*2 changed/ });
  expect(disclosure.getAttribute("aria-expanded")).toBe("false");
  expect(load).not.toHaveBeenCalled();
  fireEvent.click(disclosure);
  expect(load).toHaveBeenCalledOnce();
  first.unmount();
  render(content);
  expect(screen.getByText("Background details")).toBeTruthy();
});

it("opens when validation identifies a hidden field", () => {
  const view = render(<AdvancedSettings count={1}><input aria-label="Configuration" /></AdvancedSettings>);
  expect(screen.queryByLabelText("Configuration")).toBeNull();
  view.rerender(<AdvancedSettings count={1} reveal><input aria-label="Configuration" /></AdvancedSettings>);
  expect(screen.getByLabelText("Configuration")).toBeTruthy();
});
