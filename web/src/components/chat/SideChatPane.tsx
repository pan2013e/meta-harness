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
          aria-expanded={open}
          tooltip="Side chats"
          className={`inline-flex h-7 items-center gap-1.5 rounded-md px-2 text-xs transition-colors ${open ? "bg-hover text-ink" : "text-ink-soft hover:bg-hover hover:text-ink"} ${triggerClassName}`}
          onClick={() => setOpen((value) => !value)}
        >
          <MessageCircle className="h-3.5 w-3.5" />
          <span className="hidden lg:inline">Side chats</span>
          {items.length > 0 && <span className="rounded-sm bg-elevated px-1 font-mono text-2xs text-ink-muted">{items.length}</span>}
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
                    onClick={() => { openTab(parent.id, item.id, item.title); setOpen(false); }}
                  >
                    {item.title}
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
