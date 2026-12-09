import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { AgentActionCard, type AgentActionProposal } from "./AgentActionCard";

afterEach(cleanup);

const proposal: AgentActionProposal = {
  id: "action_example",
  actor: "codex",
  action: "create a scheduled job",
  summary: [{ label: "What", value: "Review dependencies" }],
  approve_label: "Enable job",
  decision: "pending",
};

it.each([["Enable job", "approve"], ["Discard", "discard"]] as const)(
  "records %s and replaces the controls with the decision",
  async (label, decision) => {
    const onDecide = vi.fn(async () => {});
    const { rerender } = render(<AgentActionCard proposal={proposal} onDecide={onDecide} />);
    expect(screen.getByText("Review dependencies")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: label }));
    await waitFor(() => expect(onDecide).toHaveBeenCalledExactlyOnceWith(decision));
    rerender(<AgentActionCard proposal={{ ...proposal, decision: decision === "approve" ? "approved" : "discarded" }} onDecide={onDecide} />);
    expect(screen.getByRole("status").textContent).toContain(decision === "approve" ? "Approved by you" : "Discarded by you");
    expect(screen.queryByRole("button", { name: label })).toBeNull();
  },
);
