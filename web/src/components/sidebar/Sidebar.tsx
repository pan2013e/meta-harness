import { TriangleAlert } from "lucide-react";
import { openSessionVersions } from "../../sessionVersionActions";
import { Bookmark, History } from "lucide-react";
import { Badge } from "../common/Badge";
import { confirm } from "../common/confirm";
import { LongPressArea } from "../common/LongPressArea";
import { Button } from "../common/Button";
import { SessionActivityBadge } from "../common/SessionActivityBadge";
import { saveGeneratedFile } from "../common/FileDownload";
import { SearchInput } from "../common/FormControls";
import { useShallow } from "zustand/react/shallow";
import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import {
  Archive,
  ArchiveRestore,
  Check,
  ChevronRight,

  ChevronsUpDown,
  FileInput,
  Copy,
  Download,
  FolderGit2,
  FolderOpen,
  GitBranch,
  GitFork,
  Loader2,
  MessageSquare,
  MessageSquarePlus,
  MoreHorizontal,
  PanelLeftClose,
  Pencil,
  Pin,
  PinOff,
  X,
  Sparkles,
  TerminalSquare,
  Trash2,
} from "lucide-react";
import { WorkspaceMenu } from "./WorkspaceMenu";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import { copyPlainText } from "../../desktop";
import { notifyInApp, reportInAppError } from "../../inAppNotifications";
import { useProjectPush } from "../../projectPush";
import type { Session } from "../../types/api";
import { ContextMenu, contextMenuLocation, type MenuLocation } from "../common/ContextMenu";

const FileTreePane = lazy(() => import("./FileTreePane").then(({ FileTreePane }) => ({ default: FileTreePane })));

function SshBadge() {
  return <span className="shrink-0 rounded-sm bg-brand-soft px-1.5 py-0.5 font-mono text-2xs text-brand-ink">SSH</span>;
}

export function Sidebar({ drawer = false, onClose, onNavigate, onOpenInterruptedGit }: {
  drawer?: boolean; onClose?: () => void; onNavigate?: () => void;
  onOpenInterruptedGit?: (target: { id: string; archived: boolean }) => void;
} = {}) {
  const [sidebarTab, setSidebarTab] = useState<"chats" | "files">("chats");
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
    if (!drawer || contextMenu) return;
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (projDropdownOpen) setProjDropdownOpen(false);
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
  const visibleSessions = sessions.filter((s) => !deletingSessionIds.includes(s.id) &&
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
      <div className="workspace-header justify-between gap-2 px-4">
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

      {/* Project Switcher */}
      <div className="shrink-0 space-y-2 border-b border-line p-3">
        <div className="flex items-center justify-between">
          <span className="text-xs font-semibold text-ink-muted">
            Project
          </span>
          <div className="flex items-center gap-1">
            {window.metaHarnessDesktop?.selectProjectFolder && (
              <>
                <Button variant="plain" type="button" aria-label="Clone repository" tooltip="Clone repository" disabled={pickingFolder}
                  onClick={() => setFolderModalOpen(true, "clone")}
                  className="inline-flex h-7 w-7 items-center justify-center rounded-md text-ink-muted transition-colors hover:bg-hover hover:text-ink disabled:opacity-40">
                  <GitFork aria-hidden="true" className="h-3.5 w-3.5" />
                </Button>
                <Button variant="plain" type="button" aria-label="Open SSH repository (Beta)" tooltip="Open SSH repository (Beta)" disabled={pickingFolder}
                  onClick={() => setFolderModalOpen(true, "ssh")}
                  className="inline-flex h-7 w-7 items-center justify-center rounded-md text-ink-muted transition-colors hover:bg-hover hover:text-ink disabled:opacity-40">
                  <TerminalSquare aria-hidden="true" className="h-3.5 w-3.5" />
                </Button>
              </>
            )}
            <Button size="sm" icon={FolderOpen} className="pointer-coarse:min-h-11" loading={pickingFolder} onClick={() => void openProjectWithNativeOrModal()}>
              Open
            </Button>
          </div>
        </div>

        <div className="relative">
          <Button variant="plain"
            type="button"
            aria-label={activeProject?.kind === "ssh" ? `${activeProject.name} SSH` : undefined}
            onClick={() => setProjDropdownOpen((o) => !o)}
            className="flex h-8 w-full items-center justify-between gap-2 rounded-md border border-line bg-inset px-2.5 text-xs text-ink transition-colors hover:border-line-strong hover:bg-elevated"
          >
            <span className="flex items-center gap-2 min-w-0">
              {activeProject ? (
                <FolderGit2 className="w-3.5 h-3.5 text-brand-ink shrink-0" />
              ) : (
                <Sparkles className="w-3.5 h-3.5 text-brand-ink shrink-0" />
              )}
              <span className="truncate font-medium">
                {activeProject ? activeProject.name : "Quick Sessions"}
              </span>
              {activeProject?.kind === "ssh" && <SshBadge />}
            </span>
            <ChevronsUpDown className="w-3.5 h-3.5 text-ink-muted shrink-0" />
          </Button>

          {projDropdownOpen && (
            <>
              <div
                className="fixed inset-0 z-30"
                onClick={() => setProjDropdownOpen(false)}
              />
              <div className="absolute left-0 right-0 z-40 mt-1 max-h-60 space-y-0.5 overflow-y-auto rounded-menu border border-line-strong bg-panel p-1 shadow-xl">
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
        <div className="flex shrink-0 border-b border-line px-3">
          {([
            { id: "chats", label: "Chats" },
            { id: "files", label: "Files" },
          ] as const).map(({ id, label }) => (
            <Button variant="plain"
              type="button"
              key={id}
              aria-pressed={sidebarTab === id}
              className={`-mb-px flex-1 rounded-none border-b-2 px-2 py-2 text-xs font-medium transition-colors pointer-coarse:min-h-11 ${
                sidebarTab === id
                  ? "border-brand text-ink"
                  : "border-transparent text-ink-muted hover:text-ink-soft"
              }`}
              onClick={() => setSidebarTab(id)}
            >
              {label}
            </Button>
          ))}
        </div>
      )}
      {sidebarTab === "files" && fileTarget
        ? <Suspense fallback={<p role="status" className="p-3 text-xs text-ink-muted">Loading files…</p>}>
          <FileTreePane key={`${fileTarget.kind}:${fileTarget.id}`} target={fileTarget} onNavigate={onNavigate}
            filterRef={filterInput}
            projectId={activeProject?.is_git_repo ? activeProject.id : undefined}
            writable={fileTarget.kind === "session" && !fileSession?.side_chat_parent_id && activeProject?.kind !== "ssh"}
            pull={activeProject?.is_git_repo && activeProject.kind !== "ssh"
              ? { pending: pullingProject, run: () => pullProject(activeProject.id) } : undefined}
            push={activeProject?.is_git_repo
              ? { pending: pushingProject, run: () => pushProject(activeProject.id) } : undefined} />
        </Suspense>
        : <div className="contents">
      {/* Sessions List */}
      <div className="p-3 flex-1 overflow-y-auto space-y-2">
        <div className="flex items-center gap-1.5 flex-wrap">
          <SearchInput
            size="sm"
            inputRef={filterInput}
            ariaLabel="Filter sessions"
            placeholder="Filter chats"
            value={sessionFilter}
            onChange={setSessionFilter}
            className="flex-1 min-w-40"
          />
          <div className="ml-auto flex shrink-0 items-center gap-1">
            <Button size="sm" icon={MessageSquarePlus} className="pointer-coarse:min-h-11"
              onClick={() => { startSessionDraft(); onNavigate?.(); }}>New chat</Button>
            <Button size="sm" icon={FileInput} className="pointer-coarse:min-h-11"
              aria-label="Import harness session" onClick={() => {
                useAppStore.getState().setImportModalOpen(true);
                onNavigate?.();
              }}>Import</Button>
          </div>
        </div>
        <div className="space-y-0.5">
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
                className={`group relative flex cursor-pointer items-center justify-between gap-1.5 rounded-md px-2.5 py-1.5 text-xs transition-colors ${
                  active
                    ? "bg-brand-soft/80 font-medium text-ink before:absolute before:left-0 before:top-1.5 before:bottom-1.5 before:w-[2px] before:rounded-full before:bg-brand"
                    : "text-ink-soft hover:bg-hover hover:text-ink"
                }`}
              >
                {isEditing ? <div className="min-w-0 flex-1">{sessionTitle(s)}</div> :
                <Button variant="plain" type="button" aria-current={active ? "page" : undefined} aria-busy={loadingSessionId === s.id || undefined}
                  className="flex items-center gap-2 min-w-0 flex-1 text-left">
                  {loadingSessionId === s.id ? <Loader2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-brand-ink motion-safe:animate-spin" /> : <MessageSquare
                    className={`w-3.5 h-3.5 shrink-0 ${
                      active ? "text-brand-ink" : "text-ink-muted"
                    }`}
                  />}
                  {sessionTitle(s)}
                </Button>}
                <SessionActivityBadge sessionId={s.id} />

                {!isEditing && (
                  <Button variant="plain"
                    type="button"
                    aria-label={`Session options for ${s.title}`}
                    tooltip="Rename, archive, or delete"
                    onClick={(e) => {
                      e.stopPropagation();
                      const rect = e.currentTarget.getBoundingClientRect();
                      setContextMenu({
                        sessionId: s.id,
                        location: { x: rect.right, y: rect.bottom + 4, anchor: e.currentTarget },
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
          {activeSessions.length === 0 && (
            <p className="text-xs text-ink-muted px-1 py-2">
              Send a message or click New to start a session.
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
                        setContextMenu({
                          sessionId: s.id,
                          location: { x: rect.right, y: rect.bottom + 4, anchor: e.currentTarget },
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
      <WorkspaceMenu onNavigate={onNavigate} />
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
              label: "Fork chat (uses current files)",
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
