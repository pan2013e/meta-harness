import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Checkbox, Disclosure, SearchInput, Select, Switch } from "./FormControls";
import { KeyboardShortcutsModal } from "../modals/KeyboardShortcutsModal";

describe("FormControls", () => {
  it("opens Select, supports click and keyboard navigation, skips disabled options, and populates FormData", () => {
    const onChange = vi.fn();
    const { container } = render(
      <form>
        <label htmlFor="demo-select">Engine</label>
        <Select
          id="demo-select"
          name="engine"
          value="a"
          options={[
            { value: "a", label: "Alpha" },
            { value: "b", label: "Beta", disabled: true },
            { value: "c", label: "Gamma" },
          ]}
          onChange={onChange}
        />
      </form>,
    );

    const combobox = screen.getByRole("combobox", { name: "Engine" });
    expect(combobox.getAttribute("data-value")).toBe("a");
    expect(new FormData(container.querySelector("form")!).get("engine")).toBe("a");

    fireEvent.keyDown(combobox, { key: "ArrowDown" });
    expect(combobox.getAttribute("aria-expanded")).toBe("true");
    // Pressing ArrowDown once from Alpha ("a") skips disabled Beta ("b") and lands on Gamma ("c")
    fireEvent.keyDown(combobox, { key: "ArrowDown" });
    fireEvent.keyDown(combobox, { key: "Enter" });
    expect(onChange).toHaveBeenCalledWith("c");
    expect(combobox.getAttribute("aria-expanded")).toBe("false");

    fireEvent.click(combobox);
    expect(screen.getByRole("option", { name: "Beta" }).getAttribute("aria-disabled")).toBe("true");
    fireEvent.keyDown(document, { key: "Escape" });
    expect(combobox.getAttribute("aria-expanded")).toBe("false");
  });

  it("toggles Switch and Checkbox with accessible roles", () => {
    const onSwitch = vi.fn();
    const onCheck = vi.fn();
    render(
      <>
        <label htmlFor="sw">Confirm dispatch</label>
        <Switch id="sw" checked={false} onChange={onSwitch} />
        <label htmlFor="cb">Ignore whitespace</label>
        <Checkbox id="cb" checked={true} onChange={onCheck} />
      </>,
    );

    const sw = screen.getByRole<HTMLInputElement>("switch", { name: "Confirm dispatch" });
    expect(sw.checked).toBe(false);
    fireEvent.click(sw);
    expect(onSwitch).toHaveBeenCalledWith(true);

    const cb = screen.getByRole<HTMLInputElement>("checkbox", { name: "Ignore whitespace" });
    expect(cb.checked).toBe(true);
    fireEvent.click(cb);
    expect(onCheck).toHaveBeenCalledWith(false);
  });

  it("clears SearchInput via clear button and toggles Disclosure", () => {
    const onSearch = vi.fn();
    render(
      <>
        <SearchInput ariaLabel="Filter items" value="abc" onChange={onSearch} />
        <Disclosure label="Advanced details">
          <p>Hidden panel</p>
        </Disclosure>
      </>,
    );

    expect(screen.getByRole("searchbox", { name: "Filter items" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(onSearch).toHaveBeenCalledWith("");

    const toggle = screen.getByRole("button", { name: "Advanced details" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByText("Hidden panel")).toBeNull();
    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(screen.getByText("Hidden panel")).toBeTruthy();
  });

  it("renders grouped shortcuts in KeyboardShortcutsModal and closes cleanly", () => {
    if (!HTMLDialogElement.prototype.showModal) {
      HTMLDialogElement.prototype.showModal = function () {
        this.open = true;
      };
    }
    const onClose = vi.fn();
    render(<KeyboardShortcutsModal onClose={onClose} />);
    expect(screen.getByRole("heading", { name: "Keyboard shortcuts" })).toBeTruthy();
    expect(screen.getByText("Navigation")).toBeTruthy();
    expect(screen.getByText("Chat & composer")).toBeTruthy();
    expect(screen.getByText("Command palette")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Close keyboard shortcuts" }));
    expect(onClose).toHaveBeenCalledOnce();
  });
});
