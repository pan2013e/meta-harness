import { useState } from "react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useChatStore, useChatStoreApi } from "../../store/chatStore";
import type { ChatMessage } from "../../types/api";
import { Button } from "../common/Button";
import { confirm } from "../common/confirm";

export function RecoveredBranchNotice({ message, turn }: { message: ChatMessage; turn: string }) {
  const store = useChatStoreApi();
  const [busy, setBusy] = useState(false);
  const canDecide = useChatStore(state =>
    message.metadata.forked_history !== true &&
    state.activeSession?.id === message.session_id && state.activeSession.archived_at == null);
  const resolved = useChatStore(state => state.messages.some(item => item.metadata.off_branch_decision_for === turn));
  if (resolved) return null;
  const decide = async (apply: boolean) => {
    if (apply && !await confirm({
      title: "Bring recovered changes into the session?",
      body: "Meta-Harness will merge the saved branch into the chat’s integration checkout.",
      confirmLabel: "Bring changes into session",
      tone: "default",
    })) return;
    setBusy(true);
    try {
      const result = await api.recoverInterruptedGit(message.session_id, turn, apply ? "apply_recovered" : "leave_recovered");
      if (result.message) store.getState().handleWsEvent({ type: "chat.message_created", message: result.message });
    } catch (error) {
      reportInAppError(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="px-4 py-2 sm:px-6">
      <section aria-label="Recovered Git branch" className="mx-auto max-w-[48rem] rounded-lg border border-warn/30 bg-warn-soft px-3 py-2 text-xs text-ink">
        <h3 className="mb-1 font-semibold">Completed with warning</h3>
        <p className="select-text [overflow-wrap:anywhere]">{message.content}</p>
        {canDecide && <div className="mt-2 flex flex-wrap items-center gap-2">
          <Button type="button" size="sm" variant="secondary" disabled={busy} onClick={() => void decide(true)}>Bring changes into session</Button>
          <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => void decide(false)}>Leave them out</Button>
        </div>}
      </section>
    </div>
  );
}
