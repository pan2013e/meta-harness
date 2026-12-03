import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { AccessScopeBadges, MemberAccessEditor } from "./AccessScopeFields";

it("saves a read-only persona and normalizes editable path lists", async () => {
  const save = vi.fn().mockResolvedValue(undefined);
  render(<MemberAccessEditor access={{ writable_paths: ["web/**"] }} onSave={save} />);
  fireEvent.click(screen.getByText("Edit workspace access"));
  fireEvent.click(screen.getByLabelText("Read-only"));
  fireEvent.change(screen.getByLabelText("Read-only paths"), { target: { value: " crates/**\n\nweb/generated/**" } });
  fireEvent.click(screen.getByRole("button", { name: "Save workspace access" }));
  await waitFor(() => expect(save).toHaveBeenCalledWith({
    read_only: true, writable_paths: ["web/**"], read_only_paths: ["crates/**", "web/generated/**"],
  }));
});

it("labels read-only, writable, and protected dispatch paths", () => {
  render(<AccessScopeBadges value={{ read_only: true, writable_paths: ["web/**"], read_only_paths: ["crates/**"] }} />);
  expect(screen.getByText("Read-only")).toBeTruthy();
  expect(screen.getByText("Writable: web/**")).toBeTruthy();
  expect(screen.getByText("Protected: crates/**")).toBeTruthy();
});
