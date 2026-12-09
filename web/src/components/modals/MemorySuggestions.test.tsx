import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { MemorySuggestions } from "./MemorySuggestions";

afterEach(cleanup);

it("lets the owner edit a suggestion before accepting it", async () => {
  const fact = { id: "suggestion", project_id: "project", category: "convention", summary: "Initial wording", author_id: "codex", created_at: 0, updated_at: 0 };
  const decide = vi.fn(async () => {});
  render(<MemorySuggestions suggestions={[fact]} onDecide={decide} />);
  fireEvent.click(screen.getByRole("button", { name: "Edit" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Edit suggested fact" }), { target: { value: "Owner-reviewed wording" } });
  fireEvent.click(screen.getByRole("button", { name: "Accept edit" }));
  await waitFor(() => expect(decide).toHaveBeenCalledExactlyOnceWith(fact, true, "Owner-reviewed wording"));
});
