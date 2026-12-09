import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { ConfirmDialogViewport } from "./ConfirmDialog";
import { confirm } from "./confirm";

const nativeShowModal = Object.getOwnPropertyDescriptor(HTMLDialogElement.prototype, "showModal");

afterEach(() => {
  cleanup();
  if (nativeShowModal) Object.defineProperty(HTMLDialogElement.prototype, "showModal", nativeShowModal);
  else Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
});

it("focuses the safer action and resolves queued confirmations in order", async () => {
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", {
    configurable: true,
    value(this: HTMLDialogElement) { this.setAttribute("open", ""); },
  });
  render(<ConfirmDialogViewport />);
  const requests: Promise<boolean>[] = [];
  act(() => {
    requests.push(confirm({
      title: "Delete this note?", body: "It will be removed from the board.",
      confirmLabel: "Delete note", tone: "danger",
    }));
    requests.push(confirm({
      title: "Save the changes?", body: "Save this version to the board.",
      confirmLabel: "Save changes", tone: "default",
    }));
  });

  expect(screen.getByRole("dialog", { name: "Delete this note?" })).toBeDefined();
  const cancel = screen.getByRole("button", { name: "Cancel" });
  expect(document.activeElement).toBe(cancel);
  fireEvent.click(cancel);
  expect(await requests[0]).toBe(false);

  const save = screen.getByRole("button", { name: "Save changes" });
  expect(document.activeElement).toBe(save);
  fireEvent.click(save);
  expect(await requests[1]).toBe(true);
  expect(screen.queryByRole("dialog")).toBeNull();
});
