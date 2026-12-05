import { useEffect, useRef, useState } from "react";
import { MessageCircle, Plus, Send, Square, Trash2 } from "lucide-react";
import { api, WsHubClient, type ChatSnapshot } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { composerDraftKey, useAppStore } from "../../store/useAppStore";
import type { Session } from "../../types/api";
import { MarkdownBlock } from "../common/MarkdownBlock";

export function SideChatPane({ sideId, visible }: { sideId: string; visible: boolean }) {
  const [snapshot, setSnapshot] = useState<ChatSnapshot | null>(null);
  const [error, setError] = useState("");
  const [sending, setSending] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const bottom = useRef<HTMLDivElement>(null);
  const key = composerDraftKey(sideId, null);
  const text = useAppStore((state) => state.composerDrafts[key]?.text ?? "");
  const write = useAppStore((state) => state.updateComposerDraft);
  const sendPending = useRef(false);
  const busy = snapshot && Object.values(snapshot.statuses).some(([status]) => !["idle", "error", "hibernated"].includes(status));

  useEffect(() => {
    if (!visible) return;
    let timer: number | undefined;
    const schedule = () => {
      if (timer !== undefined) return;
      timer = window.setTimeout(() => {
        timer = undefined;
        setRefresh((value) => value + 1);
      }, 220);
    };
    const socket = new WsHubClient((event) => {
      if (event.type.startsWith("chat.") || event.type === "member.status_changed") schedule();
    }, schedule);
    socket.connect(sideId);
    return () => { socket.disconnect(); window.clearTimeout(timer); };
  }, [sideId, visible]);

  useEffect(() => {
    if (!visible) return;
    const request = new AbortController();
    void api.getSession(sideId, request.signal).then((detail) => {
      if (!request.signal.aborted) {
        setSnapshot(detail);
        setError("");
      }
    }).catch((reason) => {
      if (!request.signal.aborted) setError(reason instanceof Error ? reason.message : String(reason));
    });
    return () => request.abort();
  }, [refresh, sideId, visible]);

  useEffect(() => { bottom.current?.scrollIntoView?.({ block: "nearest" }); }, [snapshot?.messages?.length]);

  const send = async () => {
    const question = text.trim();
    if (!question || sendPending.current || !snapshot || busy) return;
    sendPending.current = true;
    setSending(true);
    try {
      await api.postMessage(sideId, question, { client_message_id: crypto.randomUUID() });
      write(key, (draft) => draft.text.trim() === question ? { text: "" } : {});
      setRefresh((value) => value + 1);
    } catch (reason) {
      reportInAppError(reason);
    } finally {
      sendPending.current = false;
      setSending(false);
    }
  };

  return (
    <section aria-label="Side chat" className="flex min-h-0 min-w-0 flex-1 flex-col bg-panel">
      <div className="flex items-center justify-between gap-2 border-b border-line px-3 py-2 text-xs">
        <span className="truncate">Read-only workspace{snapshot?.members[0] ? ` · @${snapshot.members[0].handle}` : ""}</span>
        {busy && <button type="button" className="settings-button" onClick={() => void api.cancelSession(sideId)
          .then(() => setRefresh((value) => value + 1)).catch(reportInAppError)}>
          <Square className="h-3 w-3" /> Stop
        </button>}
      </div>
      <div className="min-h-0 flex-1 space-y-3 overflow-auto p-3">
        {error && <p role="alert" className="text-sm text-neg">{error}</p>}
        {!snapshot && !error && <p className="text-xs text-ink-muted">Loading side chat…</p>}
        {snapshot && !snapshot.messages?.length && (
          <p className="text-sm text-ink-muted">Ask about the parent chat or its workspace.</p>
        )}
        {snapshot?.messages?.filter((message) => message.content.trim() && (message.kind === "text" || message.kind === "system_notice")).map((message) => (
          <article key={message.id} className="rounded-lg border border-line bg-elevated/40 p-3">
            <p className="mb-1 text-xs font-semibold">{message.kind === "system_notice" ? "Meta-Harness" : message.sender_kind === "user" ? "You" : `@${message.sender_id}`}</p>
            <MarkdownBlock content={message.content} sessionId={sideId} />
          </article>
        ))}
        <div ref={bottom} />
      </div>
      <form className="flex items-end gap-2 border-t border-line p-2"
        onSubmit={(event) => { event.preventDefault(); void send(); }}>
        <textarea aria-label="Message the side chat" placeholder="Ask a question…" rows={2} value={text}
          onChange={(event) => write(key, () => ({ text: event.target.value }))}
          onKeyDown={(event) => { if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); void send(); } }}
          className="min-w-0 flex-1 resize-y rounded-lg border border-line bg-inset p-2 text-sm" />
        <button type="submit" aria-label="Send side chat message" disabled={!text.trim() || sending || !snapshot || !!busy}
          className="rounded-lg bg-brand p-2 text-white disabled:opacity-50"><Send className="h-4 w-4" /></button>
      </form>
    </section>
  );
}

export function SideChatsMenu({ parent }: { parent: Session }) {
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<Session[]>([]);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const openTab = useAppStore((state) => state.openSideChatTab);
  const closeTab = useAppStore((state) => state.closeTab);

  useEffect(() => {
    if (!open) return;
    let current = true;
    setLoading(true);
    void api.listSideChats(parent.id).then(({ sessions }) => { if (current) setItems(sessions); })
      .catch((error) => { if (current) reportInAppError(error); })
      .finally(() => { if (current) setLoading(false); });
    return () => { current = false; };
  }, [open, parent.id]);

  const create = async () => {
    setLoading(true);
    try {
      const { session } = await api.createSideChat(parent.id);
      openTab(parent.id, session.id, session.title);
      setOpen(false);
    } catch (error) { reportInAppError(error); }
    finally { setLoading(false); }
  };
  const remove = async (id: string) => {
    setLoading(true);
    try {
      await api.deleteSession(id);
      closeTab(`side:${id}`);
      setItems((items) => items.filter((item) => item.id !== id));
      setDeleting(null);
    } catch (error) { reportInAppError(error); }
    finally { setLoading(false); }
  };
  return (
    <div className="relative">
      <button type="button" aria-label="Side chats" aria-expanded={open} title="Side chats"
        className="inline-flex items-center gap-1.5 rounded-md p-1.5 text-xs text-ink-soft hover:bg-hover"
        onClick={() => setOpen((value) => !value)}>
        <MessageCircle className="h-3.5 w-3.5" /><span className="hidden lg:inline">Side chats</span>
      </button>
      {open && (
        <div role="region" aria-label="Side chats" className="absolute right-0 top-full z-40 mt-1 w-60 rounded-xl border border-line bg-panel p-2 shadow-xl">
          {items.map((item) => (
            <div key={item.id} className="flex items-center gap-1">
              <button type="button" className="min-w-0 flex-1 truncate rounded px-2 py-1.5 text-left text-xs hover:bg-hover"
                onClick={() => { openTab(parent.id, item.id, item.title); setOpen(false); }}>{item.title}</button>
              {deleting === item.id ? <button type="button" disabled={loading} className="p-1 text-xs text-neg"
                onClick={() => void remove(item.id)}>Delete</button> :
                <button type="button" disabled={loading} aria-label={`Delete ${item.title}`} className="p-1 text-ink-muted hover:text-neg"
                  onClick={() => setDeleting(item.id)}><Trash2 className="h-3 w-3" /></button>}
            </div>
          ))}
          {loading && !items.length && <p className="p-2 text-xs text-ink-muted">Loading side chats…</p>}
          {parent.archived_at == null && <button type="button" className="settings-button mt-1" disabled={loading}
            onClick={() => void create()}><Plus className="h-3.5 w-3.5" /> New side chat</button>}
        </div>
      )}
    </div>
  );
}
