import type { ChatMessage, GitCheckStatus, MemberStatus, RequestTurns, RequestTurnView } from "../../types/api";

export function helperLabel(turn?: RequestTurnView) {
  if (!turn?.helper || !turn.callers.length) return undefined;
  const callers = new Set(turn.callers.map(caller => `@${caller.handle}`));
  return `@${turn.handle}, working for ${[...callers].join(", ")}`;
}

export const liveLabels: Partial<Record<MemberStatus, string>> = {
  spawning: "Starting",
  thinking: "Working",
  running_tool: "Running tool",
  consulting: "Consulting",
  waiting_permission: "Waiting for approval",
  waiting_background: "Waiting for background work",
};

export interface ProgressEntry {
  id: string;
  message: ChatMessage;
  label: string;
  issue?: boolean;
}

export interface RequestProgress {
  anchor: ChatMessage;
  chains: Set<string>;
  agents: Map<string, string>;
  assignments: ProgressEntry[];
  outcomes: ProgressEntry[];
  disagreements: { revision: string; verdicts: ProgressEntry[] }[];
  dispatchTasks: number;
  checkRunning: boolean;
}

type LiveMember = { status: MemberStatus; turnId: string | null; chainId?: string };

function isAgent(message: ChatMessage) {
  return message.sender_kind === "member" || message.sender_kind === "orchestrator";
}

function isPeerMessage(message: ChatMessage) {
  return isAgent(message) && message.metadata.via === "mcp_chat_send_message" && message.recipients.length > 0;
}

function isFinalReply(message: ChatMessage) {
  return isAgent(message) && message.kind === "text" && !isPeerMessage(message)
    && message.metadata.turn_complete === true && message.metadata.streaming !== true;
}

function text(meta: Record<string, unknown>, key: string) {
  const value = meta[key];
  return typeof value === "string" ? value : undefined;
}

function revisionLabel(revision: string | undefined) {
  return revision ? ` · ${revision.slice(0, 12)}` : "";
}

function outcome(message: ChatMessage, turns: RequestTurns): ProgressEntry | undefined {
  const { metadata: meta, sender_id: sender, id } = message;
  if (meta.kind === "post_merge_check_failed" || meta.kind === "post_merge_check_passed" ||
      meta.kind === "workflow_check_failed" || meta.kind === "workflow_check_passed") {
    const issue = meta.kind === "post_merge_check_failed" || meta.kind === "workflow_check_failed";
    return { id, message, issue, label: `Check ${issue ? "failed" : "passed"}${revisionLabel(text(meta, "commit_sha"))}` };
  }
  if (message.kind === "merge_notice" && (meta.error === true || meta.git_handoff_report)) {
    return { id, message, issue: true, label: meta.git_handoff_report ? "Interrupted Git work" : "Integration failed" };
  }
  if (message.kind === "merge_notice" && typeof meta.merged_sha === "string") {
    return { id, message, label: `Changes integrated${revisionLabel(meta.merged_sha)}` };
  }
  if (message.kind === "dispatch_card" && meta.status === "failed") {
    return { id, message, issue: true, label: "Dispatch failed" };
  }
  const consultStatus = text(meta, "consult_status");
  if (message.kind === "consult_thread" && consultStatus) {
    return { id, message, issue: consultStatus !== "Cancelled", label: `Consult ${consultStatus.toLowerCase()}` };
  }
  if (isFinalReply(message)) {
    if (meta.cancelled === true) return { id, message, label: `@${sender} stopped` };
    if (meta.error_reason === "merge_unresolved") return { id, message, issue: true, label: `@${sender} could not merge changes` };
    if (meta.error === true) return { id, message, issue: true, label: meta.turn_recovery ? `@${sender} paused` : `@${sender} failed` };
    if (message.content.trim()) {
      const report = message.turn_id && turns[message.turn_id]?.report_for;
      return { id, message, label: `@${sender} ${report ? "report" : "reply"}` };
    }
  }
}

const dispatchLabels: Record<string, string> = {
  awaiting_confirmation: "Awaiting confirmation",
  paused: "Paused",
  pending: "Queued",
  dispatched: "Dispatched",
  cancelled: "Cancelled",
  failed: "Failed",
};

function assignmentsFor(message: ChatMessage, answeredConsults: Set<string>, group: RequestProgress) {
  const { id, metadata: meta } = message;
  if (message.kind === "dispatch_card" && Array.isArray(meta.dispatches)) {
    const label = dispatchLabels[text(meta, "status") ?? ""] ?? "Assigned";
    let previous: string | undefined;
    const tasks: unknown[] = meta.dispatches;
    for (const [index, task] of tasks.entries()) {
      if (!task || typeof task !== "object" || !("target" in task) || typeof task.target !== "string") continue;
      const handle = task.target.replace(/^@+/, "");
      const brief = "task_brief" in task && typeof task.task_brief === "string" ? task.task_brief : "";
      const title = brief.trim().replace(/\s+/g, " ").slice(0, 110);
      const sequential = "mode" in task && task.mode === "sequential";
      const after = sequential && previous ? ` · After ${previous}` : "";
      if (sequential) previous = `@${handle}${title ? ` (${title})` : ""}`;
      group.dispatchTasks++;
      if (!group.agents.has(handle) || label === "Awaiting confirmation") group.agents.set(handle, label);
      group.assignments.push({ id: `${id}:${index}`, message, label: `@${handle} · ${title ? `${title} · ` : ""}${label}${after}` });
    }
  } else if (message.kind === "consult_thread" && meta.consult_role === "question") {
    const target = text(meta, "target") ?? message.recipients[0];
    if (!target) return;
    const status = answeredConsults.has(id) ? "Answered" : text(meta, "consult_status") ?? "Requested";
    if (!group.agents.has(target)) group.agents.set(target, `Consult ${status.toLowerCase()}`);
    group.assignments.push({ id, message, label: `@${message.sender_id} consults @${target} · ${status}` });
  } else if (isPeerMessage(message)) {
    for (const handle of message.recipients) {
      if (!group.agents.has(handle)) group.agents.set(handle, "Handoff posted");
    }
    group.assignments.push({ id, message, label: `@${message.sender_id} hands off to ${message.recipients.map(handle => `@${handle}`).join(", ")}` });
  } else if (typeof meta.turn_recovery === "object" && meta.turn_recovery !== null && "recipient" in meta.turn_recovery
      && typeof meta.turn_recovery.recipient === "string") {
    const recipient = meta.turn_recovery.recipient;
    if (!group.agents.has(recipient)) group.agents.set(recipient, "Handoff recipient");
    group.assignments.push({ id, message, label: `@${message.sender_id} hands off to @${recipient}` });
  }
}

/** Build the read-only chat projection. A handle alone never identifies a live turn. */
export function requestProgress(
  messages: ChatMessage[],
  liveMembers: Record<string, LiveMember>,
  check?: GitCheckStatus | null,
  visible?: ReadonlySet<string>,
  turns: RequestTurns = {},
): Map<string, RequestProgress> {
  const aliases = new Map<string, string>();
  const byId = new Map(messages.map(message => [message.id, message]));
  const answeredConsults = new Set<string>();
  for (const message of messages) {
    if (message.kind === "consult_thread" && message.metadata.consult_role === "answer" && message.parent_msg_id) {
      answeredConsults.add(message.parent_msg_id);
    }
    const parent = message.parent_msg_id ? byId.get(message.parent_msg_id) : undefined;
    const source = text(message.metadata, "resume_chain_id") ?? (message.metadata.resumed_turn_id && parent ? parent.chain_id : undefined);
    if (typeof source === "string" && source && source !== message.chain_id) aliases.set(message.chain_id, source);
  }
  function origin(chain: string) {
    const visited = new Set<string>();
    while (!visited.has(chain)) {
      visited.add(chain);
      const parent = aliases.get(chain);
      if (!parent) break;
      chain = parent;
    }
    return chain;
  }

  const groups = new Map<string, RequestProgress>();
  const turnChains = new Map<string, string>();
  const reviews = new Map<RequestProgress, Map<string, Map<string, ProgressEntry>>>();
  for (const message of messages) {
    if (!message.chain_id || message.metadata.forked_history === true) continue;
    const chain = origin(message.chain_id);
    if (message.turn_id) turnChains.set(message.turn_id, chain);
    let group = groups.get(chain);
    if (!group) {
      group = { anchor: message, chains: new Set(), agents: new Map(), assignments: [], outcomes: [], disagreements: [], dispatchTasks: 0, checkRunning: false };
      groups.set(chain, group);
    } else if ((!visible || visible.has(message.id)) &&
        (visible && !visible.has(group.anchor.id) || message.sender_kind === "user" && group.anchor.sender_kind !== "user")) {
      group.anchor = message;
    }
    group.chains.add(message.chain_id);
    if (message.sender_kind === "user") {
      for (const handle of message.recipients) if (!group.agents.has(handle)) group.agents.set(handle, "Assigned");
    } else if (isAgent(message)) {
      if (!group.agents.has(message.sender_id)) group.agents.set(message.sender_id, "Participated");
      if (isFinalReply(message)) group.agents.set(message.sender_id, message.metadata.cancelled === true ? "Stopped"
        : message.metadata.turn_recovery ? "Paused" : message.metadata.error === true ? "Failed" : "Replied");
      if (message.kind === "user_question" && message.metadata.question_state === "pending") {
        group.agents.set(message.sender_id, "Waiting for answer");
      }
    }
    assignmentsFor(message, answeredConsults, group);
    const recorded = outcome(message, turns);
    if (recorded) group.outcomes.push(recorded);

    const verdict = message.metadata.review_verdict;
    if (isFinalReply(message) && message.metadata.error !== true && message.metadata.cancelled !== true
        && typeof verdict === "object" && verdict !== null && "revision" in verdict && typeof verdict.revision === "string"
        && /^[0-9a-f]{40}$|^[0-9a-f]{64}$/.test(verdict.revision)
        && "verdict" in verdict && (verdict.verdict === "approve" || verdict.verdict === "request_changes")) {
      const byRevision = reviews.get(group) ?? new Map();
      const reviewers = byRevision.get(verdict.revision) ?? new Map();
      reviewers.set(message.sender_id, { id: message.id, message, issue: verdict.verdict === "request_changes",
        label: `@${message.sender_id} ${verdict.verdict === "approve" ? "approved" : "requested changes"}` });
      byRevision.set(verdict.revision, reviewers);
      reviews.set(group, byRevision);
    }
  }
  for (const [handle, member] of Object.entries(liveMembers)) {
    const label = liveLabels[member.status];
    if (!label || !member.turnId) continue;
    const chain = member.chainId ? origin(member.chainId) : turnChains.get(member.turnId);
    const agents = chain ? groups.get(chain)?.agents : undefined;
    if (agents && agents.get(handle) !== "Waiting for answer") agents.set(handle, label);
  }
  if (check?.chain_id && check.status === "running") {
    const group = groups.get(origin(check.chain_id));
    if (group) group.checkRunning = true;
  }
  const result = new Map<string, RequestProgress>();
  for (const group of groups.values()) {
    if (group.agents.size < 2 || (visible && !visible.has(group.anchor.id))) continue;
    for (const [revision, reviewers] of reviews.get(group) ?? []) {
      const verdicts = [...reviewers.values()];
      if (verdicts.some(entry => entry.issue) && verdicts.some(entry => !entry.issue)) {
        group.disagreements.push({ revision, verdicts });
      }
    }
    group.outcomes.sort((left, right) => Number(!!right.issue) - Number(!!left.issue) || left.message.seq - right.message.seq);
    result.set(group.anchor.id, group);
  }
  return result;
}

function needsAttention(message: ChatMessage) {
  const meta = message.metadata;
  return message.sender_kind === "user" || meta.warning || meta.error || meta.cancelled
      || meta.error_reason || meta.resumed_turn_id || meta.turn_recovery || meta.review_verdict || meta.decision
      || meta.git_handoff_report || meta.git_published_pr || meta.conflict_unresolved || meta.blocked_paths
      || meta.existing_workspace_changes || meta.off_branch_recovery || meta.historical_source_session
      || meta.recovered_worktree_turn || meta.kind === "post_merge_check_failed" || meta.kind === "workflow_check_failed"
      || meta.status === "failed" || meta.status === "paused" || meta.status === "awaiting_confirmation";
}

function routine(message: ChatMessage) {
  const meta = message.metadata;
  if (needsAttention(message) || meta.streaming) return false;
  if (message.kind === "dispatch_card") return meta.status === "dispatched";
  if (message.kind === "consult_thread") return !meta.consult_status && meta.consult_role === "question";
  if (message.kind === "permission_card" || message.kind === "user_question" || message.kind === "agent_action") return false;
  if (meta.kind === "post_merge_check_passed" || meta.kind === "workflow_check_passed") return true;
  if (message.kind === "merge_notice") {
    // A saved branch still needs manual integration.
    return !meta.member_branch || !!meta.merged_sha;
  }
  if (message.kind === "activity_pill") return true;
  // Unaddressed posts are broadcasts to the human.
  if (meta.via === "mcp_chat_send_message") return isPeerMessage(message);
  // Imported replies can have a trajectory ID without any lifecycle markers.
  return isAgent(message) && message.kind === "text" && !!message.turn_id &&
    (meta.turn_complete === false || (meta.turn_complete == null && meta.streaming === false));
}

export interface ChatDisplayRow {
  id: string;
  message?: ChatMessage;
  trace: ChatMessage[];
  progress?: RequestProgress;
}

/** A collapsed run has one disclosure. Expanded messages keep their original
 * positions (and virtual rows), even when another request interleaves. */
export function chatDisplayRows(
  messages: ChatMessage[],
  quiet: boolean,
  keepVisible: (message: ChatMessage) => boolean,
  progress: Map<string, RequestProgress> = new Map(),
  expanded: ReadonlySet<string> = new Set(),
  turns: RequestTurns = {},
) {
  const rows: ChatDisplayRow[] = [];
  const anchorByMessage = new Map<string, string>();
  const byChain = new Map<string, ChatDisplayRow>();
  const byTurn = new Map<string, ChatDisplayRow>();
  const groups = new Map<string, RequestProgress>();
  for (const group of progress.values()) {
    for (const chain of group.chains) groups.set(chain, group);
  }
  for (const message of messages) {
    const group = groups.get(message.chain_id);
    const key = group?.anchor.id ?? (message.chain_id || message.id);
    const turn = message.turn_id ? turns[message.turn_id] : undefined;
    const helper = turn?.helper && turn.request_id === message.chain_id &&
      message.kind === "text" && message.metadata.via !== "mcp_chat_send_message" && !needsAttention(message);
    const folded = !turn?.reveal && (helper || (quiet && routine(message))) && !keepVisible(message);
    const parent = helper ? turn.callers.map(caller => byTurn.get(caller.turn_id)).find(Boolean) : undefined;
    const anchor = parent ?? byChain.get(key);
    if (folded && anchor) {
      anchor.trace.push(message);
      if (message.turn_id) byTurn.set(message.turn_id, anchor);
      if (!expanded.has(anchor.id)) {
        anchorByMessage.set(message.id, anchor.id);
        continue;
      }
    }
    const row: ChatDisplayRow = { id: message.id, message, trace: [] };
    if (message.turn_id && !byTurn.has(message.turn_id) && !needsAttention(message)) {
      byTurn.set(message.turn_id, row);
    }
    if (!anchor && (folded || progress.has(message.id) || message.sender_kind === "user")) {
      byChain.set(key, row);
      row.progress = group;
      if (folded) {
        row.trace.push(message);
        if (!expanded.has(row.id)) row.message = undefined;
      }
    }
    anchorByMessage.set(message.id, row.id);
    rows.push(row);
  }
  return { rows, anchorByMessage };
}

export function unreadBoundary(rows: ChatDisplayRow[], visit?: { since: number; through: number }) {
  if (!visit || visit.since >= visit.through) return;
  const unread = (message: ChatMessage) => message.seq > visit.since && message.seq <= visit.through;
  // A hidden update may belong to a prompt the reader already saw.
  const first = rows.find(row => row.message ? unread(row.message) : row.trace.some(unread));
  if (first) return { id: first.id, afterPrompt: false };
  const folded = rows.find(row => row.trace.some(unread));
  if (folded) return { id: folded.id, afterPrompt: true };
}
