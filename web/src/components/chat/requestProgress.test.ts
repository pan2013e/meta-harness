import { describe, expect, it } from "vitest";
import type { ChatMessage } from "../../types/api";
import { chatDisplayRows, requestProgress } from "./requestProgress";

function message(seq: number, chain: string, fields: Partial<ChatMessage> = {}): ChatMessage {
  return {
    seq, chain_id: chain, id: `message-${seq}`, session_id: "chat", created_at: seq,
    sender_kind: "member", sender_id: "codex", recipients: [], kind: "text",
    turn_id: `turn-${seq}`, parent_msg_id: null, content: "Fixture", metadata: {}, ...fields,
  };
}

const user = (seq: number, chain: string) => message(seq, chain, {
  sender_kind: "user", sender_id: "user", recipients: ["codex", "claude"], turn_id: null,
});

describe("request progress", () => {
  it("keeps overlapping agents tied to their own chains and follows a resumed turn", () => {
    const first = user(1, "first");
    const second = user(2, "second");
    const failure = message(3, "first", { metadata: { error: true, turn_complete: true } });
    const resume = message(4, "resumed", {
      kind: "system_notice", sender_kind: "system", parent_msg_id: failure.id,
      metadata: { resumed_turn_id: failure.turn_id },
    });
    const groups = requestProgress([first, second, failure, resume], {
      codex: { status: "running_tool", turnId: "second-turn", chainId: "second" },
      claude: { status: "waiting_permission", turnId: "new-attempt", chainId: "resumed" },
    });
    expect([...groups.keys()]).toEqual([first.id, second.id]);
    expect([...groups.get(first.id)!.agents]).toEqual([["codex", "Failed"], ["claude", "Waiting for approval"]]);
    expect([...groups.get(second.id)!.agents]).toEqual([["codex", "Working"], ["claude", "Assigned"]]);
  });

  it("shows actual assignments, preserves final replies, and puts recorded failures first", () => {
    const request = user(1, "chain");
    const dispatch = message(2, "chain", { kind: "dispatch_card", metadata: {
      status: "dispatched", dispatches: [
        { target: "codex", mode: "sequential", task_brief: "Inspect input" },
        { target: "claude", mode: "sequential", task_brief: "Verify output" },
      ],
    } });
    const revision = "a".repeat(40);
    const otherRevision = "b".repeat(40);
    const claim = message(3, "chain", { metadata: {
      turn_complete: true, review_verdict: { revision, verdict: "approve" },
    } });
    const check = message(4, "chain", { sender_kind: "system", kind: "merge_notice", metadata: {
      kind: "post_merge_check_failed", commit_sha: revision,
    } });
    const objection = message(5, "chain", { sender_id: "claude", metadata: {
      turn_complete: true, review_verdict: { revision, verdict: "request_changes" },
    } });
    const separate = message(6, "chain", { metadata: {
      turn_complete: true, review_verdict: { revision: otherRevision, verdict: "approve" },
    } });
    const failedMerge = message(7, "chain", { metadata: {
      turn_complete: true, error: true, error_reason: "merge_unresolved",
    } });
    const progress = requestProgress([request, dispatch, claim, check, objection, separate, failedMerge], {}).get(request.id)!;
    expect(progress.dispatchTasks).toBe(2);
    expect(progress.assignments[1].label).toContain("After @codex");
    expect(progress.outcomes.map(outcome => outcome.id)).toEqual([check.id, failedMerge.id, claim.id, objection.id, separate.id]);
    expect(progress.disagreements.map(group => [group.revision, group.verdicts.map(verdict => verdict.id)]))
      .toEqual([[revision, [claim.id, objection.id]]]);
  });

  it("groups only adjacent routine updates from the same chain", () => {
    const peer = (seq: number, chain: string) => message(seq, chain, {
      recipients: ["claude"], metadata: { via: "mcp_chat_send_message" },
    });
    const messages = [user(1, "chain"), peer(2, "chain"), peer(3, "chain"), peer(4, "other"),
      message(5, "chain", { kind: "user_question", metadata: { question_state: "pending" } }),
      message(6, "chain", { metadata: { turn_complete: true } }),
      message(7, "chain", { kind: "activity_pill", metadata: { warning: true } }),
    ];
    expect(chatDisplayRows(messages, false, () => false).rows).toHaveLength(7);
    const { rows, anchorByMessage } = chatDisplayRows(messages, true, () => false);
    expect(rows.filter(row => row.quiet).map(row => row.messages.map(entry => entry.seq))).toEqual([[2, 3], [4]]);
    expect(rows.filter(row => !row.quiet).map(row => row.messages[0].seq)).toEqual([1, 5, 6, 7]);
    expect(anchorByMessage.get(messages[2].id)).toBe(messages[1].id);
  });
});
