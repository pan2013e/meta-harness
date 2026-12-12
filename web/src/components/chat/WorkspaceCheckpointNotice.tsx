import { useState } from "react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useChatStore, useChatStoreApi } from "../../store/chatStore";
import type { ChatMessage } from "../../types/api";
import { Button } from "../common/Button";
import { confirm } from "../common/confirm";

export function WorkspaceCheckpointNotice({ message }: { message: ChatMessage }) {
  const store = useChatStoreApi();
  const [busy, setBusy] = useState(false);
  const canCheckpoint = useChatStore(state =>
    message.metadata.forked_history !== true &&
    state.activeSession?.id === message.session_id && state.activeSession.archived_at == null);
  const resolved = useChatStore(state => state.messages.some(item => item.metadata.checkpoint_for === message.id));
  if (resolved) return null;
  const checkpoint = async () => {
    if (!await confirm({
      title: "Checkpoint these changes?",
      body: "Meta-Harness will save the current changes on the managed branch if they still match this offer.",
      confirmLabel: "Checkpoint changes",
      tone: "default",
    })) return;
    setBusy(true);
    try {
      const saved = await api.checkpointWorkspace(message.session_id, message.id);
      store.getState().handleWsEvent({ type: "chat.message_created", message: saved });
    } catch (error) {
      reportInAppError(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="px-4 py-2 sm:px-6">
      <section aria-label="Workspace checkpoint" className="mx-auto max-w-[48rem] rounded-lg border border-line bg-elevated px-3 py-2 text-xs text-ink">
        <p className="select-text">{message.content}</p>
        {canCheckpoint && <Button className="mt-2" type="button" size="sm" variant="secondary" disabled={busy} onClick={() => void checkpoint()}>
          {busy ? "Saving changes…" : "Checkpoint these changes"}
        </Button>}
      </section>
    </div>
  );
}
