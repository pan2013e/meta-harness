import { useEffect, useMemo, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { api, type MessageSearchResult } from "../../api/client";
import { reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { Session } from "../../types/api";
import { useMessageSearch } from "../chat/ChatSearch";
import { ModalDialog } from "./ModalDialog";

type Command = { id: string; label: string; detail?: string; run: () => void | Promise<void> };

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

export function CommandPalette({ onClose }: { onClose: () => void }) {
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState(0);
  const [allSessions, setAllSessions] = useState<Session[]>([]);
  const { projects, tabs, sessions } = useAppStore(useShallow((state) => ({
    projects: state.projects, tabs: state.workspaceTabs, sessions: state.sessions,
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

  const commands = useMemo(() => {
    const state = useAppStore.getState();
    const sessionById = new Map([...allSessions, ...sessions].filter((session) => !session.side_chat_parent_id)
      .map((session) => [session.id, session]));
    const actions: Command[] = [
      { id: "new", label: "New chat", run: state.startSessionDraft },
      { id: "open", label: "Open project", run: state.openProjectWithNativeOrModal },
      { id: "memory", label: "Project Memory", run: () => state.setMemoryModalOpen(true) },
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
  }, [allSessions, projects, query, results, sessions, tabs]);

  const execute = (command?: Command) => {
    if (!command) return;
    onClose();
    void Promise.resolve().then(command.run).catch(reportInAppError);
  };

  return (
    <ModalDialog label="Command palette" className="max-w-xl overflow-hidden rounded-xl border border-line bg-panel shadow-xl" onClose={onClose}>
      <input autoFocus type="search" aria-label="Search workspace" placeholder="Search chats, messages, and actions"
        maxLength={128} value={query} onChange={(event) => { setSelected(0); setQuery(event.currentTarget.value); }}
        className="w-full border-b border-line bg-panel px-4 py-3 text-sm outline-none"
        onKeyDown={(event) => {
          if (event.key === "Enter") { event.preventDefault(); execute(commands[selected]); }
          else if (commands.length && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
            event.preventDefault();
            setSelected((index) => (index + (event.key === "ArrowDown" ? 1 : commands.length - 1)) % commands.length);
          }
        }} />
      <ul className="max-h-[55vh] overflow-y-auto p-2">
        {commands.map((command, index) => <li key={command.id}>
          <button type="button" className={`flex w-full items-start justify-between gap-2 rounded-md px-3 py-2 text-left text-xs ${index === selected ? "bg-brand-soft" : "hover:bg-hover"}`}
            onClick={() => execute(command)}><span>{command.label}</span>
            {command.detail && <span className="shrink-0 text-ink-muted">{command.detail}</span>}</button>
        </li>)}
        {commands.length === 0 && <li className="p-3 text-xs text-ink-muted">{failed ? "Message search is unavailable." : "No results."}</li>}
      </ul>
    </ModalDialog>
  );
}
