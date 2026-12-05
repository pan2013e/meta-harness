import { useEffect, useState } from "react";
import { MessageCircle, Plus, Trash2 } from "lucide-react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { ChatStoreContext } from "../../store/chatStore";
import { createAppStore, useAppStore } from "../../store/useAppStore";
import type { Session } from "../../types/api";
import { ChatPane } from "./ChatPane";

export function SideChatPane({ sideId, visible }: { sideId: string; visible: boolean }) {
  const [store] = useState(createAppStore);
  useEffect(() => {
    if (!visible) return;
    const sync = (state: ReturnType<typeof useAppStore.getState>) => {
      const { adapters, adapterCatalogs, adapterDefaults, composerDrafts, probes, quotas, remoteAccess } = state;
      store.setState({ adapters, adapterCatalogs, adapterDefaults, composerDrafts, probes, quotas, remoteAccess });
    };
    const main = useAppStore.getState();
    store.setState({
      updateComposerDraft: main.updateComposerDraft,
      refreshHarnessProbes: main.refreshHarnessProbes,
      openWhiteboard: main.openWhiteboard,
    });
    sync(main);
    const unsubscribe = useAppStore.subscribe(sync);
    const disconnect = store.getState().connectSideChat(sideId);
    return () => { unsubscribe(); disconnect(); };
  }, [store, sideId, visible]);

  return (
    <section aria-label="Side chat" className="flex min-h-0 min-w-0 flex-1 flex-col bg-panel">
      <div className="border-b border-line px-3 py-2 text-xs text-ink-muted">Read-only workspace</div>
      <ChatStoreContext.Provider value={store}>
        <ChatPane />
      </ChatStoreContext.Provider>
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
      await useAppStore.getState().deleteSessionById(id);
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
