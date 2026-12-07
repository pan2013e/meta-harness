import { useEffect, useRef, useState } from "react";
import { MessageCircle, Plus, Trash2 } from "lucide-react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { ChatStoreContext } from "../../store/chatStore";
import { createAppStore, useAppStore } from "../../store/useAppStore";
import type { Session } from "../../types/api";
import { ChatPane } from "./ChatPane";

export function SideChatPane({ sideId, visible }: { sideId: string; visible: boolean }) {
  const [store] = useState(createAppStore);
  const [choices, setChoices] = useState<Awaited<ReturnType<typeof api.getSession>>["members"]>([]);
  const [switching, setSwitching] = useState(false);
  const visibleChat = useRef<string | null>(null);
  useEffect(() => {
    visibleChat.current = visible ? sideId : null;
    return () => { visibleChat.current = null; };
  }, [visible, sideId]);
  const session = store((state) => state.activeSession);
  const currentMember = store((state) => state.members[0]?.handle);
  const busy = store((state) => Object.values(state.memberStatuses).some(({ turnId }) => turnId != null));
  const parentId = session?.side_chat_parent_id;
  useEffect(() => {
    if (!visible || !parentId) return;
    const controller = new AbortController();
    void api.getSession(parentId, controller.signal).then(({ members }) => {
      if (!controller.signal.aborted) setChoices(members);
    }).catch((error) => { if (!controller.signal.aborted) reportInAppError(error); });
    return () => controller.abort();
  }, [parentId, visible]);

  const switchMember = async (handle: string) => {
    setSwitching(true);
    try {
      await api.switchSideChatMember(sideId, handle);
      if (visibleChat.current === sideId) await store.getState().selectSession(sideId);
    } catch (error) {
      if (visibleChat.current === sideId) reportInAppError(error);
    } finally {
      setSwitching(false);
    }
  };
  useEffect(() => {
    if (!visible) return;
    const sync = (state: ReturnType<typeof useAppStore.getState>) => {
      const { adapters, adapterCatalogs, adapterDefaults, composerDrafts, probes, quotas, remoteAccess, skills, messageJump } = state;
      store.setState({ adapters, adapterCatalogs, adapterDefaults, composerDrafts, probes, quotas, remoteAccess, skills, messageJump });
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
      <div className="flex items-center justify-between gap-2 border-b border-line px-3 py-2 text-xs text-ink-muted">
        <span>Read-only workspace</span>
        {choices.length > 0 && <select className="settings-input max-w-48" aria-label="Side chat agent"
          value={currentMember ?? ""} disabled={switching || busy || session?.archived_at != null}
          onChange={(event) => void switchMember(event.currentTarget.value)}>
          {!choices.some(({ handle }) => handle === currentMember) &&
            <option value={currentMember ?? ""} disabled>{currentMember ? `@${currentMember}` : "Choose an agent"}</option>}
          {choices.map((member) => <option key={member.handle} value={member.handle}>@{member.handle}</option>)}
        </select>}
      </div>
      <ChatStoreContext.Provider value={store}>
        <ChatPane />
      </ChatStoreContext.Provider>
    </section>
  );
}

export function SideChatsMenu({ parent }: { parent: Session }) {
  return <SideChatsMenuForParent key={parent.id} parent={parent} />;
}

function SideChatsMenuForParent({ parent }: { parent: Session }) {
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<Session[]>([]);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [chosenMember, setChosenMember] = useState("");
  const menu = useRef<HTMLDivElement>(null);
  const members = useAppStore((state) => state.members);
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

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: PointerEvent) => {
      if (event.target instanceof Node && !menu.current?.contains(event.target)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") { setOpen(false); menu.current?.querySelector("button")?.focus(); }
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const create = async () => {
    setLoading(true);
    try {
      const { session } = await api.createSideChat(parent.id, chosenMember || undefined);
      if (useAppStore.getState().activeSession?.id !== parent.id) return;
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
    <div className="relative" ref={menu}>
      <button type="button" aria-label="Side chats" aria-expanded={open} title="Side chats"
        className="inline-flex items-center gap-1.5 rounded-md p-1.5 text-xs text-ink-soft hover:bg-hover"
        onClick={() => setOpen((value) => !value)}>
        <MessageCircle className="h-3.5 w-3.5" /><span className="hidden lg:inline">Side chats</span>{items.length > 0 && <span className="rounded bg-elevated px-1 text-[10px]">{items.length}</span>}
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
          {!loading && !items.length && <p className="p-2 text-xs text-ink-muted">No side chats yet.</p>}
          {parent.archived_at == null && <div className="mt-1 flex flex-wrap gap-2">
            <select className="settings-input w-full" aria-label="New side chat agent" value={chosenMember}
              onChange={(event) => setChosenMember(event.currentTarget.value)}>
              <option value="">{parent.orchestrator_member ? `Default · @${parent.orchestrator_member}` : "Default agent"}</option>
              {members.map((member) => <option key={member.handle} value={member.handle}>@{member.handle}</option>)}
            </select>
            <button type="button" className="settings-button" disabled={loading}
              onClick={() => void create()}><Plus className="h-3.5 w-3.5" /> New side chat</button>
          </div>}
        </div>
      )}
    </div>
  );
}
