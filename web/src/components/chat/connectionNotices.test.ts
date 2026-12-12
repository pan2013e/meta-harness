import { expect, it } from "vitest";
import type { ChatMessage } from "../../types/api";
import { connectionNotices } from "./connectionNotices";

const legacy = "Codex can't reach chatgpt.com to look up your ChatGPT workspace. (workspace routing discovery failed)";

function message(seq: number, actor: string, turn_id: string, metadata: ChatMessage["metadata"] = {}, content = ""): ChatMessage {
  return {
    seq, id: String(seq), session_id: "session", sender_kind: "member", sender_id: actor, turn_id,
    chain_id: "chain", parent_msg_id: null, kind: "text", content, recipients: [], created_at: seq, metadata,
  };
}

it("groups retries by member, retains saved work, and closes each outage once", () => {
  const originals = [
    message(1, "codex", "turn1", { error_reason: "network" }),
    message(2, "claude", "peer", { error_reason: "network" }),
    message(3, "codex", "turn2", { turn_complete: true }, legacy),
    { ...message(4, "git-broker", "turn2", { git_handoff_report: {} }), kind: "merge_notice" as const },
    message(5, "codex", "turn2", { error_reason: "merge_unresolved" }),
    message(6, "codex", "turn3", { turn_complete: true }),
    message(7, "codex", "turn4", { turn_complete: true }),
    message(8, "codex", "turn5", { error_reason: "network" }),
  ];
  const { groups, anchorByMessage } = connectionNotices(originals);
  const recovered = groups.get("5");
  expect(recovered?.notices.map(({ id }) => id)).toEqual(["1", "3", "4", "5"]);
  expect(recovered?.attempts.size).toBe(2);
  expect(recovered?.recovered).toBe(true);
  expect(recovered?.mergePending).toBe(true);
  expect([...anchorByMessage.entries()]).toEqual([["1", "5"], ["3", "5"], ["4", "5"]]);
  expect(groups.size).toBe(1);
});

it("does not fold a separate conflict into an outage", () => {
  const unrelated = { ...message(2, "codex", "other", { error_reason: "merge_unresolved" }), chain_id: "other" };
  const { anchorByMessage } = connectionNotices([message(1, "codex", "first", { error_reason: "network" }), unrelated]);
  expect(anchorByMessage.size).toBe(0);
});
