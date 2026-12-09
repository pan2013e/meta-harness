import { cleanup, render, screen, fireEvent } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import { HarnessConversations } from "./HarnessConversations";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

it("allows the owner to see outside conversations without selecting them for cleanup", async () => {
  HTMLDialogElement.prototype.showModal ??= function () { this.open = true; };
  const orphan = { id: "orphan", title: "Orphaned check", kind: "orphan" as const, session_id: null,
    chat_title: null, updated_at: null, size: null, error: null };
  vi.spyOn(api, "harnessConversations").mockImplementation(async (_adapter, showExternal) => ({
    conversations: showExternal ? [orphan, { ...orphan, id: "external", title: "Outside conversation", kind: "external" }] : [orphan],
    counts: showExternal ? { orphan: 1, external: 1 } : { orphan: 1 }, total_size: 0, next_cursor: null,
    can_archive: true, default_profile: true, listing_error: null, retention: { one_off: true },
  }));
  render(<HarnessConversations adapter="claude" name="Claude Code" openInitially />);
  await screen.findByRole("checkbox", { name: "Select Orphaned check" });
  fireEvent.click(screen.getByRole("switch", { name: "Show conversations from outside Meta-Harness" }));
  await screen.findByText("Outside conversation");
  expect(screen.queryByRole("checkbox", { name: "Select Outside conversation" })).toBeNull();
  expect(screen.getByRole("button", { name: "Clean up orphaned and one-off (1)" })).toBeTruthy();
});
