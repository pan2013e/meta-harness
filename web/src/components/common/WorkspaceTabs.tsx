import { DownloadLink } from "./FileDownload";
import { lazy, Suspense, useEffect, useRef, useState, type ReactNode } from "react";
import { Brain, Crown, Download, ExternalLink, FileCode2, GitMerge, Globe, LayoutTemplate, Loader2, MessageSquare, PanelLeftOpen, RefreshCw, Settings2, Terminal, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { ApiError, loadPortPreview, sessionFileUrl, type PortPreviewOpenResult } from "../../api/client";
import { chatAdapterAvailable, useAppStore, type WorkspaceTab } from "../../store/useAppStore";
import { FilePreview } from "../modals/FilePreviewModal";
import { WebShellPane, preloadTerminal } from "../chat/WebShellPane";

const WhiteboardPane = lazy(() => import("../whiteboard/WhiteboardPane").then((m) => ({ default: m.WhiteboardPane })));

const warmTerminal = () => { void preloadTerminal().catch(() => undefined); };
const TAB_ICONS = { session: MessageSquare, draft: MessageSquare, file: FileCode2, web: Globe, port: Globe, shell: Terminal, whiteboard: LayoutTemplate };
const actionClass = "inline-flex shrink-0 items-center gap-1.5 rounded-md p-1.5 text-xs text-ink-soft hover:bg-hover hover:text-ink sm:px-2";

function returnToShellChat(tab: Extract<WorkspaceTab, { kind: "shell" }>) {
  const state = useAppStore.getState();
  return state.activeProjectId === tab.projectId
    ? state.openSessionTab(tab.sessionId)
    : state.selectProject(tab.projectId, tab.sessionId);
}

type PortPreviewState = (PortPreviewOpenResult & { checkFailure?: "stopped" | "error" }) | { status: "opening" | "auth" | "error" };

function PortPreview({ sessionId, port, path, title, visible, refreshRequest }: Extract<WorkspaceTab, { kind: "port" }> & {
  visible: boolean;
  refreshRequest: number;
}) {
  const [preview, setPreview] = useState<PortPreviewState>({ status: "opening" });
  const [expiredSource, setExpiredSource] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const handledRefresh = useRef(refreshRequest);
  const refresh = () => {
    setPreview({ status: "opening" });
    setExpiredSource(null);
    setAttempt((current) => current + 1);
  };
  useEffect(() => {
    if (!visible) return;
    const abort = new AbortController();
    const refreshing = refreshRequest > handledRefresh.current;
    if (refreshing) {
      handledRefresh.current = refreshRequest;
      setExpiredSource(null);
    }
    setPreview((current) => !refreshing && current.status === "ready" ? current : { status: "opening" });
    void loadPortPreview(sessionId, port, path, abort.signal).then(
      (response) => {
        if (abort.signal.aborted) return;
        // Recheck availability on return. A loaded demo retains its state
        // until the user chooses to refresh it.
        setPreview((current) => !refreshing && current.status === "ready" && (response.status === "ready" || response.status === "stopped")
          ? { ...current, checkFailure: response.status === "stopped" ? "stopped" : undefined } : response);
      },
      (error: unknown) => {
        if (!abort.signal.aborted) {
          const denied = error instanceof ApiError && (error.status === 401 || error.status === 403);
          setPreview((current) => denied ? { status: "auth" }
            : !refreshing && current.status === "ready" ? { ...current, checkFailure: "error" }
              : { status: "error" });
        }
      },
    );
    return () => abort.abort();
  }, [sessionId, port, path, visible, attempt, refreshRequest]);

  useEffect(() => {
    if (preview.status !== "ready") return;
    const timer = window.setTimeout(() => {
      setExpiredSource(preview.src);
    }, Math.max(0, preview.expires_at - Date.now()));
    return () => window.clearTimeout(timer);
  }, [preview]);

  if (preview.status === "ready") {
    return <>
      {expiredSource === preview.src && (
        <p role="status" className="shrink-0 border-b border-line px-3 py-1 text-xs text-ink-muted">
          This preview link expired. Refresh to reconnect.
        </p>
      )}
      {preview.checkFailure && (
        <div className="flex flex-wrap items-center gap-2 border-b border-line px-3 py-1.5 text-xs text-ink-muted">
          <p role="status">{preview.checkFailure === "stopped"
            ? `No demo is responding on port ${port}. Start the server and retry.`
            : "Could not check the demo connection. Try again."}</p>
          <button type="button" className="settings-button" onClick={() => setAttempt((current) => current + 1)}>Retry</button>
        </div>
      )}
      <iframe title={title} src={preview.src} sandbox="allow-scripts allow-forms" referrerPolicy="no-referrer"
        className="min-h-0 w-full flex-1 border-0 bg-white" />
    </>;
  }
  const message = {
    opening: "Opening demo preview…",
    stopped: `No demo is responding on port ${port}. Start the server in this workspace, then try again.`,
    disabled: `Previewing port ${port} is disabled in this workspace.`,
    inactive: "This demo preview needs an active chat.",
    invalid: "This demo preview link is invalid.",
    auth: "Sign in to Meta-Harness, then retry the demo preview.",
    error: "Could not open the demo preview. Try again.",
  }[preview.status];
  return <div className="space-y-3 p-5">
    <p role="status" className="text-sm text-ink-muted">{message}</p>
    {preview.status !== "opening" && (
      <button type="button" className="settings-button" onClick={refresh}>Retry</button>
    )}
  </div>;
}

export function WorkspaceTabs({ children, navigation }: {
  children: ReactNode;
  navigation?: { collapsed: boolean; toggle: () => void };
}) {
  const {
    tabs, activeId, activateTab, closeTab, openShellTab, activeProjectId, activeSession, sessionLoading,
    pendingTitle, projectName, members, orchestrator, sessionDiff, memoryCount,
    whiteboardSplitOpen, whiteboardSplitWidthPct, setWhiteboardSplitWidthPct,
    toggleWhiteboardWorkspace, activeWhiteboard, whiteboards,
    setSettingsOpen, setMemoryModalOpen, setDiffModalOpen, dockedCollapsed, toggleSidebar,
  } = useAppStore(useShallow((state) => ({
    tabs: state.workspaceTabs,
    activeId: state.activeTabId,
    activateTab: state.activateTab,
    closeTab: state.closeTab,
    openShellTab: state.openShellTab,
    activeProjectId: state.activeProjectId,
    activeSession: state.activeSession,
    sessionLoading: state.sessionLoading,
    pendingTitle: state.sessions.find(({ id }) => id === state.sessionLoading?.sessionId)?.title,
    projectName: state.projects.find(({ id }) => id === state.activeProjectId)?.name,
    members: state.members,
    orchestrator: state.members.find((member) =>
      member.handle === state.activeSession?.orchestrator_member &&
      state.probes.some((probe) => probe.adapter_id === member.adapter_id && chatAdapterAvailable(probe, state.remoteAccess))),
    sessionDiff: state.sessionDiffSummary,
    memoryCount: state.memoryJobs.length + state.memoryFacts.length,
    whiteboardSplitOpen: state.whiteboardSplitOpen,
    whiteboardSplitWidthPct: state.whiteboardSplitWidthPct,
    setWhiteboardSplitWidthPct: state.setWhiteboardSplitWidthPct,
    toggleWhiteboardWorkspace: state.toggleWhiteboardWorkspace,
    activeWhiteboard: state.activeWhiteboard,
    whiteboards: state.whiteboards,
    setSettingsOpen: state.setSettingsOpen,
    setMemoryModalOpen: state.setMemoryModalOpen,
    setDiffModalOpen: state.setDiffModalOpen,
    dockedCollapsed: state.sidebarCollapsed,
    toggleSidebar: state.toggleSidebar,
  })));
  const active = tabs.find(({ id }) => id === activeId);
  const [portRefresh, setPortRefresh] = useState<{ id: string; request: number } | null>(null);
  const [wideViewport, setWideViewport] = useState(() => (typeof window !== "undefined" ? window.innerWidth >= 1024 : true));
  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const selectedTab = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const onResize = () => setWideViewport(window.innerWidth >= 1024);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);
  useEffect(() => {
    selectedTab.current?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }, [active?.id]);
  const chatVisible = !active || active.kind === "session" || active.kind === "draft";
  const showWhiteboardButton = activeProjectId != null || activeSession != null;
  const whiteboardCardCount = activeWhiteboard?.node_count ?? whiteboards[0]?.node_count ?? 0;
  const showSplit = chatVisible && whiteboardSplitOpen && wideViewport && showWhiteboardButton;
  const collapsed = navigation?.collapsed ?? dockedCollapsed;
  const stat = sessionDiff?.diff_stat;
  const showDiff = activeSession?.isolation_mode === "worktree_per_member" &&
    ((stat?.files_changed ?? 0) > 0 || (sessionDiff?.ahead_commits ?? 0) > 0);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey ||
          event.key !== "`" || event.repeat || event.defaultPrevented ||
          document.querySelector("dialog[open], [aria-modal=true]")) return;
      const state = useAppStore.getState();
      const tab = state.workspaceTabs.find(({ id }) => id === state.activeTabId);
      if (tab?.kind === "shell") {
        event.preventDefault();
        void returnToShellChat(tab);
      } else if ((!tab || tab.kind === "session") && state.activeSession && !state.sessionLoading) {
        event.preventDefault();
        state.openShellTab();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  return <>
    <header className="workspace-header gap-1.5 px-2">
      {(collapsed || navigation) && (
        <button type="button" className={actionClass} aria-label="Toggle sidebar" aria-expanded={!collapsed}
          title="Toggle sidebar (Ctrl+B)" onClick={navigation?.toggle ?? toggleSidebar}>
          <PanelLeftOpen className="h-4 w-4" />
        </button>
      )}
      <nav aria-label="Open tabs" className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto px-0.5 py-1">
        {!active && (
          <h2 className="shrink-0 truncate px-2 text-xs font-medium text-ink-muted">
            {pendingTitle ?? activeSession?.title ?? projectName ?? "Quick Sessions"}
          </h2>
        )}
        {tabs.map((tab) => {
          const selected = tab.id === activeId;
          const loading = tab.kind === "session" && sessionLoading?.sessionId === tab.sessionId;
          const Icon = loading ? Loader2 : TAB_ICONS[tab.kind];
          return (
            <div key={tab.id}
              onMouseDown={(event) => { if (event.button === 1) event.preventDefault(); }}
              onAuxClick={(event) => {
                if (event.button !== 1) return;
                event.preventDefault();
                closeTab(tab.id);
              }}
              className={`flex max-w-52 shrink-0 items-center rounded-md ${selected ? "bg-brand-soft text-ink" : "text-ink-muted hover:bg-hover"}`}>
              <button type="button" ref={selected ? selectedTab : undefined} title={tab.title} aria-current={selected ? "page" : undefined}
                aria-busy={loading || undefined}
                className="flex min-w-0 items-center gap-1.5 py-1.5 pl-2 pr-1 text-xs"
                onClick={() => void activateTab(tab.id)}>
                <Icon aria-hidden="true" className={`h-3.5 w-3.5 shrink-0 ${loading ? "motion-safe:animate-spin" : ""}`} />
                <span className="truncate">{tab.title}</span>
              </button>
              <button type="button" aria-label={`Close ${tab.title} tab`} onClick={() => closeTab(tab.id)}
                className="mr-1 rounded p-1 hover:bg-hover hover:text-ink">
                <X className="h-3 w-3" />
              </button>
            </div>
          );
        })}
      </nav>
      <div className="flex shrink-0 items-center gap-1">
        {chatVisible && <>
          {orchestrator && !sessionLoading && (
            <span title={`Orchestrator @${orchestrator.handle}`}
              className="hidden items-center gap-1 rounded-full border border-warn/30 bg-warn-soft px-2 py-0.5 text-[11px] font-medium text-warn lg:inline-flex">
              <Crown className="h-3 w-3" />@{orchestrator.handle}
            </span>
          )}
          {showDiff && (
            <button type="button" aria-label={activeSession?.project_id != null ? "Review & Promote" : "Review Diff"}
              className={`${actionClass} text-pos`}
              onClick={() => setDiffModalOpen(true)}>
              <GitMerge className="h-3.5 w-3.5" />
              <span className="hidden font-mono md:inline">+{stat?.insertions ?? 0} -{stat?.deletions ?? 0}</span>
            </button>
          )}
          {activeSession && activeSession.archived_at == null && !sessionLoading && (
            <button type="button" aria-label="Open shell" title="Open shell (Ctrl+`)" className={actionClass} onPointerEnter={warmTerminal} onFocus={warmTerminal} onClick={openShellTab}>
              <Terminal className="h-3.5 w-3.5" /><span className="hidden md:inline">Shell</span>
            </button>
          )}
          {projectName && (
            <button type="button" aria-label="Memory" title="Project Memory" className={actionClass} onClick={() => setMemoryModalOpen(true)}>
              <Brain className="h-3.5 w-3.5" /><span className="hidden md:inline">Memory</span>
              {memoryCount > 0 && <span className="hidden font-mono text-[10px] text-ink-muted lg:inline">{memoryCount}</span>}
            </button>
          )}
          {showWhiteboardButton && (
            <button type="button" aria-label="Whiteboard" aria-pressed={showSplit} title="Toggle Project Whiteboard"
              className={`${actionClass} ${showSplit ? "bg-brand-soft text-brand-ink" : ""}`}
              onClick={() => void toggleWhiteboardWorkspace()}>
              <LayoutTemplate className="h-3.5 w-3.5" /><span className="hidden md:inline">Whiteboard</span>
              {whiteboardCardCount > 0 && <span className="hidden font-mono text-[10px] text-ink-muted lg:inline">{whiteboardCardCount}</span>}
            </button>
          )}
        </>}
        {active?.kind === "shell" && (
          <button type="button" aria-label="Return to chat" title="Return to chat (Ctrl+`)" className={actionClass}
            onClick={() => void returnToShellChat(active)}>
            <MessageSquare className="h-3.5 w-3.5" /><span className="hidden md:inline">Chat</span>
          </button>
        )}
        {active?.kind === "file" && (
          <DownloadLink href={sessionFileUrl(active.sessionId, active.path)} download={active.title} aria-label="Download file" className={actionClass}>
            <Download className="h-3.5 w-3.5" /><span className="hidden md:inline">Download</span>
          </DownloadLink>
        )}
        {active?.kind === "port" && (
          <button type="button" aria-label="Refresh preview" title="Refresh preview" className={actionClass}
            onClick={() => setPortRefresh((current) => ({ id: active.id, request: (current?.request ?? 0) + 1 }))}>
            <RefreshCw aria-hidden="true" className="h-3.5 w-3.5" />
            <span className="hidden md:inline">Refresh preview</span>
          </button>
        )}
        {active?.kind === "web" && (
          <a href={active.url} target="_blank" rel="noopener noreferrer" aria-label="Open in browser" title={active.url} className={actionClass}>
            <ExternalLink className="h-3.5 w-3.5" /><span className="hidden md:inline">Open in browser</span>
          </a>
        )}
        {collapsed && (
          <button type="button" aria-label="Settings" title="Settings" className={actionClass} onClick={() => setSettingsOpen(true)}>
            <Settings2 className="h-4 w-4" />
          </button>
        )}
      </div>
    </header>
    <div ref={splitContainerRef} hidden={!chatVisible} className={chatVisible ? "flex min-h-0 flex-1 overflow-hidden" : "hidden"}>
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">{children}</div>
      {showSplit && (
        <>
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize whiteboard pane"
            onPointerDown={(event) => {
              event.preventDefault();
              const container = splitContainerRef.current;
              if (!container) return;
              const target = event.currentTarget;
              target.setPointerCapture(event.pointerId);
              const onMove = (moveEvent: PointerEvent) => {
                const rect = container.getBoundingClientRect();
                if (rect.width <= 0) return;
                const pct = ((rect.right - moveEvent.clientX) / rect.width) * 100;
                setWhiteboardSplitWidthPct(pct);
              };
              const onUp = () => {
                target.removeEventListener("pointermove", onMove);
                target.removeEventListener("pointerup", onUp);
                target.removeEventListener("pointercancel", onUp);
              };
              target.addEventListener("pointermove", onMove);
              target.addEventListener("pointerup", onUp);
              target.addEventListener("pointercancel", onUp);
            }}
            className="w-1.5 shrink-0 cursor-col-resize bg-line/40 transition-colors hover:bg-brand/60"
          />
          <aside
            style={{ width: `${whiteboardSplitWidthPct}%` }}
            className="flex min-h-0 min-w-[320px] shrink-0 flex-col border-l border-line"
          >
            <Suspense fallback={<div className="flex flex-1 items-center justify-center text-xs text-ink-muted">Loading whiteboard…</div>}>
              <WhiteboardPane mode="split" />
            </Suspense>
          </aside>
        </>
      )}
    </div>
    {tabs.map((tab) => {
      if (tab.kind === "session" || tab.kind === "draft") return null;
      const visible = tab.id === activeId;
      return (
        <section key={tab.id} className={visible ? "flex min-h-0 flex-1 flex-col" : "hidden"}>
          {tab.kind === "file" && <FilePreview sessionId={tab.sessionId} path={tab.path} />}
          {tab.kind === "whiteboard" && (
            <Suspense fallback={<div className="flex flex-1 items-center justify-center text-xs text-ink-muted">Loading whiteboard…</div>}>
              <WhiteboardPane mode="tab" boardId={tab.boardId} />
            </Suspense>
          )}
          {tab.kind === "port" && <PortPreview {...tab} visible={visible}
            refreshRequest={portRefresh?.id === tab.id ? portRefresh.request : 0} />}
          {tab.kind === "web" && (
            <iframe title={tab.title} src={tab.url} sandbox="allow-scripts" referrerPolicy="no-referrer"
              className="min-h-0 w-full flex-1 border-0 bg-white" />
          )}
          {tab.kind === "shell" && (
              <WebShellPane sessionId={tab.sessionId} visible={visible} shared={tab.shared}
                defaultCwd={tab.defaultCwd} members={activeSession?.id === tab.sessionId ? members : tab.members}
                onEmpty={() => closeTab(tab.id)} />
          )}
        </section>
      );
    })}
  </>;
}
