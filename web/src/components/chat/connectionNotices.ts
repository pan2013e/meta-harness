import type { ChatMessage } from "../../types/api";

export function isConnectionFailure(message: ChatMessage) {
  if (message.kind !== "text" || !message.turn_id || message.metadata.streaming === true
      || (message.sender_kind !== "member" && message.sender_kind !== "orchestrator")) return false;
  const text = message.content.trim();
  return message.metadata.error_reason === "network" ||
    (text.startsWith("Codex can't reach chatgpt.com to look up your ChatGPT workspace.") &&
      text.endsWith("(workspace routing discovery failed)"));
}

interface Outage {
  notices: ChatMessage[];
  latest: ChatMessage;
  attempts: Set<string>;
  chains: Set<string>;
  recovered: boolean;
  mergePending: boolean;
  mergeResolved: boolean;
}

export function connectionNotices(messages: ChatMessage[]) {
  const active = new Map<string, Outage>();
  const finished: Outage[] = [];
  const reportsByTurn = new Map<string, ChatMessage[]>();
  const resolvedTurns = new Map<string, number>();
  const integratedCommits = new Map<string, number>();
  for (const message of messages) {
    if (message.kind === "merge_notice" && message.sender_kind === "system" && message.sender_id === "git-broker") {
      const { resolved_recovery_turn, integrated_source_commit } = message.metadata;
      if (typeof resolved_recovery_turn === "string") resolvedTurns.set(resolved_recovery_turn, message.seq);
      if (typeof integrated_source_commit === "string") integratedCommits.set(integrated_source_commit, message.seq);
    }
    if (message.kind === "merge_notice" && message.turn_id && (
      message.metadata.git_handoff_report || message.metadata.recovered_worktree_turn
    )) {
      const reports = reportsByTurn.get(message.turn_id) ?? [];
      reports.push(message);
      reportsByTurn.set(message.turn_id, reports);
    }
  }
  for (const message of messages) {
    if (!message.turn_id || message.kind !== "text") continue;
    const outage = active.get(message.sender_id);
    if (isConnectionFailure(message)) {
      const current = outage ?? {
        notices: [], latest: message, attempts: new Set<string>(), chains: new Set<string>(),
        recovered: false, mergePending: false, mergeResolved: false,
      };
      current.notices.push(message);
      current.latest = message;
      current.attempts.add(message.turn_id);
      current.chains.add(message.chain_id);
      current.mergePending ||= Boolean(message.metadata.conflict_resolution || message.metadata.executor_conflict_resolution);
      active.set(message.sender_id, current);
    } else if (outage && message.metadata.error_reason === "merge_unresolved" &&
      (outage.attempts.has(message.turn_id) || outage.chains.has(message.chain_id))) {
      outage.notices.push(message);
      outage.latest = message;
      outage.attempts.add(message.turn_id);
      outage.mergePending = true;
    } else if (outage && message.metadata.turn_complete === true && message.metadata.error !== true
      && message.metadata.cancelled !== true && !outage.attempts.has(message.turn_id)) {
      outage.recovered = true;
      if (message.metadata.conflict_resolution || message.metadata.executor_conflict_resolution) {
        outage.mergePending = false;
      }
      finished.push(outage);
      active.delete(message.sender_id);
    }
  }
  const groups = new Map<string, Outage>();
  const anchorByMessage = new Map<string, string>();
  for (const outage of [...finished, ...active.values()]) {
    if (outage.mergePending) {
      const unresolved = outage.notices.filter(notice =>
        notice.metadata.conflict_resolution || notice.metadata.executor_conflict_resolution || notice.metadata.error_reason === "merge_unresolved");
      outage.mergeResolved = unresolved.length > 0 && unresolved.every(notice => {
        const conflict = (notice.metadata.executor_conflict_resolution ?? notice.metadata.conflict_resolution) as { member_commit?: string } | undefined;
        return Math.max(resolvedTurns.get(notice.turn_id ?? "") ?? 0, integratedCommits.get(conflict?.member_commit ?? "") ?? 0) > notice.seq;
      });
      if (outage.mergeResolved) outage.mergePending = false;
    }
    for (const turn of outage.attempts) {
      outage.notices.push(...reportsByTurn.get(turn) ?? []);
    }
    outage.notices.sort((a, b) => a.seq - b.seq);
    if (outage.notices.length === 1 && !outage.mergeResolved && (!outage.recovered || outage.mergePending)) continue;
    groups.set(outage.latest.id, outage);
    for (const notice of outage.notices) {
      if (notice.id !== outage.latest.id) anchorByMessage.set(notice.id, outage.latest.id);
    }
  }
  return { groups, anchorByMessage };
}
