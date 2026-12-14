import { groupTabs } from "../../store/tabGroups";
import { Button } from "../common/Button";
import { useEffect, useMemo, useRef, useState } from "react";
import { Search, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { api, type MessageSearchResult } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { Session } from "../../types/api";
import { useMessageSearch } from "../chat/ChatSearch";
import { ModalDialog } from "./ModalDialog";

type Command = { id: string; label: string; detail?: string; kbd?: string; run: () => void | Promise<void> };

function fuzzyMatch(label: string, query: string) {
  let offset = 0;
  for (const character of query.toLowerCase()) {
    const found = label.toLowerCase().indexOf(character, offset);
    if (found < 0) return false;
    offset = found + 1;
  }
  return true;
}

async function openChat(projectId: string | null, sessionId: string) {
  const state = useAppStore.getState();
  if (state.activeProjectId !== projectId) await state.selectProject(projectId, sessionId);
  else await state.openSessionTab(sessionId);
}

function openMessage(result: MessageSearchResult) {
  return useAppStore.getState().openReferencedChat(
    result.project_id,
    result.side_chat_parent_id ?? result.session_id,
    result.side_chat_parent_id ? { id: result.session_id, title: result.session_title } : undefined,
    { sessionId: result.session_id, messageId: result.message_id, seq: result.seq },
  );
}

export function CommandPalette({ onClose, onOpenShortcuts }: { onClose: () => void; onOpenShortcuts?: () => void }) {
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState(0);
  const [allSessions, setAllSessions] = useState<Session[]>([]);
  const inputRef = useRef<HTMLInputElement>(null);
  const tabs = useAppStore(useShallow(groupTabs));
  const { projects, sessions } = useAppStore(useShallow((state) => ({
    projects: state.projects, sessions: state.sessions,
  })));
  const { results, failed } = useMessageSearch(query);

  useEffect(() => {
    let current = true;
    for (const load of [api.listStandaloneSessions(true), ...projects.map(({ id }) => api.listSessions(id, true))]) {
      void load.then(({ sessions }) => { if (current) setAllSessions((previous) => [...previous, ...sessions]); })
        .catch(() => undefined);
    }
    return () => { current = false; };
  }, [projects]);

  const commands = useMemo<Command[]>(() => {
    const state = useAppStore.getState();
    const sessionById = new Map([...allSessions, ...sessions].filter((session) => !session.side_chat_parent_id)
      .map((session) => [session.id, session]));
    const actions: Command[] = [
      { id: "new", label: "New chat", run: state.startSessionDraft },
      { id: "import", label: "Import native harness session…", run: () => state.setImportModalOpen(true) },
      { id: "open", label: "Open project", run: state.openProjectWithNativeOrModal },
      { id: "memory", label: "Project memory", run: () => state.openMemorySettings() },
      ...(onOpenShortcuts ? [{ id: "shortcuts", label: "Keyboard shortcuts", kbd: "?", run: onOpenShortcuts }] : []),
      ...(["harnesses", "appearance", "about"] as const).map((section) => ({
        id: `settings:${section}`, label: `Settings · ${section}`,
        run: () => { state.setSettingsSection(section); state.setSettingsOpen(true); },
      })),
    ];
    const candidates: Command[] = [
      ...actions,
      ...tabs.map((tab) => ({ id: tab.id, label: tab.title, detail: "Open tab", run: () => state.activateTab(tab.id) })),
      ...projects.map((project) => ({ id: project.id, label: project.name, detail: "Project", run: () => state.selectProject(project.id) })),
      ...Array.from(sessionById.values(), (session) => ({
        id: session.id, label: session.title, detail: session.archived_at ? "Archived chat" : "Chat",
        run: () => openChat(session.project_id, session.id),
      })),
    ];
    return [
      ...candidates.filter((command) => fuzzyMatch(command.label, query.trim())).slice(0, query ? 10 : 16),
      ...results.slice(0, 12).map(({ message_id, session_title, snippet, ...result }) => ({
        id: message_id, label: snippet, detail: session_title,
        run: () => openMessage({ ...result, message_id, session_title, snippet }),
      })),
    ];
  }, [allSessions, onOpenShortcuts, projects, query, results, sessions, tabs]);

  const execute = (command?: Command) => {
    if (!command) return;
    onClose();
    void Promise.resolve().then(command.run).catch(reportInAppError);
  };

  return (
    <ModalDialog label="Command palette" className="max-w-xl overflow-hidden border border-line-strong bg-panel shadow-2xl" onClose={onClose}>
      <div className="relative flex items-center border-b border-line bg-panel px-3">
        <Search aria-hidden="true" className="h-4 w-4 shrink-0 text-ink-muted" />
        <input
          ref={inputRef}
          autoFocus
          type="search"
          aria-label="Search workspace"
          placeholder="Search chats, messages, and actions…"
          maxLength={128}
          value={query}
          onChange={(event) => { setSelected(0); setQuery(event.currentTarget.value); }}
          className="min-w-0 flex-1 bg-transparent px-2.5 py-2.5 text-sm text-ink placeholder:text-ink-muted outline-none"
          onKeyDown={(event) => {
            if (event.key === "Enter") { event.preventDefault(); execute(commands[selected]); }
            else if (commands.length && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
              event.preventDefault();
              setSelected((index) => (index + (event.key === "ArrowDown" ? 1 : commands.length - 1)) % commands.length);
            }
          }}
        />
        {query && (
          <Button variant="plain"
            type="button"
            aria-label="Clear search"
            onClick={() => { setSelected(0); setQuery(""); inputRef.current?.focus(); }}
            className="rounded-md p-1 text-ink-muted hover:bg-hover hover:text-ink"
          >
            <X className="h-3.5 w-3.5" />
          </Button>
        )}
      </div>
      <ul className="max-h-[55vh] space-y-0.5 overflow-y-auto p-1.5">
        {commands.map((command, index) => (
          <li key={command.id}>
            <Button variant="plain"
              type="button"
              className={`flex w-full items-center justify-between gap-3 rounded-md px-2.5 py-2 text-left text-xs transition-colors ${
                index === selected ? "bg-brand-soft text-ink" : "text-ink-soft hover:bg-hover hover:text-ink"
              }`}
              onClick={() => execute(command)}
            >
              <span className="min-w-0 truncate">{command.label}</span>
              {command.kbd ? (
                <kbd className="mh-kbd shrink-0">{command.kbd}</kbd>
              ) : (
                command.detail && <span className="shrink-0 text-xs text-ink-muted">{command.detail}</span>
              )}
            </Button>
          </li>
        ))}
        {commands.length === 0 && (
          <li className="px-3 py-6 text-center text-xs text-ink-muted">
            {failed ? "Message search is unavailable." : "No matching commands or messages."}
          </li>
        )}
      </ul>
    </ModalDialog>
  );
}
