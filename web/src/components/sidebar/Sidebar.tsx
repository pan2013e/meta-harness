import { SessionActivityBadge } from "../common/SessionActivityBadge";
import { saveGeneratedFile } from "../common/FileDownload";
import { useShallow } from "zustand/react/shallow";
import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import {
  Archive,
  ArchiveRestore,
  Check,
  ChevronRight,
  ChevronsUpDown,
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
import type { Session } from "../../types/api";
import { ContextMenu, contextMenuLocation, type MenuLocation } from "../common/ContextMenu";

const FileTreePane = lazy(() => import("./FileTreePane").then(({ FileTreePane }) => ({ default: FileTreePane })));

function SshBadge() {
  return <span className="shrink-0 rounded bg-brand-soft px-1.5 py-0.5 font-mono text-[10px] text-brand-ink">SSH</span>;
}

export function Sidebar({ drawer = false, onClose, onNavigate }: {
  drawer?: boolean; onClose?: () => void; onNavigate?: () => void;
} = {}) {
  const [sidebarTab, setSidebarTab] = useState<"chats" | "files">("chats");
  const fileSession = useAppStore((state) => state.activeSession);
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
  const [archivedOpen, setArchivedOpen] = useState(false);
  const [editingSessionId, setEditingSessionId] = useState<string | null>(null);
  const [editingTitle, setEditingTitle] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<{ id: string; title: string } | null>(null);
  const deleteDialog = useRef<HTMLDialogElement>(null);
  const collapseButton = useRef<HTMLButtonElement>(null);
  const [contextMenu, setContextMenu] = useState<{
    sessionId: string;
    location: MenuLocation;
  } | null>(null);
  const closeContextMenu = useCallback(() => setContextMenu(null), []);

  const pullProject = async (projectId: string) => {
    setPendingPulls((pending) => new Set(pending).add(projectId));
    try {
      const { message } = await api.gitPullProject(projectId);
      notifyInApp(message, "success");
    } catch (error) {
      reportInAppError(error);
    } finally {
      setPendingPulls((pending) => {
        const next = new Set(pending);
        next.delete(projectId);
        return next;
      });
    }
  };

  useEffect(() => {
    if (deleteTarget && !deleteDialog.current?.open) deleteDialog.current?.showModal();
  }, [deleteTarget]);

  useEffect(() => {
    if (drawer) collapseButton.current?.focus();
  }, [drawer]);

  useEffect(() => {
    if (!drawer || contextMenu || deleteTarget) return;
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (projDropdownOpen) setProjDropdownOpen(false);
      else onClose?.();
    };
    window.addEventListener("keydown", onEscape);
    return () => window.removeEventListener("keydown", onEscape);
  }, [drawer, onClose, contextMenu, projDropdownOpen, deleteTarget]);

  const confirmDelete = () => {
    if (!deleteTarget) return;
    const { id, title } = deleteTarget;
    deleteDialog.current?.close();
    setDeleteTarget(null);
    void deleteSessionById(id).catch((error: unknown) => {
      setError(`Could not delete “${title}”. ${error instanceof Error ? error.message : String(error)}`);
    });
  };

  if (!drawer && sidebarCollapsed) {
    return null;
  }

  const recentProjects = projects.filter(p => p.in_recents !== false);
  const activeProject = projects.find((p) => p.id === activeProjectId) ?? null;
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
      className="w-full rounded bg-inset border border-brand px-1.5 py-0.5 text-xs text-ink focus:outline-none"
    />
  ) : <>
    <span className="truncate">{session.title}</span>
    {session.pinned && <Pin className="h-3 w-3 shrink-0 text-brand-ink" aria-label="Pinned" />}
  </>;

  return (
    <aside aria-label="Workspace navigation" className={`workspace-sidebar flex h-full w-[248px] shrink-0 select-none flex-col border-r border-line bg-panel ${drawer ? "absolute inset-y-0 left-0 z-40 max-w-[calc(100%-2.5rem)] shadow-xl" : ""}`}>
      {/* Brand Header */}
      <div className="workspace-header justify-between gap-2 px-4">
        <div className="flex items-center gap-2.5 min-w-0">
          <img src="/meta-harness.svg" alt="" className="h-7 w-7 shrink-0" />
          <h1 className="text-[13px] font-semibold tracking-tight text-ink truncate">
            Meta-Harness
          </h1>
        </div>
        <button
          type="button"
          ref={collapseButton}
          title={drawer ? "Close sidebar" : "Collapse sidebar (Ctrl+B)"}
          aria-label={drawer ? "Close sidebar" : "Collapse sidebar"}
          onClick={onClose ?? toggleSidebar}
          className="p-1.5 rounded-lg text-ink-muted hover:text-ink hover:bg-hover transition-colors"
        >
          <PanelLeftClose className="w-3.5 h-3.5" />
        </button>
      </div>

      {/* Project Switcher */}
      <div className="p-3 border-b border-line space-y-2 shrink-0">
        <div className="flex items-center justify-between">
          <span className="text-[10.5px] uppercase tracking-wider font-semibold text-ink-muted">
            Project
          </span>
          <div className="flex items-center gap-1">
            {activeProject?.is_git_repo && activeProject.kind !== "ssh" && (
              <button
                type="button"
                aria-label={pullingProject ? "Pulling…" : "Pull from upstream"}
                title="Pull from upstream"
                disabled={pullingProject}
                aria-busy={pullingProject || undefined}
                onClick={() => void pullProject(activeProject.id)}
                className="rounded-lg p-1.5 text-ink-muted hover:bg-hover hover:text-ink disabled:opacity-50"
              >
                {pullingProject
                  ? <Loader2 aria-hidden="true" className="h-3.5 w-3.5 motion-safe:animate-spin" />
                  : <Download aria-hidden="true" className="h-3.5 w-3.5" />}
              </button>
            )}
            {window.metaHarnessDesktop?.selectProjectFolder && (
              <button type="button" aria-label="Clone repository" title="Clone repository" disabled={pickingFolder}
                onClick={() => setFolderModalOpen(true, "clone")}
                className="rounded-lg p-1.5 text-ink-muted hover:bg-hover hover:text-ink disabled:opacity-40">
                <GitFork aria-hidden="true" className="h-3.5 w-3.5" />
              </button>
            )}
            <button type="button" aria-label="Open SSH repository (Beta)" title="Open SSH repository (Beta)" disabled={pickingFolder}
              onClick={() => setFolderModalOpen(true, "ssh")}
              className="rounded-lg p-1.5 text-ink-muted hover:bg-hover hover:text-ink disabled:opacity-40">
              <TerminalSquare aria-hidden="true" className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              disabled={pickingFolder}
              aria-busy={pickingFolder || undefined}
              onClick={() => void openProjectWithNativeOrModal()}
              className="inline-flex items-center gap-1 px-2 py-1 rounded-lg bg-brand-soft hover:bg-brand/25 border border-brand/25 text-[11px] font-medium text-brand-ink transition-colors"
            >
              {pickingFolder ? <Loader2 aria-hidden="true" className="h-3.5 w-3.5 motion-safe:animate-spin" /> : <FolderOpen aria-hidden="true" className="h-3.5 w-3.5" />}
              <span>Open</span>
            </button>
          </div>
        </div>

        <div className="relative">
          <button
            type="button"
            aria-label={activeProject?.kind === "ssh" ? `${activeProject.name} SSH` : undefined}
            onClick={() => setProjDropdownOpen((o) => !o)}
            className="w-full flex items-center justify-between gap-2 rounded-xl bg-inset hover:bg-elevated border border-line px-3 py-2 text-xs text-ink transition-colors"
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
          </button>

          {projDropdownOpen && (
            <>
              <div
                className="fixed inset-0 z-30"
                onClick={() => setProjDropdownOpen(false)}
              />
              <div className="absolute left-0 right-0 mt-1.5 rounded-xl border border-line-strong bg-panel shadow-2xl p-1 z-40 max-h-60 overflow-y-auto space-y-0.5">
                <button
                  type="button"
                  onClick={() => {
                    setProjDropdownOpen(false);
                    void selectProject(null);
                    onNavigate?.();
                  }}
                  className={`w-full flex items-center justify-between gap-2 px-2.5 py-2 rounded-lg text-left text-xs transition-colors ${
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
                </button>

                {recentProjects.length > 0 && <div className="border-t border-line my-1" />}

                {recentProjects.map((p) => {
                  const selected = p.id === activeProjectId;
                  return (
                    <div key={p.id} className="flex items-center rounded-lg hover:bg-hover">
                    <button
                      type="button"
                      onClick={() => {
                        setProjDropdownOpen(false);
                        void selectProject(p.id);
                        onNavigate?.();
                      }}
                      className={`w-full flex items-center justify-between gap-2 px-2.5 py-2 rounded-lg text-left text-xs transition-colors ${
                        selected ? "bg-brand-soft text-ink" : "hover:bg-hover text-ink-soft"
                      }`}
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 font-medium text-ink">
                          <span className="truncate">{p.name}</span>
                          {p.kind === "ssh" && <SshBadge />}
                        </div>
                        <div className="text-[10px] font-mono text-ink-muted truncate">
                          {p.kind === "ssh" ? `${p.ssh_target}:${p.ssh_remote_path}` : p.root_path}
                        </div>
                      </div>
                      {selected && <Check className="w-3.5 h-3.5 text-brand-ink shrink-0" />}
                    </button>
                    <button type="button" aria-label={`Remove ${p.name} from recent projects`} title="Remove from recent projects"
                      className="shrink-0 rounded-md p-2 text-ink-muted hover:bg-elevated hover:text-ink"
                      onClick={() => runSessionAction(forgetRecentProject(p.id))}><X size={14} /></button>
                    </div>
                  );
                })}
              </div>
            </>
          )}
        </div>

        {activeProject && !activeProject.is_git_repo && (
          <div className="rounded-xl bg-warn-soft border border-warn/30 p-2.5 text-[11px] text-warn space-y-1.5">
            <p>Not a Git repo — using shared-folder mode.</p>
            <button
              type="button"
              onClick={() => runSessionAction(gitInitActiveProject())}
              className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-amber-500 text-zinc-950 font-semibold hover:bg-amber-400 transition-colors"
            >
              <GitBranch className="w-3 h-3" />
              <span>Initialize Git</span>
            </button>
          </div>
        )}
      </div>

      {fileSession && fileSession.archived_at == null && <div className="mx-3 flex gap-1 rounded border border-line bg-elevated p-0.5">
        {(["chats", "files"] as const).map((tab) => <button type="button" key={tab} aria-pressed={sidebarTab === tab}
          className={`flex-1 rounded px-2 py-1 text-xs capitalize ${sidebarTab === tab ? "bg-panel font-medium" : "text-ink-muted"}`}
          onClick={() => setSidebarTab(tab)}>{tab}</button>)}
      </div>}
      {sidebarTab === "files" && fileSession && fileSession.archived_at == null
        ? <Suspense fallback={<p role="status" className="p-3 text-xs text-ink-muted">Loading files…</p>}>
          <FileTreePane key={fileSession.id} sessionId={fileSession.id} onNavigate={onNavigate} />
        </Suspense>
        : <div className="contents">
      {/* Sessions List */}
      <div className="p-3 flex-1 overflow-y-auto space-y-2">
        <div className="flex items-center justify-between">
          <span className="text-[10.5px] uppercase tracking-wider font-semibold text-ink-muted">
            Sessions
          </span>
          <button
            type="button"
            onClick={() => { startSessionDraft(); onNavigate?.(); }}
            className="inline-flex items-center gap-1 px-2 py-1 rounded-lg bg-brand-soft hover:bg-brand/25 border border-brand/25 text-[11px] font-medium text-brand-ink transition-colors"
          >
            <MessageSquarePlus className="w-3.5 h-3.5" />
            <span>New</span>
          </button>
        </div>

        <input type="search" aria-label="Filter sessions" placeholder="Filter sessions" value={sessionFilter}
          onChange={(event) => setSessionFilter(event.currentTarget.value)} className="settings-input w-full" />
        <div className="space-y-1">
          {activeSessions.map((s) => {
            const active = s.id === selectedSessionId;
            const isEditing = editingSessionId === s.id;
            return (
              <div
                key={s.id}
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
                className={`group flex items-center justify-between gap-1.5 rounded-xl px-2.5 py-2 text-xs cursor-pointer transition-colors ${
                  active
                    ? "bg-brand-soft text-ink border border-brand/30 font-medium"
                    : "text-ink-soft hover:bg-hover hover:text-ink border border-transparent"
                }`}
              >
                {isEditing ? <div className="min-w-0 flex-1">{sessionTitle(s)}</div> :
                <button type="button" aria-current={active ? "page" : undefined} aria-busy={loadingSessionId === s.id || undefined}
                  className="flex items-center gap-2 min-w-0 flex-1 text-left">
                  {loadingSessionId === s.id ? <Loader2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-brand-ink motion-safe:animate-spin" /> : <MessageSquare
                    className={`w-3.5 h-3.5 shrink-0 ${
                      active ? "text-brand-ink" : "text-ink-muted"
                    }`}
                  />}
                  {sessionTitle(s)}
                </button>}
                <SessionActivityBadge sessionId={s.id} />

                {!isEditing && (
                  <button
                    type="button"
                    aria-label={`Session options for ${s.title}`}
                    title="Rename, archive, or delete"
                    onClick={(e) => {
                      e.stopPropagation();
                      const rect = e.currentTarget.getBoundingClientRect();
                      setContextMenu({
                        sessionId: s.id,
                        location: { x: rect.right, y: rect.bottom + 4, anchor: e.currentTarget },
                      });
                    }}
                    className="pointer-fine:opacity-0 group-hover:opacity-100 focus:opacity-100 rounded-md p-1 text-ink-muted hover:bg-elevated hover:text-ink transition-opacity"
                  >
                    <MoreHorizontal className="w-3.5 h-3.5" />
                  </button>
                )}
              </div>
            );
          })}
          {activeSessions.length === 0 && (
            <p className="text-[11px] text-ink-muted px-1 py-2">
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
            <button
              type="button"
              onClick={() => setArchivedOpen((v) => !v)}
              aria-expanded={archivedOpen}
              className="w-full flex items-center gap-1.5 px-1 py-1 text-[10.5px] font-medium text-ink-muted hover:text-ink transition-colors"
            >
              <ChevronRight
                className={`w-3 h-3 transition-transform ${archivedOpen ? "rotate-90" : ""}`}
              />
              <span>Archived ({archivedSessions.length})</span>
            </button>

            {archivedOpen && (
              <div className="space-y-1">
                {archivedSessions.map((s) => (
                  <div
                    key={s.id}
                    onContextMenu={(e) => {
                      e.preventDefault();
                      setContextMenu({ sessionId: s.id, location: contextMenuLocation(e, e.currentTarget) });
                    }}
                    className="group flex items-center justify-between gap-1.5 rounded-xl px-2.5 py-1.5 text-xs text-ink-muted hover:bg-hover hover:text-ink transition-colors"
                  >
                    {editingSessionId === s.id ? <div className="min-w-0 flex-1">{sessionTitle(s)}</div> :
                    <button type="button" aria-current={s.id === selectedSessionId ? "page" : undefined}
                      className="flex items-center gap-2 min-w-0 flex-1 text-left"
                      onClick={() => { void selectSession(s.id); onNavigate?.(); }}>
                      <Archive className="w-3 h-3 shrink-0 opacity-70" />
                      {sessionTitle(s)}
                    </button>}
                    <button type="button" aria-label={`Restore ${s.title}`} title="Restore session"
                      onClick={() => runSessionAction(archiveSession(s.id, false))}
                      className="rounded-md p-1 text-ink-muted hover:bg-panel hover:text-brand-ink">
                      <ArchiveRestore className="h-3.5 w-3.5" />
                    </button>
                    <button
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
                      className="pointer-fine:opacity-0 group-hover:opacity-100 focus:opacity-100 rounded-md p-1 text-ink-muted hover:bg-elevated hover:text-ink transition-opacity"
                    >
                      <MoreHorizontal className="w-3.5 h-3.5" />
                    </button>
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
              label: "Copy Session ID", icon: Copy,
              action: () => runSessionAction(copyPlainText(contextTarget.id).then(() => notifyInApp("Session ID copied.", "success"))),
            },
            { label: "Rename", icon: Pencil, action: () => startRename(contextTarget.id, contextTarget.title) },
            ...(contextTarget.archived_at == null && contextTarget.project_id && contextTarget.isolation_mode === "worktree_per_member" ? [{
              label: "Fork chat",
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
              action: () => setDeleteTarget({ id: contextTarget.id, title: contextTarget.title }),
            },
          ]}
        />
      )}
      {deleteTarget && (
        <dialog
          ref={deleteDialog}
          aria-labelledby="delete-session-title"
          aria-describedby="delete-session-description"
          onClose={() => setDeleteTarget(null)}
          className="m-auto w-[calc(100%-2rem)] max-w-sm rounded-xl border border-line-strong bg-panel p-5 text-ink shadow-2xl"
        >
          <h2 id="delete-session-title" className="font-semibold">Delete session?</h2>
          <p id="delete-session-description" className="mt-2 break-words text-sm text-ink-soft">
            Delete “{deleteTarget.title}”, its worktrees, and linked conversations in supported harnesses?
          </p>
          <div className="mt-5 flex justify-end gap-2 text-sm">
            <button type="button" autoFocus onClick={() => deleteDialog.current?.close()}
              className="rounded-lg border border-line bg-elevated px-3 py-1.5 hover:bg-hover">
              Cancel
            </button>
            <button type="button" onClick={confirmDelete}
              className="rounded-lg bg-neg-soft px-3 py-1.5 font-medium text-neg hover:bg-neg/20">
              Delete session
            </button>
          </div>
        </dialog>
      )}
    </aside>
  );
}
