import { TriangleAlert } from "lucide-react";
import { openSessionVersions } from "../../sessionVersionActions";
import { Bookmark, History } from "lucide-react";
import { Badge } from "../common/Badge";
import { confirm } from "../common/confirm";
import { LongPressArea } from "../common/LongPressArea";
import { IconButton } from "../common/IconButton";
import { Button } from "../common/Button";
import { SessionActivityBadge } from "../common/SessionActivityBadge";
import { saveGeneratedFile } from "../common/FileDownload";
import { SearchInput } from "../common/FormControls";
import { useShallow } from "zustand/react/shallow";
import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import {
  AlarmClock,
  Archive,
  ArchiveRestore,
  Check,
  ChevronRight,
  ChevronDown,
  FileInput,
  Copy,
  Download,
  FolderOpen,
  GitBranch,
  GitFork,
  Loader2,
  SquarePen,
  MoreHorizontal,
  PanelLeftClose,
  Pencil,
  Pin,
  PinOff,
  X,
  TerminalSquare,
  Trash2,
} from "lucide-react";
import { attentionReason, clearAttention, openAttentionChat } from "./AttentionSync";
import { WorkspaceMenu } from "./WorkspaceMenu";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { copyPlainText } from "../../desktop";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useProjectPush } from "../../projectPush";
import type { Session } from "../../types/api";
import { ContextMenu, contextMenuLocation, type MenuLocation } from "../common/ContextMenu";

const SourceControlPane = lazy(() => import("./SourceControlPane"));
const FileTreePane = lazy(() => import("./FileTreePane").then(({ FileTreePane }) => ({ default: FileTreePane })));

function SshBadge() {
  return <span className="shrink-0 rounded-sm bg-brand-soft px-1.5 py-0.5 font-mono text-2xs text-brand-ink">SSH</span>;
}

export function Sidebar({ drawer = false, onClose, onNavigate, onOpenInterruptedGit }: {
  drawer?: boolean; onClose?: () => void; onNavigate?: () => void;
  onOpenInterruptedGit?: (target: { id: string; archived: boolean }) => void;
} = {}) {
  const [sidebarTab, setSidebarTab] = useState<"chats" | "files" | "git">("chats");
  const changedCount = useAppStore(state => state.sessionDiffSummary?.diff_stat.files_changed ?? 0);
  const fileSession = useAppStore((state) => state.activeSession);
  const sessionBaseBehind = useAppStore((state) => state.sessionBaseBehind);
  const [sessionFilter, setSessionFilter] = useState("");
  const {
    projects,
    activeProjectId,
    sessions,
    selectedSessionId,
    loadingSessionId,
    sidebarCollapsed,
    toggleSidebar,
    openProjectWithNativeOrModal,
    setFolderModalOpen,
    pickingFolder,
    deletingSessionIds,
    selectProject,
    gitInitActiveProject,
    selectSession,
    startSessionDraft,
    renameSession,
    setSessionPinned,
    forkSession,
    archiveSession,
    deleteSessionById,
    forgetRecentProject,
    setError,
  } = useAppStore(useShallow((state) => ({
    projects: state.projects,
    activeProjectId: state.activeProjectId,
    sessions: state.sessions,
    selectedSessionId: state.sessionLoading?.sessionId ?? state.activeSession?.id,
    loadingSessionId: state.sessionLoading?.sessionId,
    sidebarCollapsed: state.sidebarCollapsed,
    toggleSidebar: state.toggleSidebar,
    openProjectWithNativeOrModal: state.openProjectWithNativeOrModal,
    setFolderModalOpen: state.setFolderModalOpen,
    pickingFolder: state.pickingFolder,
    deletingSessionIds: state.deletingSessionIds,
    selectProject: state.selectProject,
    gitInitActiveProject: state.gitInitActiveProject,
    selectSession: state.openSessionTab,
    startSessionDraft: state.startSessionDraft,
    renameSession: state.renameSession,
    setSessionPinned: state.setSessionPinned,
    forkSession: state.forkSession,
    archiveSession: state.archiveSession,
    deleteSessionById: state.deleteSessionById,
    forgetRecentProject: state.forgetRecentProject,
    setError: state.setError,
  })));

  const [projDropdownOpen, setProjDropdownOpen] = useState(false);
  const projectTrigger = useRef<HTMLButtonElement>(null);
  const [pendingPulls, setPendingPulls] = useState<ReadonlySet<string>>(() => new Set());
  const pullingProject = activeProjectId != null && pendingPulls.has(activeProjectId);
  const pushingProject = useProjectPush(state => activeProjectId != null && state.pending.has(activeProjectId));
  const pushProject = useProjectPush(state => state.push);

  const [archivedOpen, setArchivedOpen] = useState(false);
  const [editingSessionId, setEditingSessionId] = useState<string | null>(null);
  const [editingTitle, setEditingTitle] = useState("");
  const collapseButton = useRef<HTMLButtonElement>(null);
  const filterInput = useRef<HTMLInputElement>(null);
  const [contextMenu, setContextMenu] = useState<{
    sessionId: string;
    location: MenuLocation;
  } | null>(null);
  const closeContextMenu = useCallback(() => setContextMenu(null), []);

  const pullProject = async (projectId: string) => {
    setPendingPulls((pending) => new Set(pending).add(projectId));
    try {
      const { message, pending_session_updates: updates = [] } = await api.gitPullProject(projectId);
      notifyInApp(message, "success");
      if (updates.length) {
        const { offerSessionBaseUpdates } = await import("./offerSessionBaseUpdates");
        await offerSessionBaseUpdates(updates);
      }
      return true;
    } catch (error) {
      reportInAppError(error);
      return false;
    } finally {
      setPendingPulls((pending) => {
        const next = new Set(pending);
        next.delete(projectId);
        return next;
      });
    }
  };

  useEffect(() => {
    if (drawer) collapseButton.current?.focus();
  }, [drawer]);

  useEffect(() => {
    if ((!drawer && !projDropdownOpen) || contextMenu) return;
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (projDropdownOpen) { setProjDropdownOpen(false); projectTrigger.current?.focus(); }
      else onClose?.();
    };
    window.addEventListener("keydown", onEscape);
    return () => window.removeEventListener("keydown", onEscape);
  }, [drawer, onClose, contextMenu, projDropdownOpen]);

  const confirmDelete = async ({ id, title, isolation_mode }: Session) => {
    const hasWorktrees = isolation_mode === "worktree_per_member";
    let interrupted = "";
    if (hasWorktrees) {
      try {
        const stages = await api.interruptedGit(id);
        if (stages.length) {
          const members = [...new Set(stages.flatMap(stage => stage.member ? [`@${stage.member}`] : []))];
          interrupted = members.length
            ? `Unsaved Git work from an interrupted turn (${members.join(", ")}) will be discarded.`
            : "Unsaved Git work from an interrupted turn will be discarded.";
        }
      } catch {
        interrupted = "Any unsaved Git work from interrupted turns will be discarded.";
      }
    }
    const approved = await confirm({
      title: "Delete session?",
      body: <div className="space-y-2">
        <p>This deletes “{title}”, its worktrees, and linked conversations in supported harnesses. Named versions in this session will be lost. Chats created from those versions are independent.</p>
        {hasWorktrees && <p className="text-xs text-ink-muted">Agent checkouts, build caches and ignored files are deleted. Uncommitted checkout edits are kept on a recovery branch.</p>}
        {interrupted && <p className="flex items-start gap-2 text-sm text-ink">
          <TriangleAlert aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-warn" />
          <span>{interrupted}</span>
        </p>}
      </div>,
      confirmLabel: "Delete session",
      tone: "danger",
    });
    if (!approved) return;
    try {
      await deleteSessionById(id);
      notifyInApp(`Deleted “${title}”.`, "success");
    } catch (error) {
      notifyInApp(`Could not delete “${title}”. ${error instanceof Error ? error.message : String(error)}`, "error");
    }
  };

  const attention = useAppStore(state => state.attentionChats);
  const connected = useAppStore(state => state.wsStatus === "connected");
  const [filterAttention, setFilterAttention] = useState(false);
  useEffect(() => { if (!attention.length) setFilterAttention(false); }, [attention.length]);

  if (!drawer && sidebarCollapsed) {
    return null;
  }

  const recentProjects = projects.filter(p => p.in_recents !== false);
  const activeProject = projects.find((p) => p.id === activeProjectId) ?? null;
  const fileTarget = fileSession && fileSession.archived_at == null
    ? { kind: "session" as const, id: fileSession.id }
    : activeProject && activeProject.kind !== "ssh"
      ? { kind: "project" as const, id: activeProject.id }
      : null;
  const filteredAttention = attention.filter(chat =>
    chat.title.toLowerCase().includes(sessionFilter.trim().toLowerCase()));
  const visibleSessions = sessions.filter((s) => !filterAttention && !deletingSessionIds.includes(s.id) &&
    s.title.toLowerCase().includes(sessionFilter.trim().toLowerCase()));
  const activeSessions = visibleSessions.filter((s) => s.archived_at == null);
  const archivedSessions = visibleSessions.filter((s) => s.archived_at != null);
  const contextTarget = contextMenu
    ? sessions.find((s) => s.id === contextMenu.sessionId) ?? null
    : null;

  const startRename = (id: string, currentTitle: string) => {
    setContextMenu(null);
    setEditingSessionId(id);
    setEditingTitle(currentTitle);
  };

  const commitRename = async () => {
    const id = editingSessionId;
    const next = editingTitle.trim();
    if (!id || !next) {
      setEditingSessionId(null);
      return;
    }
    try {
      await renameSession(id, next);
      setEditingSessionId(null);
    } catch (error) {
      setError(error instanceof Error ? error.message : String(error));
    }
  };

  const runSessionAction = (operation: Promise<void>) => {
    void operation.catch((error: unknown) => setError(error instanceof Error ? error.message : String(error)));
  };
  const sessionTitle = (session: Session) => editingSessionId === session.id ? (
    <input
      type="text"
      aria-label="Session title"
      autoFocus
      value={editingTitle}
      onClick={(event) => event.stopPropagation()}
      onChange={(event) => setEditingTitle(event.target.value)}
      onBlur={() => void commitRename()}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          event.preventDefault();
          void commitRename();
        } else if (event.key === "Escape") {
          event.preventDefault();
          setEditingSessionId(null);
        }
      }}
      className="h-6 w-full rounded-md border border-brand bg-inset px-1.5 text-xs text-ink focus:outline-none"
    />
  ) : <>
    <span className="truncate">{session.title}</span>
    {!!sessionBaseBehind[session.id] && !session.archived_at &&
      <span aria-hidden="true"><Badge>↓{sessionBaseBehind[session.id]}</Badge></span>}
    {session.pinned && <Pin className="h-3 w-3 shrink-0 text-brand-ink" aria-label="Pinned" />}
  </>;

  return (
    <aside aria-label="Workspace navigation" onKeyDown={(event) => {
      if ((!event.ctrlKey && !event.metaKey) || event.altKey || event.shiftKey ||
          event.key.toLowerCase() !== "f" || !filterInput.current) return;
      event.preventDefault();
      filterInput.current.focus();
      filterInput.current.select();
    }} className={`workspace-sidebar flex h-full w-[264px] shrink-0 select-none flex-col border-r border-line bg-panel ${drawer ? "workspace-drawer absolute inset-y-0 left-0 z-40 max-w-[calc(100%-2.5rem)] shadow-xl" : ""}`}>
      {/* Brand Header */}
      <div className="workspace-header justify-between gap-2 border-b-0 px-4">
        <div className="flex items-center gap-2.5 min-w-0">
          <img src="/meta-harness.svg" alt="" className="h-7 w-7 shrink-0" />
          <span className="workspace-brand truncate text-sm font-semibold tracking-tight text-ink">Meta-Harness</span>
        </div>
        <Button variant="plain"
          type="button"
          ref={collapseButton}
          tooltip={drawer ? "Close sidebar" : "Collapse sidebar (Ctrl+B)"}
          aria-label={drawer ? "Close sidebar" : "Collapse sidebar"}
          onClick={onClose ?? toggleSidebar}
          className="rounded-md p-1.5 text-ink-muted transition-colors hover:bg-hover hover:text-ink"
        >
          <PanelLeftClose className="w-3.5 h-3.5" />
        </Button>
      </div>

      <div className="shrink-0 space-y-2 px-3 pb-2">
        <div className="relative">
          <div className="flex items-center gap-1">
            <Button variant="plain" ref={projectTrigger} aria-expanded={projDropdownOpen}
              aria-label={activeProject?.kind === "ssh" ? `${activeProject.name} SSH` : undefined}
              onClick={() => setProjDropdownOpen(value => !value)}
              className="flex h-8 min-w-0 flex-1 items-center gap-2 px-2 text-sm font-medium text-ink hover:bg-hover aria-expanded:bg-hover pointer-coarse:min-h-11">
              <span className="truncate">{activeProject?.name ?? "Quick Sessions"}</span>
              {activeProject?.kind === "ssh" && <SshBadge />}
              <ChevronDown className="size-3.5 shrink-0 text-ink-muted" aria-hidden="true" />
            </Button>
            <IconButton icon={FolderOpen} label="Open project folder…" loading={pickingFolder}
              onClick={() => void openProjectWithNativeOrModal()} />
          </div>

          {projDropdownOpen && (
            <>
              <div
                className="fixed inset-0 z-30"
                onClick={() => setProjDropdownOpen(false)}
              />
              <div className="absolute left-0 right-0 z-40 mt-1 max-h-[60dvh] space-y-0.5 overflow-y-auto rounded-menu border border-line-strong bg-panel p-1 shadow-xl">
                <Button variant="ghost" icon={FolderOpen} className="w-full justify-start" disabled={pickingFolder}
                  onClick={() => { setProjDropdownOpen(false); void openProjectWithNativeOrModal(); }}>Open project folder…</Button>
                {window.metaHarnessDesktop?.selectProjectFolder && <>
                  <Button variant="ghost" icon={GitFork} className="w-full justify-start" disabled={pickingFolder}
                    onClick={() => { setProjDropdownOpen(false); setFolderModalOpen(true, "clone"); }}>Clone repository</Button>
                  <Button variant="ghost" icon={TerminalSquare} className="w-full justify-start" disabled={pickingFolder}
                    onClick={() => { setProjDropdownOpen(false); setFolderModalOpen(true, "ssh"); }}>Open SSH repository (Beta)</Button>
                </>}
                <div className="my-1 border-t border-line" />
                <Button variant="plain"
                  type="button"
                  onClick={() => {
                    setProjDropdownOpen(false);
                    void selectProject(null);
                    onNavigate?.();
                  }}
                  className={`flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left text-xs transition-colors ${
                    activeProjectId === null
                      ? "bg-brand-soft text-ink"
                      : "hover:bg-hover text-ink-soft"
                  }`}
                >
                  <div className="min-w-0">
                    <div className="font-medium truncate text-ink">Quick Sessions</div>
                  </div>
                  {activeProjectId === null && (
                    <Check className="w-3.5 h-3.5 text-brand-ink shrink-0" />
                  )}
                </Button>

                {recentProjects.length > 0 && <div className="border-t border-line my-1" />}

                {recentProjects.map((p) => {
                  const selected = p.id === activeProjectId;
                  return (
                    <div key={p.id} className="flex items-center rounded-md hover:bg-hover">
                    <Button variant="plain"
                      type="button"
                      onClick={() => {
                        setProjDropdownOpen(false);
                        void selectProject(p.id);
                        onNavigate?.();
                      }}
                      className={`flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left text-xs transition-colors ${
                        selected ? "bg-brand-soft text-ink" : "hover:bg-hover text-ink-soft"
                      }`}
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 font-medium text-ink">
                          <span className="truncate">{p.name}</span>
                          {p.kind === "ssh" && <SshBadge />}
                        </div>
                        <div className="text-2xs font-mono text-ink-muted truncate">
                          {p.kind === "ssh" ? `${p.ssh_target}:${p.ssh_remote_path}` : p.root_path}
                        </div>
                      </div>
                      {selected && <Check className="w-3.5 h-3.5 text-brand-ink shrink-0" />}
                    </Button>
                    <Button variant="plain" type="button" aria-label={`Remove ${p.name} from recent projects`} tooltip="Remove from recent projects"
                      className="shrink-0 rounded-md p-1.5 text-ink-muted hover:bg-elevated hover:text-ink"
                      onClick={() => runSessionAction(forgetRecentProject(p.id))}><X size={14} /></Button>
                    </div>
                  );
                })}
              </div>
            </>
          )}
        </div>

        {activeProject && !activeProject.is_git_repo && (
          <div className="space-y-1.5 rounded-lg border border-warn/30 bg-warn-soft p-2.5 text-xs text-warn">
            <p>Not a Git repo — using shared-folder mode.</p>
            <Button variant="primary" size="sm" icon={GitBranch}
              onClick={() => runSessionAction(gitInitActiveProject())}>
              Initialize Git
            </Button>
          </div>
        )}
      </div>

      {fileTarget && (
        <div className="segment-group mx-3 mb-2 grid shrink-0 grid-cols-3">
          {([
            { id: "chats", label: "Chats" },
            { id: "files", label: "Files" },
            { id: "git", label: "Git" },
          ] as const).map(({ id, label }) => (
            <Button variant="plain"
              type="button"
              key={id}
              aria-pressed={sidebarTab === id}
              className="segment-option min-w-0 px-1 transition-colors"
              onClick={() => setSidebarTab(id)}
            >
              {label}{id === "git" && changedCount > 0 && <span aria-hidden="true" className="ml-1 tabular-nums text-2xs text-ink-muted">{changedCount}</span>}
            </Button>
          ))}
        </div>
      )}
      {sidebarTab === "files" && fileTarget
        ? <Suspense fallback={<p role="status" className="p-3 text-xs text-ink-muted">Loading files…</p>}>
          <FileTreePane key={`${fileTarget.kind}:${fileTarget.id}`} target={fileTarget} onNavigate={onNavigate}
            filterRef={filterInput}
            writable={fileTarget.kind === "session" && !fileSession?.side_chat_parent_id && activeProject?.kind !== "ssh"} />
        </Suspense>
        : sidebarTab === "git" && fileTarget ? <Suspense fallback={<p role="status" className="p-3 text-xs text-ink-muted">Loading changes…</p>}>
          <SourceControlPane key={fileTarget.id} onNavigate={onNavigate}
            session={fileTarget.kind === "session" ? fileSession : null}
            projectId={activeProject?.is_git_repo ? activeProject.id : undefined}
            writable={fileTarget.kind === "session" && !fileSession?.side_chat_parent_id && activeProject?.kind !== "ssh"}
            pull={activeProject?.is_git_repo && activeProject.kind !== "ssh"
              ? { pending: pullingProject, run: () => pullProject(activeProject.id) } : undefined}
            push={activeProject?.is_git_repo
              ? { pending: pushingProject, run: () => pushProject(activeProject.id) } : undefined} />
        </Suspense>
        : <div className="contents">
      {/* Sessions List */}
      <div className="min-h-0 flex-1 space-y-2 overflow-y-auto px-3 pb-3">
        <div className="flex items-center gap-1">
          <Button variant="ghost" icon={SquarePen} className="min-w-0 flex-1 justify-start px-2 text-ink"
            onClick={() => { startSessionDraft(); onNavigate?.(); }}>New chat</Button>
          <IconButton icon={FileInput} label="Import harness session" onClick={() => {
            useAppStore.getState().setImportModalOpen(true);
            onNavigate?.();
          }} />
        </div>
        <SearchInput size="sm" inputRef={filterInput} ariaLabel="Filter sessions" placeholder="Filter chats"
          value={sessionFilter} onChange={setSessionFilter} inputClassName="border-0 pointer-coarse:min-h-11" />
        {attention.length > 0 && <Button variant="ghost" size="sm" aria-pressed={filterAttention}
          className="w-fit self-start rounded-md px-2.5" onClick={() => setFilterAttention(value => !value)}>
          <span aria-hidden="true" className="size-1.5 rounded-full bg-warn" />Attention · {attention.length}
        </Button>}
        <div className="space-y-0.5">
          {filterAttention && filteredAttention.map(chat => {
            const { label, clear } = attentionReason(chat);
            return <div key={chat.session_id} className="flex items-center">
            <Button variant="ghost" size="custom" disabled={!connected}
              className="min-w-0 flex-1 justify-start px-2 py-2 text-left text-xs"
              onClick={() => void openAttentionChat(chat, onNavigate)}>
              <span aria-hidden="true" className="size-2 shrink-0 rounded-full bg-warn" />
              <span className="min-w-0">
                <span className="block truncate text-ink">{chat.title}</span>
                <span className="block truncate text-ink-muted">{[label, chat.project_name, chat.parent?.[1]].filter(Boolean).join(" · ")}</span>
              </span>
            </Button>
            {clear && <IconButton size="sm" disabled={!connected}
              icon={clear === "snooze" ? AlarmClock : X} className="shrink-0 text-ink-muted"
              label={clear === "snooze" ? `Snooze ${chat.title} for 1 hour` : `Dismiss ${chat.title}`}
              onClick={() => void clearAttention(chat)} />}
            </div>;
          })}
          {activeSessions.map((s) => {
            const active = s.id === selectedSessionId;
            const isEditing = editingSessionId === s.id;
            return (
              <LongPressArea
                key={s.id}
                onHold={(location) => { if (!isEditing) setContextMenu({ sessionId: s.id, location }); }}
                onClick={() => {
                  if (!isEditing) {
                    void selectSession(s.id);
                    onNavigate?.();
                  }
                }}
                onDoubleClick={(e) => {
                  e.stopPropagation();
                  startRename(s.id, s.title);
                }}
                onContextMenu={(e) => {
                  e.preventDefault();
                  setContextMenu({ sessionId: s.id, location: contextMenuLocation(e, e.currentTarget) });
                }}
                className={`group relative flex min-h-8 cursor-pointer items-center justify-between gap-1.5 rounded-lg px-2.5 py-1 text-sm pointer-coarse:min-h-11 transition-colors ${
                  active
                    ? "bg-hover font-medium text-ink"
                    : "text-ink-soft hover:bg-hover hover:text-ink"
                }`}
              >
                {isEditing ? <div className="min-w-0 flex-1">{sessionTitle(s)}</div> :
                <Button variant="plain" type="button" aria-current={active ? "page" : undefined} aria-busy={loadingSessionId === s.id || undefined}
                  className="flex items-center gap-2 min-w-0 flex-1 text-left">
                  {sessionTitle(s)}
                </Button>}
                {loadingSessionId === s.id
                  ? <Loader2 aria-hidden="true" className="size-3.5 shrink-0 text-ink-soft motion-safe:animate-spin" />
                  : <SessionActivityBadge sessionId={s.id} />}

                {!isEditing && (
                  <Button variant="plain"
                    type="button"
                    aria-label={`Session options for ${s.title}`}
                    tooltip="Rename, archive, or delete"
                    onClick={(e) => {
                      e.stopPropagation();
                      const rect = e.currentTarget.getBoundingClientRect();
                      if (contextMenu?.location.anchor === e.currentTarget) return closeContextMenu();
                      setContextMenu({
                        sessionId: s.id,
                        location: { toggleOnAnchor: true, keyboard: e.detail === 0, x: rect.right, y: rect.bottom + 4, anchor: e.currentTarget },
                      });
                    }}
                    className="pointer-fine:opacity-0 group-hover:opacity-100 focus:opacity-100 grid size-6 shrink-0 place-items-center rounded-md text-ink-muted hover:bg-elevated hover:text-ink transition-opacity"
                  >
                    <MoreHorizontal className="w-3.5 h-3.5" />
                  </Button>
                )}
              </LongPressArea>
            );
          })}
          {(filterAttention ? !filteredAttention.length : !activeSessions.length) && (
            <p className="text-xs text-ink-muted px-1 py-2">
              {sessionFilter ? "No matching chats." : "Send a message or click New to start a session."}
            </p>
          )}
        </div>

        {deletingSessionIds.length > 0 && (
          <p role="status" className="px-3 py-1 text-xs text-ink-muted">
            Removing {deletingSessionIds.length === 1 ? "session" : `${deletingSessionIds.length} sessions`}…
          </p>
        )}
        {archivedSessions.length > 0 && (
          <div className="pt-2 border-t border-line/70 space-y-1">
            <Button variant="plain"
              type="button"
              onClick={() => setArchivedOpen((v) => !v)}
              aria-expanded={archivedOpen}
              className="w-full flex items-center gap-1.5 px-1 py-1 text-xs font-medium text-ink-muted hover:text-ink transition-colors"
            >
              <ChevronRight
                className={`w-3 h-3 transition-transform ${archivedOpen ? "rotate-90" : ""}`}
              />
              <span>Archived ({archivedSessions.length})</span>
            </Button>

            {archivedOpen && (
              <div className="space-y-1">
                {archivedSessions.map((s) => (
                  <div
                    key={s.id}
                    onContextMenu={(e) => {
                      e.preventDefault();
                      setContextMenu({ sessionId: s.id, location: contextMenuLocation(e, e.currentTarget) });
                    }}
                    className="group flex items-center justify-between gap-1.5 rounded-md px-2.5 py-1.5 text-xs text-ink-muted transition-colors hover:bg-hover hover:text-ink"
                  >
                    {editingSessionId === s.id ? <div className="min-w-0 flex-1">{sessionTitle(s)}</div> :
                    <Button variant="plain" type="button" aria-current={s.id === selectedSessionId ? "page" : undefined}
                      className="flex items-center gap-2 min-w-0 flex-1 text-left"
                      onClick={() => { void selectSession(s.id); onNavigate?.(); }}>
                      <Archive className="w-3 h-3 shrink-0 opacity-70" />
                      {sessionTitle(s)}
                    </Button>}
                    <Button variant="plain" type="button" aria-label={`Restore ${s.title}`} tooltip="Restore session"
                      onClick={() => runSessionAction(archiveSession(s.id, false))}
                      className="rounded-md p-1 text-ink-muted hover:bg-panel hover:text-brand-ink">
                      <ArchiveRestore className="h-3.5 w-3.5" />
                    </Button>
                    <Button variant="plain"
                      type="button"
                      aria-label={`Session options for ${s.title}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        const rect = e.currentTarget.getBoundingClientRect();
                        if (contextMenu?.location.anchor === e.currentTarget) return closeContextMenu();
                        setContextMenu({
                          sessionId: s.id,
                          location: { toggleOnAnchor: true, keyboard: e.detail === 0, x: rect.right, y: rect.bottom + 4, anchor: e.currentTarget },
                        });
                      }}
                      className="pointer-fine:opacity-0 group-hover:opacity-100 focus:opacity-100 grid size-6 shrink-0 place-items-center rounded-md text-ink-muted hover:bg-elevated hover:text-ink transition-opacity"
                    >
                      <MoreHorizontal className="w-3.5 h-3.5" />
                    </Button>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </div>

      </div>}
      <WorkspaceMenu />
      {contextMenu && contextTarget && (
        <ContextMenu
          location={contextMenu.location}
          label="Session actions"
          onClose={closeContextMenu}
          items={[
            { label: "Export JSON", icon: Download, action: () => runSessionAction(
              saveGeneratedFile("meta-harness-session.json", () => api.exportSession(contextTarget.id, "json"))) },
            { label: "Export Markdown", icon: Download, action: () => runSessionAction(
              saveGeneratedFile("meta-harness-session.md", () => api.exportSession(contextTarget.id, "markdown"))) },
            {
              label: "Copy session ID", icon: Copy,
              action: () => runSessionAction(copyPlainText(contextTarget.id).then(() => notifyInApp("Session ID copied.", "success"))),
            },
            ...(contextTarget.integration_branch ? [{
              label: "Saved versions", icon: Bookmark,
              action: () => {
                onNavigate?.();
                openSessionVersions(contextTarget.id);
              },
            }] : []),
            ...(contextTarget.isolation_mode === "worktree_per_member" && onOpenInterruptedGit ? [{
              label: "Interrupted Git work", icon: History,
              action: () => {
                onNavigate?.();
                onOpenInterruptedGit({ id: contextTarget.id, archived: contextTarget.archived_at != null });
              },
            }] : []),
            { label: "Rename", icon: Pencil, action: () => startRename(contextTarget.id, contextTarget.title) },
            ...(contextTarget.archived_at == null && contextTarget.project_id && contextTarget.isolation_mode === "worktree_per_member" ? [{
              label: "Fork chat with current files",
              icon: GitFork,
              action: () => runSessionAction(forkSession(contextTarget.id)),
            }] : []),
            ...(contextTarget.archived_at == null ? [{
              label: contextTarget.pinned ? "Unpin" : "Pin",
              icon: contextTarget.pinned ? PinOff : Pin,
              action: () => runSessionAction(setSessionPinned(contextTarget.id, !contextTarget.pinned)),
            }] : []),
            contextTarget.archived_at != null
              ? { label: "Restore", icon: ArchiveRestore, action: () => runSessionAction(archiveSession(contextTarget.id, false)) }
              : { label: "Archive", icon: Archive, tone: "muted", action: () => runSessionAction(archiveSession(contextTarget.id, true)) },
            {
              label: "Delete", icon: Trash2, tone: "danger",
              action: () => { onNavigate?.(); void confirmDelete(contextTarget); },
            },
          ]}
        />
      )}
    </aside>
  );
}
