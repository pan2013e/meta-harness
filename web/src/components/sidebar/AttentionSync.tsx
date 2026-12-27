import { useEffect } from "react";
import { api, type InboxChat } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";

export async function openAttentionChat(chat: InboxChat, onNavigate?: () => void) {
  const request = chat.requests[0];
  try {
    const reviewed = request && await api.markInbox(chat.session_id, request.id, { kind: "read" });
    const target = request?.message ?? chat.turn_recovery ?? chat.recovery;
    await useAppStore.getState().openReferencedChat(chat.project_id, chat.parent?.[0] ?? chat.session_id,
      chat.parent ? { id: chat.session_id, title: chat.title } : undefined,
      target ? { sessionId: chat.session_id, messageId: target.id, seq: target.seq } : undefined);
    const current = useAppStore.getState();
    if (current.workspaceLoadError || current.activeSession?.id !== (chat.parent?.[0] ?? chat.session_id)) return;
    if (reviewed?.hop && current.activeSession.id === chat.session_id) {
      useAppStore.setState({ hopPaused: reviewed.hop });
    }
    if (!request && !target && chat.failed_check) current.setDiffModalOpen(true);
    onNavigate?.();
  } catch (cause) {
    reportInAppError(cause);
  }
}

const ATTENTION_CHANGED = "mh-attention-changed";

/** Why a chat needs attention, and what clears that reason. A paused task clears when it resumes or stops. */
export function attentionReason(chat: InboxChat): { label: string; clear?: "snooze" | "dismiss" } {
  const requests = chat.requests.length;
  if (requests) return { label: requests === 1 ? "Waiting for you" : `${requests} requests`, clear: "snooze" };
  if (chat.turn_recovery) return { label: "Paused task" };
  return { label: chat.recovery ? "Interrupted Git work" : "Check failed", clear: chat.follow_up ? "dismiss" : undefined };
}

/** Snooze a chat's open requests, or dismiss its failed check or interrupted work. */
export async function clearAttention(chat: InboxChat) {
  const { clear } = attentionReason(chat);
  try {
    if (clear === "snooze") {
      await Promise.all(chat.requests.map(request =>
        api.markInbox(chat.session_id, request.id, { kind: "snooze", minutes: 60 })));
      notifyInApp(`Snoozed “${chat.title}” for one hour.`, "info");
    } else if (clear === "dismiss" && chat.follow_up) {
      await api.dismissInboxFollowUp(chat.session_id, chat.follow_up);
    }
  } catch (cause) {
    reportInAppError(cause);
  } finally {
    window.dispatchEvent(new Event(ATTENTION_CHANGED));
  }
}

// Keep the collapsed sidebar indicator and the drawer on one subscription.
export function AttentionSync() {
  const status = useAppStore(state => state.wsStatus);
  useEffect(() => {
    if (status !== "connected") return;
    const controller = new AbortController();
    let pending = false;
    let stale = false;
    let scheduled: number | undefined;
    let wake: number | undefined;
    let lastRefresh = -Infinity;
    const refresh = async () => {
      if (document.visibilityState === "hidden" || pending) return;
      pending = true;
      lastRefresh = performance.now();
      try {
        const snapshot = await api.inbox(controller.signal);
        if (controller.signal.aborted) return;
        const now = Date.now();
        let nextWake = Infinity;
        const attentionChats = snapshot.chats.flatMap(chat => {
          const requests = chat.requests.filter(request => {
            if (!request.snoozed_until || request.snoozed_until <= now) return true;
            nextWake = Math.min(nextWake, request.snoozed_until);
            return false;
          });
          return requests.length || chat.failed_check || chat.turn_recovery || chat.recovery
            ? [{ ...chat, requests }] : [];
        });
        window.clearTimeout(wake);
        if (Number.isFinite(nextWake)) wake = window.setTimeout(refresh, nextWake - now);
        useAppStore.setState({ attentionChats });
      } catch {
        // Keep the previous snapshot during transient disconnects.
      } finally {
        pending = false;
        if (stale && !controller.signal.aborted) {
          stale = false;
          void refresh();
        }
      }
    };
    const changed = () => {
      if (pending) stale = true;
      else void refresh();
    };
    const schedule = () => {
      if (scheduled !== undefined || document.visibilityState === "hidden") return;
      scheduled = window.setTimeout(() => {
        scheduled = undefined;
        if (pending) schedule();
        else void refresh();
      }, Math.max(1000, 5000 - (performance.now() - lastRefresh)));
    };
    const unsubscribe = useAppStore.subscribe((state, previous) => {
      if (state.sessionActivity !== previous.sessionActivity || state.projects !== previous.projects) schedule();
    });
    void refresh();
    const interval = window.setInterval(refresh, 60_000);
    document.addEventListener("visibilitychange", refresh);
    window.addEventListener(ATTENTION_CHANGED, changed);
    return () => {
      controller.abort();
      unsubscribe();
      window.clearTimeout(scheduled);
      window.clearTimeout(wake);
      window.clearInterval(interval);
      document.removeEventListener("visibilitychange", refresh);
      window.removeEventListener(ATTENTION_CHANGED, changed);
    };
  }, [status]);
  return null;
}
