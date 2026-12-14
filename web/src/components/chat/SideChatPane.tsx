import { Button } from "../common/Button";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { MessageCircle, Plus, Trash2 } from "lucide-react";
import { api } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { ChatStoreContext } from "../../store/chatStore";
import { createAppStore, useAppStore } from "../../store/useAppStore";
import type { Session } from "../../types/api";
import { Select } from "../common/FormControls";
import { ChatPane } from "./ChatPane";
import { SideChatAgentContext, type SideChatAgentControl } from "./sideChatContext";

export { SideChatAgentContext, type SideChatAgentControl };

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
  // Side chats subscribe on a separate socket. Forward curated titles even
  // when the parent socket only receives events for its own transcript.
  useEffect(() => {
    if (session?.id === sideId) useAppStore.getState().syncSideChat(session);
  }, [session, sideId]);
  useEffect(() => {
    if (!visible || !parentId) return;
    const controller = new AbortController();
    void api.getSession(parentId, controller.signal).then(({ members }) => {
      if (!controller.signal.aborted) setChoices(members);
    }).catch((error) => { if (!controller.signal.aborted) reportInAppError(error); });
    return () => controller.abort();
  }, [parentId, visible]);

  const switchMember = useCallback(async (handle: string) => {
    setSwitching(true);
    try {
      await api.switchSideChatMember(sideId, handle);
      if (visibleChat.current === sideId) await store.getState().selectSession(sideId);
    } catch (error) {
      if (visibleChat.current === sideId) reportInAppError(error);
    } finally {
      setSwitching(false);
    }
  }, [sideId, store]);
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

  const agentControl = useMemo<SideChatAgentControl>(() => ({
    choices,
    currentHandle: currentMember,
    switching,
    disabled: switching || busy || session?.archived_at != null,
    onSwitch: switchMember,
  }), [choices, currentMember, switching, busy, session?.archived_at, switchMember]);

  return (
    <section aria-label="Side chat" className="flex min-h-0 min-w-0 flex-1 flex-col bg-panel">
      <SideChatAgentContext.Provider value={agentControl}>
        <ChatStoreContext.Provider value={store}>
          <ChatPane />
        </ChatStoreContext.Provider>
      </SideChatAgentContext.Provider>
    </section>
  );
}

export function SideChatsMenu({ parent, open, onOpenChange, triggerClassName = "", hideTrigger = false }: {
  parent: Session;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  triggerClassName?: string;
  hideTrigger?: boolean;
}) {
  return (
    <SideChatsMenuForParent
      key={parent.id}
      parent={parent}
      open={open}
      onOpenChange={onOpenChange}
      triggerClassName={triggerClassName}
      hideTrigger={hideTrigger}
    />
  );
}

function SideChatsMenuForParent({
  parent,
  open: controlledOpen,
  onOpenChange,
  triggerClassName = "",
  hideTrigger = false,
}: {
  parent: Session;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  triggerClassName?: string;
  hideTrigger?: boolean;
}) {
  const [internalOpen, setInternalOpen] = useState(false);
  const open = controlledOpen ?? internalOpen;
  const setOpen = useCallback((next: boolean | ((prev: boolean) => boolean)) => {
    const resolved = typeof next === "function" ? next(open) : next;
    if (controlledOpen === undefined) setInternalOpen(resolved);
    onOpenChange?.(resolved);
  }, [controlledOpen, onOpenChange, open]);
  const [sessions, setItems] = useState<Session[]>([]);
  const updates = useAppStore(state => state.sideChatUpdates);
  const items = sessions.map(session => {
    const update = updates[session.id];
    return update && update.updated_at >= session.updated_at ? { ...session, ...update } : session;
  });
  const loaded = useRef(false);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [chosenMember, setChosenMember] = useState("");
  const menu = useRef<HTMLDivElement>(null);
  const members = useAppStore((state) => state.members);
  const openTab = useAppStore((state) => state.openSideChatTab);
  const closeTab = useAppStore((state) => state.closeTab);

  useEffect(() => {
    // Load the desktop counter once and refresh the list whenever it opens.
    if (!open && (hideTrigger || loaded.current)) return;
    let current = true;
    if (open) setLoading(true);
    void api.listSideChats(parent.id).then(({ sessions }) => {
      if (!current) return;
      loaded.current = true;
      setItems(sessions);
    }).catch(error => {
      if (open && current) reportInAppError(error);
    }).finally(() => { if (open && current) setLoading(false); });
    return () => { current = false; };
  }, [open, parent.id, hideTrigger]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: PointerEvent) => {
      if (event.target instanceof Element && event.target.closest("[data-select-listbox]")) return;
      if (event.target instanceof Node && !menu.current?.contains(event.target)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) {
        setOpen(false);
        menu.current?.querySelector("button")?.focus();
      }
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [open, setOpen]);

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

  const agentOptions = useMemo(() => [
    { value: "", label: parent.orchestrator_member ? `Default · @${parent.orchestrator_member}` : "Default agent" },
    ...members.map((member) => ({ value: member.handle, label: `@${member.handle}` })),
  ], [members, parent.orchestrator_member]);

  if (hideTrigger && !open) return null;

  return (
    <div className="relative" ref={menu}>
      {!hideTrigger && (
        <Button variant="plain"
          type="button"
          aria-label="Side chats"
          tooltip="Side chats"
          aria-expanded={open}
          className={`inline-flex h-7 items-center gap-1.5 rounded-md px-2 text-xs transition-colors ${open ? "bg-hover text-ink" : "text-ink-soft hover:bg-hover hover:text-ink"} ${triggerClassName}`}
          onClick={() => setOpen((value) => !value)}
        >
          <MessageCircle className="size-4" />
          {items.length > 0 && <span className="tabular-nums text-2xs text-ink-muted">{items.length}</span>}
        </Button>
      )}
      {open && (
        <div
          role="region"
          aria-label="Side chats"
          className="absolute right-0 top-full z-40 mt-1.5 w-64 rounded-menu border border-line-strong bg-panel p-2 shadow-xl"
        >
          <div className="mb-1.5 flex items-center justify-between px-1.5 pt-0.5 text-xs font-semibold uppercase tracking-wider text-ink-muted">
            <span>Side chats</span>
            {items.length > 0 && <span className="font-mono">{items.length}</span>}
          </div>
          {items.length > 0 && (
            <div className="mb-2 max-h-48 space-y-0.5 overflow-y-auto">
              {items.map((item) => (
                <div key={item.id} className="group flex items-center gap-1 rounded-md hover:bg-hover">
                  <button
                    type="button"
                    className="min-w-0 flex-1 truncate rounded-md px-2 py-1.5 text-left text-xs text-ink-soft hover:text-ink"
                    aria-description={item.orchestrator_member ? `@${item.orchestrator_member}` : undefined}
                    onClick={() => { openTab(parent.id, item.id, item.title); setOpen(false); }}
                  >
                    <span className="block truncate">{item.title}</span>
                    {item.orchestrator_member && item.title !== `Side chat with @${item.orchestrator_member}` &&
                      <span aria-hidden="true" className="block truncate text-2xs text-ink-muted">@{item.orchestrator_member}</span>}
                  </button>
                  {deleting === item.id ? (
                    <button
                      type="button"
                      disabled={loading}
                      className="rounded-md px-1.5 py-0.5 text-xs font-medium text-neg hover:bg-neg-soft"
                      onClick={() => void remove(item.id)}
                    >
                      Delete
                    </button>
                  ) : (
                    <button
                      type="button"
                      disabled={loading}
                      aria-label={`Delete ${item.title}`}
                      className="rounded-md p-1 text-ink-muted opacity-70 hover:text-neg hover:opacity-100"
                      onClick={() => setDeleting(item.id)}
                    >
                      <Trash2 className="h-3 w-3" />
                    </button>
                  )}
                </div>
              ))}
            </div>
          )}
          {loading && !items.length && <p className="px-2 py-2 text-xs text-ink-muted">Loading side chats…</p>}
          {!loading && !items.length && (
            <p className="mb-2 rounded-md border border-dashed border-line px-2.5 py-2 text-center text-xs text-ink-muted">
              No side chats yet.
            </p>
          )}
          {parent.archived_at == null && (
            <div className="space-y-2 border-t border-line pt-2">
              <Select
                size="sm"
                ariaLabel="New side chat agent"
                value={chosenMember}
                options={agentOptions}
                onChange={setChosenMember}
              />
              <button
                type="button"
                className="mh-btn-primary h-7 w-full"
                disabled={loading}
                onClick={() => void create()}
              >
                <Plus className="h-3.5 w-3.5" />
                <span>New side chat</span>
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
