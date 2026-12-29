import { describe, expect, it } from "vitest";
import type { ChatMessage } from "../../types/api";
import { chatDisplayRows, requestProgress, unreadBoundary } from "./requestProgress";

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
  it("links the caller's initial reply and final report to different messages", () => {
    const prompt = user(1, "request");
    const reply = message(2, "request", { metadata: { turn_complete: true } });
    const report = message(3, "request", { metadata: { turn_complete: true } });
    const progress = requestProgress([prompt, reply, report], {}, null, undefined, {
      "turn-3": {
        request_id: "request", handle: "codex", status: "completed", report_for: "turn-2",
        callers: [], helper: false, reveal: false,
      },
    });
    expect(progress.get(prompt.id)?.outcomes.map(entry => [entry.label, entry.message.id])).toEqual([
      ["@codex reply", reply.id],
      ["@codex report", report.id],
    ]);
  });

  it("folds nested helpers under the caller but keeps the other request and owner decisions visible", () => {
    const owner = message(2,"a",{ metadata:{turn_complete:true} });
    const helper = message(3,"a",{sender_id:"claude",metadata:{turn_complete:true}});
    const independent = message(5,"b",{sender_id:"claude",metadata:{turn_complete:true}});
    const nested = message(6,"a",{sender_id:"reader",metadata:{streaming:true}});
    const question = message(7,"a",{turn_id:"turn-6",kind:"user_question"});
    const approval = message(8,"a",{turn_id:"turn-3",kind:"permission_card"});
    const failure = message(9,"a",{turn_id:"turn-3",metadata:{error:true}});
    const conflict = message(10,"a",{turn_id:"turn-6",metadata:{conflict_unresolved:true}});
    const entries = [user(1,"a"),owner,helper,user(4,"b"),independent,nested,question,approval,failure,conflict];
    const base = {request_id:"a",handle:"codex",helper:false,status:"completed" as const,report_for:null,reveal:false,callers:[]};
    const turns = {
      "turn-2":base,
      "turn-3":{...base,handle:"claude",helper:true,callers:[{turn_id:"turn-2",handle:"codex"}]},
      "turn-5":{...base,request_id:"b",handle:"claude"},
      "turn-6":{...base,handle:"reader",status:"running" as const,helper:true,callers:[{turn_id:"turn-3",handle:"claude"}]},
    };
    for(const quiet of [false,true]){
      const render = (expanded = new Set<string>()) => chatDisplayRows(entries,quiet,()=>false,new Map(),expanded,turns);
      const {rows,anchorByMessage}=render();
      expect(rows.map(row=>row.message?.seq)).toEqual([1,2,4,5,7,8,9,10]);
      expect(rows[1].trace.map(m=>m.seq)).toEqual([3,6]);
      expect(anchorByMessage.get(nested.id)).toBe(owner.id);
      expect(render(new Set([owner.id])).rows.map(row=>row.message?.seq)).toEqual(entries.map(m=>m.seq));
    }
    const fallback = {...turns,"turn-3":{...turns["turn-3"],reveal:true}};
    expect(chatDisplayRows(entries,true,()=>false,new Map(),new Set(),fallback).rows.some(row=>row.message===helper)).toBe(true);
    expect(chatDisplayRows(entries,false,()=>false).rows).toHaveLength(entries.length);
  });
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
    expect([...groups.get(second.id)!.agents]).toEqual([["codex", "Running tool"], ["claude", "Assigned"]]);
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

  it("folds interleaved runs once each and restores chronological rows on expansion", () => {
    const peer = (seq: number, chain: string) => message(seq, chain, {
      recipients: ["claude"], metadata: { via: "mcp_chat_send_message" },
    });
    const messages = [user(1, "chain"), peer(2, "chain"), peer(3, "chain"), peer(4, "other"),
      message(5, "chain", { kind: "user_question", metadata: { question_state: "pending" } }),
      message(6, "chain", { metadata: { turn_complete: true } }),
      message(7, "chain", { kind: "activity_pill", metadata: { warning: true } }),
      message(8, "chain", { kind: "merge_notice", sender_kind: "system", metadata: { merged_sha: "abc" } }),
    ];
    expect(chatDisplayRows(messages, false, () => false).rows).toHaveLength(8);
    const { rows, anchorByMessage } = chatDisplayRows(messages, true, () => false);
    expect(rows.map(row => row.trace.map(entry => entry.seq))).toEqual([[2, 3, 8], [4], [], [], []]);
    expect(rows.flatMap(row => row.message?.seq ?? [])).toEqual([1, 5, 6, 7]);
    expect(anchorByMessage.get(messages[2].id)).toBe(messages[0].id);
    expect(unreadBoundary(rows, { since: 1, through: 8 })).toEqual({ id: messages[3].id, afterPrompt: false });
    expect(unreadBoundary(rows, { since: 7, through: 8 })).toEqual({ id: messages[0].id, afterPrompt: true });
    const open = new Set([messages[0].id, messages[3].id]);
    const expanded = chatDisplayRows(messages, true, () => false, new Map(), open);
    expect(expanded.rows.map(row => row.message)).toEqual(messages);
    expect(expanded.anchorByMessage.get(messages[2].id)).toBe(messages[2].id);
    expect(unreadBoundary(expanded.rows, { since: 1, through: 8 })).toEqual({ id: messages[1].id, afterPrompt: false });
  });

  it("folds a lone merge, narration, checks, answered consults and completed peer handoffs", () => {
    const updates = [
      message(1, "merge", { kind: "merge_notice", sender_kind: "system" }),
      message(2, "progress", { metadata: { streaming: false, turn_complete: false } }),
      message(3, "check", { kind: "system_notice", metadata: { kind: "workflow_check_passed" } }),
      message(4, "check", { kind: "merge_notice", metadata: { kind: "post_merge_check_passed" } }),
      message(5, "consult", { kind: "consult_thread", metadata: { consult_role: "question" } }),
      message(6, "peer", { recipients: ["claude"], metadata: { via: "mcp_chat_send_message", turn_complete: true } }),
      message(7, "dispatch", { kind: "dispatch_card", metadata: { status: "dispatched" } }),
      message(8, "activity", { kind: "activity_pill" }),
    ];
    const { rows } = chatDisplayRows(updates, true, () => false);
    expect(rows.every(row => !row.message)).toBe(true);
    expect(rows.flatMap(row => row.trace)).toEqual(updates);
  });

  it("keeps imported replies with trajectory IDs and no lifecycle markers visible", () => {
    const imported = message(2, "import", { turn_id: "imported-turn", metadata: {} });
    const { rows } = chatDisplayRows([user(1, "import"), imported], true, () => false);
    expect(rows[1].message).toEqual(imported);
    expect(rows[0].trace).toEqual([]);
  });

  it("keeps decisions, failures, Git warnings, streaming text and final answers in the main column", () => {
    const visible = [
      message(1, "c", { kind: "permission_card" }),
      message(2, "c", { kind: "user_question", metadata: { question_state: "pending" } }),
      message(3, "c", { kind: "dispatch_card", metadata: { status: "awaiting_confirmation" } }),
      message(4, "c", { kind: "consult_thread", metadata: { consult_role: "question" } }),
      message(5, "c", { metadata: { streaming: true } }),
      message(6, "c", { metadata: { turn_complete: true } }),
      message(7, "c", { metadata: { review_verdict: { verdict: "request_changes" } } }),
      message(8, "c", { metadata: { via: "mcp_chat_send_message" } }),
      message(9, "c", { kind: "agent_action" }),
      ...[{ error: true }, { warning: true }, { kind: "workflow_check_failed" }, { kind: "post_merge_check_failed" },
        { git_handoff_report: {} }, { blocked_paths: ["file"] }, { conflict_unresolved: true }, { existing_workspace_changes: true }]
        .map((metadata, i) => message(i + 10, "c", { kind: "merge_notice", metadata })),
    ];
    const result = chatDisplayRows(visible, true, entry => entry.kind === "consult_thread");
    expect(result.rows.map(row => row.message)).toEqual(visible);
  });
});
