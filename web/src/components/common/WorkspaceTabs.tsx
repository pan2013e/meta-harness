import { Tooltip } from "./Tooltip";
import { Button } from "./Button";
import { useContextMenu } from "./ContextMenu";
import { SessionActivityBadge } from "./SessionActivityBadge";
import { lazy, Suspense, useEffect, useRef, useState, type ReactNode } from "react";
import { Activity, Brain, Columns2, Crown, FileCode2, GitMerge, Globe, LayoutTemplate, Loader2, MessageCircle, MessageSquare, MoreHorizontal, PanelLeftOpen, RefreshCw, Settings2, Terminal, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { ApiError, loadPortPreview, type PortPreviewOpenResult } from "../../api/client";
import { chatAdapterAvailable, useAppStore, type WorkspaceTab } from "../../store/useAppStore";
import { sketchboardTitle } from "../../sketchboardLinks";

const FilePreview = lazy(() => import("../modals/FilePreviewModal").then(({ FilePreview }) => ({ default: FilePreview })));
const DockedDiffReview = lazy(() => import("../modals/DiffReviewModal").then(({ DiffReviewModal }) => ({ default: DiffReviewModal })));
const WhiteboardPane = lazy(() => import("../whiteboard/WhiteboardPane").then((m) => ({ default: m.WhiteboardPane })));
const loadWebShell = () => import("../chat/WebShellPane");
const WebShellPane = lazy(() => loadWebShell().then((m) => ({ default: m.WebShellPane })));
const loadSideChats = () => import("../chat/SideChatPane");
const SideChatPane = lazy(() => loadSideChats().then((m) => ({ default: m.SideChatPane })));
const SideChatsMenu = lazy(() => loadSideChats().then((m) => ({ default: m.SideChatsMenu })));

const warmTerminal = () => { void loadWebShell().then((m) => m.preloadTerminal()).catch(() => undefined); };
const TAB_ICONS = { diff: GitMerge, session: MessageSquare, draft: MessageSquare, file: FileCode2, port: Globe, shell: Terminal, whiteboard: LayoutTemplate, side: MessageCircle, status: Activity };
const actionClass = "inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md px-2 text-xs text-ink-soft transition-colors hover:bg-hover hover:text-ink";
const mobileActionClass = "flex w-full items-center justify-between gap-2 rounded-control px-2.5 py-2 text-left text-ink-soft hover:bg-hover hover:text-ink";

function returnToChat(tab: { projectId: string | null; sessionId: string }) {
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
          <Button variant="plain" type="button" className="settings-button" onClick={() => setAttempt((current) => current + 1)}>Retry</Button>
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
      <Button variant="plain" type="button" className="settings-button" onClick={refresh}>Retry</Button>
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
    whiteboardSplitOpen, whiteboardSplitWidthPct, setWhiteboardSplitWidthPct, splitWorkspaceTabId, setWorkspaceSplit,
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
    splitWorkspaceTabId: state.splitWorkspaceTabId,
    setWorkspaceSplit: state.setWorkspaceSplit,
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
  const [compactHeader, setCompactHeader] = useState(() => (typeof window !== "undefined" ? window.innerWidth < 640 : false));
  const [mobileActionsOpen, setMobileActionsOpen] = useState(false);
  const [sideChatsOpen, setSideChatsOpen] = useState(false);
  const mobileActionsRef = useRef<HTMLDivElement>(null);
  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const selectedTab = useRef<HTMLButtonElement>(null);
  const tabStrip = useRef<HTMLElement>(null);
  useEffect(() => {
    const onResize = () => {
      const compact = window.innerWidth < 640;
      setWideViewport(window.innerWidth >= 1024);
      setCompactHeader(compact);
      if (!compact) setMobileActionsOpen(false);
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);
  useEffect(() => {
    if (!mobileActionsOpen) return;
    const onPointer = (event: PointerEvent) => {
      if (event.target instanceof Node && !mobileActionsRef.current?.contains(event.target)) {
        setMobileActionsOpen(false);
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) setMobileActionsOpen(false);
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [mobileActionsOpen]);
  const [tabsOverflow, setTabsOverflow] = useState(false);
  const tabMenu = useContextMenu("Open workspace tabs");
  useEffect(() => {
    const strip = tabStrip.current;
    if (!strip) return;
    const update = () => {
      setTabsOverflow(strip.scrollWidth > strip.clientWidth + 1);
      strip.dataset.fadeStart = String(strip.scrollLeft > 1);
      strip.dataset.fadeEnd = String(strip.scrollWidth - strip.scrollLeft - strip.clientWidth > 1);
    };
    const revealSelected = () => {
      const tab = selectedTab.current;
      if (tab) {
        const visible = strip.getBoundingClientRect();
        const bounds = tab.getBoundingClientRect();
        const left = visible.left + (strip.scrollLeft > 1 ? 12 : 0);
        const right = visible.right - (strip.scrollWidth - strip.scrollLeft - strip.clientWidth > 1 ? 12 : 0);
        const dx = bounds.left < left ? bounds.left - left : Math.max(0, bounds.right - right);
        if (dx) strip.scrollLeft += dx;
      }
      update();
    };
    revealSelected();
    strip.addEventListener("scroll", update, { passive: true });
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(revealSelected);
    observer?.observe(strip);
    return () => { strip.removeEventListener("scroll", update); observer?.disconnect(); };
  }, [active?.id, tabs.length]);
  const chatVisible = !active || active.kind === "session" || active.kind === "draft";
  const sessionActionsVisible = chatVisible || active?.kind === "whiteboard";
  const availableUpdate = useAppStore((state) => state.availableUpdate);
  const showWhiteboardButton = activeProjectId != null || activeSession != null;
  const whiteboardCardCount = activeWhiteboard?.node_count ?? whiteboards[0]?.node_count ?? 0;
  const splitTab = tabs.find((tab) => tab.id === splitWorkspaceTabId);
  const showExternalSplit = chatVisible && wideViewport && splitTab != null
    && (splitTab.kind === "shell" || splitTab.kind === "side" || splitTab.kind === "diff") && splitTab.sessionId === activeSession?.id;
  const showBoardSplit = chatVisible && whiteboardSplitOpen && wideViewport && showWhiteboardButton;
  const showSplit = showExternalSplit || showBoardSplit;
  useEffect(() => {
    if (wideViewport || !chatVisible) return;
    if (splitTab && (splitTab.kind === "shell" || splitTab.kind === "side" || splitTab.kind === "diff") && splitTab.sessionId === activeSession?.id) {
      setWorkspaceSplit(null);
      void activateTab(splitTab.id);
    } else if (whiteboardSplitOpen && showWhiteboardButton) {
      void useAppStore.getState().openWhiteboard({ preferSplit: false });
    }
  }, [wideViewport, chatVisible, splitTab, activeSession?.id, setWorkspaceSplit, activateTab, whiteboardSplitOpen, showWhiteboardButton]);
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
        void returnToChat(tab);
      } else if ((!tab || tab.kind === "session") && state.activeSession && !state.sessionLoading) {
        event.preventDefault();
        state.openShellTab();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  const returnToSessionChat = () => {
    if (!active) return;
    if (active.kind === "shell" || active.kind === "side" || active.kind === "diff") void returnToChat(active);
    else if (activeSession) void useAppStore.getState().openSessionTab(activeSession.id);
    else useAppStore.getState().startSessionDraft();
  };
  const showReturnToChat = active?.kind === "shell" || active?.kind === "side" || active?.kind === "diff" || active?.kind === "whiteboard";
  const showMobileTabs = tabsOverflow || tabs.length > 1;
  const sketchboardLabel = whiteboardCardCount > 0 ? `Sketchboard ${whiteboardCardCount}` : "Sketchboard";
  const hasFoldedMobileActions = Boolean(
    availableUpdate || showMobileTabs ||
    (sessionActionsVisible && (showDiff || (activeSession && activeSession.archived_at == null && !sessionLoading) || projectName || showWhiteboardButton || (activeSession && !sessionLoading))) ||
    collapsed
  );

  return <>
    <header role="banner" className="workspace-header relative z-40 gap-1.5 px-2">
      <h1 className="sr-only">Meta-Harness</h1>
      {(collapsed || navigation) && (
        <Button variant="plain" type="button" className={actionClass} aria-label="Toggle sidebar" aria-expanded={!collapsed}
          tooltip="Toggle sidebar (Ctrl+B)" onClick={navigation?.toggle ?? toggleSidebar}>
          <PanelLeftOpen className="h-4 w-4" />
        </Button>
      )}
      <nav ref={tabStrip} aria-label="Open tabs" className="workspace-tab-strip flex min-w-0 flex-1 items-center gap-1 overflow-x-auto pl-0.5 pr-4 py-1">
        {!active && (
          <h2 className="shrink-0 truncate px-2 text-xs font-medium text-ink-muted">
            {pendingTitle ?? activeSession?.title ?? projectName ?? "Quick Sessions"}
          </h2>
        )}
        {tabs.map((tab) => {
          const selected = tab.id === activeId;
          const loading = tab.kind === "session" && sessionLoading?.sessionId === tab.sessionId;
          const Icon = loading ? Loader2 : TAB_ICONS[tab.kind];
          const title = tab.kind === "whiteboard" ? sketchboardTitle(tab.title) : tab.title;
          return (
            <div key={tab.id}
              onMouseDown={(event) => { if (event.button === 1) event.preventDefault(); }}
              onAuxClick={(event) => {
                if (event.button !== 1) return;
                event.preventDefault();
                closeTab(tab.id);
              }}
              className={`flex max-w-52 shrink-0 items-center rounded-md border transition-colors ${selected ? "border-line bg-elevated font-medium text-ink shadow-2xs" : "border-transparent text-ink-muted hover:bg-hover hover:text-ink-soft"}`}>
              <Button variant="plain" type="button" ref={selected ? selectedTab : undefined} tooltip={title} aria-label={title} aria-current={selected ? "page" : undefined}
                aria-busy={loading || undefined}
                className="flex h-7 min-w-0 items-center gap-1.5 pl-2 pr-1 text-xs"
                onClick={() => void activateTab(tab.id)}>
                <Icon aria-hidden="true" className={`h-3.5 w-3.5 shrink-0 ${loading ? "motion-safe:animate-spin" : selected ? "text-brand-ink" : ""}`} />
                <span className="truncate">{title}{tab.kind === "file" && tab.dirty ? " •" : ""}</span>
              </Button>
              {(tab.kind === "session" || tab.kind === "side") &&
                <SessionActivityBadge sessionId={tab.kind === "side" ? tab.sideId : tab.sessionId} />}
              <Button variant="plain" type="button" aria-label={`Close ${title} tab`} onClick={() => closeTab(tab.id)}
                className="mr-0.5 grid size-6 shrink-0 place-items-center text-ink-muted transition-colors hover:bg-hover hover:text-ink">
                <X className="h-3 w-3" />
              </Button>
            </div>
          );
        })}
      </nav>
      {!compactHeader && tabsOverflow && <Button variant="plain" className="grid size-7 shrink-0 place-items-center text-ink-muted hover:bg-hover hover:text-ink"
        aria-label="Show all tabs" aria-haspopup="menu" tooltip="Show all tabs"
        onClick={event => {
          const anchor = event.currentTarget;
          const rect = anchor.getBoundingClientRect();
          const headerBottom = anchor.closest("header")?.getBoundingClientRect().bottom ?? rect.bottom;
          tabMenu.openMenu({ x: rect.left, y: Math.max(rect.bottom, headerBottom) + 4, anchor }, tabs.map(tab => ({
            label: tab.kind === "whiteboard" ? sketchboardTitle(tab.title) : tab.title,
            icon: TAB_ICONS[tab.kind],
            action: () => { void activateTab(tab.id); },
          })));
        }}>
        <MoreHorizontal className="size-4" />
      </Button>}
      {tabMenu.contextMenu}
      <div className="relative z-10 flex shrink-0 items-center gap-1 border-l border-line bg-panel pl-2">
        {!compactHeader && <div className="flex items-center gap-1">
          {availableUpdate && <Button variant="plain" type="button" className={actionClass} tooltip={`Update ${availableUpdate} available`}
            onClick={() => { const state = useAppStore.getState(); state.setSettingsSection("about"); state.setSettingsOpen(true); }}>
            Update available
          </Button>}
          {sessionActionsVisible && <>
            {orchestrator && !sessionLoading && (
              <Tooltip asChild text={`Orchestrator @${orchestrator.handle}`}><span
                className="hidden items-center gap-1 rounded-sm border border-warn/30 bg-warn-soft px-2 py-0.5 text-xs font-medium text-warn lg:inline-flex">
                <Crown className="h-3 w-3" />@{orchestrator.handle}
              </span></Tooltip>
            )}
            {showDiff && (
              <Button variant="plain" type="button" aria-label={activeSession?.project_id != null ? "Review & Promote" : "Review Diff"}
                className={`${actionClass} text-pos`}
                onClick={() => setDiffModalOpen(true)}>
                <GitMerge className="h-3.5 w-3.5" />
                <span className="hidden font-mono md:inline">+{stat?.insertions ?? 0} -{stat?.deletions ?? 0}</span>
              </Button>
            )}
            {activeSession && activeSession.archived_at == null && !sessionLoading && (
              <Button variant="plain" type="button" aria-label="Open shell" tooltip="Open shell (Ctrl+`)" className={actionClass} onPointerEnter={warmTerminal} onFocus={warmTerminal} onClick={openShellTab}>
                <Terminal className="h-3.5 w-3.5" /><span className="hidden md:inline">Shell</span>
              </Button>
            )}
            {projectName && (
              <Button variant="plain" type="button" aria-label="Memory" tooltip="Project memory" className={actionClass} onClick={() => setMemoryModalOpen(true)}>
                <Brain className="h-3.5 w-3.5" /><span className="hidden md:inline">Memory</span>
                {memoryCount > 0 && <span aria-hidden="true" className="hidden text-2xs tabular-nums text-ink-muted lg:inline">{memoryCount}</span>}
              </Button>
            )}
            {chatVisible && showWhiteboardButton && (
              <Button variant="plain" type="button" aria-label={sketchboardLabel} aria-pressed={showBoardSplit} tooltip="Open Sketchboard"
                className={`${actionClass} ${showBoardSplit ? "bg-brand-soft text-brand-ink" : ""}`}
                onClick={() => void toggleWhiteboardWorkspace()}>
                <LayoutTemplate className="h-3.5 w-3.5" /><span className="hidden md:inline">Sketchboard</span>
                {whiteboardCardCount > 0 && <span className="hidden text-2xs tabular-nums text-ink-muted lg:inline">{` ${whiteboardCardCount}`}</span>}
              </Button>
            )}
          </>}
        </div>}
        {sessionActionsVisible && activeSession && !sessionLoading && <Suspense fallback={null}>
          <SideChatsMenu
            key={activeSession.id}
            parent={activeSession}
            open={sideChatsOpen}
            onOpenChange={setSideChatsOpen}
            hideTrigger={compactHeader}
          />
        </Suspense>}
        {!compactHeader && <div className="flex items-center gap-1">
          {showReturnToChat && (
            <Button variant="plain" type="button" aria-label="Return to chat" tooltip={active?.kind === "shell" ? "Return to chat (Ctrl+`)" : "Return to chat"} className={actionClass}
              onClick={returnToSessionChat}>
              <MessageSquare className="h-3.5 w-3.5" /><span className="hidden md:inline">Chat</span>
            </Button>
          )}
          {wideViewport && (active?.kind === "shell" || active?.kind === "side" || active?.kind === "diff") && (
            <Button variant="plain" type="button" aria-label="Split beside chat" tooltip="Split beside chat"
              className={actionClass} onClick={() => setWorkspaceSplit(active.id)}>
              <Columns2 className="h-3.5 w-3.5" /><span className="hidden md:inline">Split</span>
            </Button>
          )}
          {active?.kind === "port" && (
            <Button variant="plain" type="button" aria-label="Refresh preview" tooltip="Refresh preview" className={actionClass}
              onClick={() => setPortRefresh((current) => ({ id: active.id, request: (current?.request ?? 0) + 1 }))}>
              <RefreshCw aria-hidden="true" className="h-3.5 w-3.5" />
              <span className="hidden md:inline">Refresh preview</span>
            </Button>
          )}
          {collapsed && (
            <Button variant="plain" type="button" aria-label="Settings" tooltip="Settings" className={actionClass} onClick={() => setSettingsOpen(true)}>
              <Settings2 className="h-4 w-4" />
            </Button>
          )}
        </div>}
        {compactHeader && <div className="relative flex items-center gap-1" ref={mobileActionsRef}>
          {showReturnToChat && (
            <Button variant="plain" type="button" aria-label="Return to chat" tooltip="Return to chat" className={actionClass}
              onClick={returnToSessionChat}>
              <MessageSquare className="h-4 w-4" />
            </Button>
          )}
          {active?.kind === "port" && (
            <Button variant="plain" type="button" aria-label="Refresh preview" tooltip="Refresh preview" className={actionClass}
              onClick={() => setPortRefresh((current) => ({ id: active.id, request: (current?.request ?? 0) + 1 }))}>
              <RefreshCw aria-hidden="true" className="h-4 w-4" />
            </Button>
          )}
          {hasFoldedMobileActions && (
            <Button variant="plain"
              type="button"
              aria-label="Workspace actions"
              aria-expanded={mobileActionsOpen}
              tooltip="Workspace actions"
              className={`relative ${actionClass} ${mobileActionsOpen ? "bg-hover text-ink" : ""}`}
              onClick={() => {
                setSideChatsOpen(false);
                setMobileActionsOpen((open) => !open);
              }}
            >
              <MoreHorizontal className="h-4 w-4" />
              {(showDiff || availableUpdate) && (
                <span aria-hidden="true" className={`absolute right-1 top-1 h-1.5 w-1.5 rounded-full ${showDiff ? "bg-pos" : "bg-brand"}`} />
              )}
            </Button>
          )}
          {mobileActionsOpen && (
            <div
              role="region"
              aria-label="Workspace actions menu"
              data-header-menu=""
              className="absolute right-0 top-full z-40 mt-1.5 max-h-[min(70dvh,32rem)] w-56 space-y-0.5 overflow-y-auto overscroll-contain rounded-menu border border-line-strong bg-panel p-1.5 text-xs shadow-xl"
            >
              {sessionActionsVisible && <>
                {orchestrator && !sessionLoading && (
                  <div className="flex items-center justify-between gap-2 px-2 py-1 text-xs text-ink-muted">
                    <span className="flex items-center gap-1.5 text-warn"><Crown className="h-3 w-3" />@{orchestrator.handle}</span>
                    <span>Orchestrator</span>
                  </div>
                )}
                {showDiff && (
                  <Button variant="plain"
                    type="button"
                    aria-label={activeSession?.project_id != null ? "Review & Promote" : "Review Diff"}
                    className="flex w-full items-center justify-between gap-2 rounded-md px-2.5 py-2 text-left text-pos hover:bg-hover"
                    onClick={() => { setMobileActionsOpen(false); setDiffModalOpen(true); }}
                  >
                    <span className="flex items-center gap-2 font-medium"><GitMerge className="h-3.5 w-3.5" />{activeSession?.project_id != null ? "Review & Promote" : "Review Diff"}</span>
                    <span className="font-mono text-xs">+{stat?.insertions ?? 0} -{stat?.deletions ?? 0}</span>
                  </Button>
                )}
                {activeSession && activeSession.archived_at == null && !sessionLoading && (
                  <Button variant="plain"
                    type="button"
                    aria-label="Open shell"
                    className={mobileActionClass}
                    onClick={() => { setMobileActionsOpen(false); openShellTab(); }}
                  >
                    <span className="flex items-center gap-2"><Terminal className="h-3.5 w-3.5" />Shell</span>
                  </Button>
                )}
                {projectName && (
                  <Button variant="plain"
                    type="button"
                    aria-label="Memory"
                    className={mobileActionClass}
                    onClick={() => { setMobileActionsOpen(false); setMemoryModalOpen(true); }}
                  >
                    <span className="flex items-center gap-2"><Brain className="h-3.5 w-3.5" />Memory</span>
                    {memoryCount > 0 && <span aria-hidden="true" className="text-xs tabular-nums text-ink-muted">{memoryCount}</span>}
                  </Button>
                )}
                {chatVisible && showWhiteboardButton && (
                  <Button variant="plain"
                    type="button"
                    aria-label={sketchboardLabel}
                    aria-pressed={showBoardSplit}
                    className={mobileActionClass}
                    onClick={() => { setMobileActionsOpen(false); void toggleWhiteboardWorkspace(); }}
                  >
                    <span className="flex items-center gap-2"><LayoutTemplate className="h-3.5 w-3.5" />Sketchboard</span>
                    {whiteboardCardCount > 0 && <span className="text-xs tabular-nums text-ink-muted">{` ${whiteboardCardCount}`}</span>}
                  </Button>
                )}
                {activeSession && !sessionLoading && (
                  <Button variant="plain"
                    type="button"
                    aria-label="Side chats"
                    className={mobileActionClass}
                    onClick={() => { setMobileActionsOpen(false); setSideChatsOpen(true); }}
                  >
                    <span className="flex items-center gap-2"><MessageCircle className="h-3.5 w-3.5" />Side chats</span>
                  </Button>
                )}
              </>}
              {availableUpdate && (
                <Button variant="plain"
                  type="button"
                  className="flex w-full items-center justify-between gap-2 rounded-md px-2.5 py-2 text-left text-brand-ink hover:bg-hover"
                  onClick={() => {
                    setMobileActionsOpen(false);
                    const state = useAppStore.getState();
                    state.setSettingsSection("about");
                    state.setSettingsOpen(true);
                  }}
                >
                  <span>Update available</span>
                </Button>
              )}
              {collapsed && (
                <Button variant="plain"
                  type="button"
                  aria-label="Settings"
                  className={mobileActionClass}
                  onClick={() => { setMobileActionsOpen(false); setSettingsOpen(true); }}
                >
                  <span className="flex items-center gap-2"><Settings2 className="h-3.5 w-3.5" />Settings</span>
                </Button>
              )}
              {showMobileTabs && (
                <section aria-labelledby="workspace-actions-tabs" className="mt-1 border-t border-line pt-1">
                  <h2 id="workspace-actions-tabs" className="px-2.5 py-1 text-xs font-semibold text-ink-muted">Open tabs</h2>
                  {tabs.map((tab) => {
                    const Icon = TAB_ICONS[tab.kind];
                    const title = tab.kind === "whiteboard" ? sketchboardTitle(tab.title) : tab.title;
                    const current = tab.id === activeId;
                    return (
                      <Button key={tab.id} variant="plain" aria-current={current ? "page" : undefined}
                        className={`${mobileActionClass} ${current ? "bg-brand-soft font-medium text-brand-ink" : ""}`}
                        onClick={() => { setMobileActionsOpen(false); void activateTab(tab.id); }}
                      >
                        <span className="flex min-w-0 items-center gap-2">
                          <Icon aria-hidden="true" className="size-3.5 shrink-0" />
                          <span className="truncate">{title}</span>
                        </span>
                      </Button>
                    );
                  })}
                </section>
              )}
            </div>
          )}
        </div>}
      </div>
    </header>
    <div ref={splitContainerRef} className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
      <div hidden={!chatVisible} className={chatVisible ? "flex min-h-0 min-w-0 flex-1 flex-col" : "hidden"}>{children}</div>
      {showSplit && (
        <>
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize split pane"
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
          {showBoardSplit && <aside
            style={{ width: `${whiteboardSplitWidthPct}%` }}
            className="flex min-h-0 min-w-[320px] shrink-0 flex-col border-l border-line"
          >
            <Suspense fallback={<div className="flex flex-1 items-center justify-center text-xs text-ink-muted">Loading Sketchboard…</div>}>
              <WhiteboardPane mode="split" />
            </Suspense>
          </aside>}
        </>
      )}
    {tabs.map((tab) => {
      if (tab.kind === "session" || tab.kind === "draft") return null;
      const docked = showExternalSplit && tab.id === splitWorkspaceTabId;
      const visible = tab.id === activeId || docked;
      return (
        <section key={tab.id} hidden={!visible} style={docked ? { width: `${whiteboardSplitWidthPct}%` } : undefined}
          className={docked ? "flex min-h-0 min-w-[320px] shrink-0 flex-col border-l border-line" : visible ? "flex min-h-0 min-w-0 flex-1 flex-col" : "hidden"}>
          {docked && <div className="flex items-center justify-between gap-2 border-b border-line px-2 py-1">
            <span className="min-w-0 truncate text-xs text-ink-soft">{tab.title}{tab.kind === "file" && tab.dirty ? " •" : ""}</span>
            <div className="flex shrink-0 gap-1">
              <Button variant="plain" type="button" className={actionClass} onClick={() => { setWorkspaceSplit(null); void activateTab(tab.id); }}>Full tab</Button>
              <Button variant="plain" type="button" className={actionClass} aria-label="Close split pane"
                onClick={() => setWorkspaceSplit(null)}><X className="h-3.5 w-3.5" /></Button>
            </div>
          </div>}
          {tab.kind === "diff" && activeSession?.id === tab.sessionId &&
            <Suspense fallback={<p className="p-3 text-xs">Loading review…</p>}><DockedDiffReview docked visible={visible} onClose={() => closeTab(tab.id)} /></Suspense>}
          {tab.kind === "file" && <Suspense fallback={<p className="p-3 text-xs text-ink-muted">Loading preview…</p>}>
            <FilePreview sessionId={tab.sessionId} projectId={tab.projectId} path={tab.path} location={tab.location} />
          </Suspense>}
          {tab.kind === "whiteboard" && (
            <Suspense fallback={<div className="flex flex-1 items-center justify-center text-xs text-ink-muted">Loading Sketchboard…</div>}>
              <WhiteboardPane mode="tab" boardId={tab.boardId} />
            </Suspense>
          )}
          {tab.kind === "port" && <PortPreview {...tab} visible={visible}
            refreshRequest={portRefresh?.id === tab.id ? portRefresh.request : 0} />}
          {tab.kind === "shell" && (
            <Suspense fallback={<p className="p-3 text-xs text-ink-muted">Loading Web Shell…</p>}>
              <WebShellPane sessionId={tab.sessionId} visible={visible} shared={tab.shared}
                hasProject={tab.projectId !== null}
                defaultCwd={tab.defaultCwd} members={activeSession?.id === tab.sessionId ? members : tab.members}
                onEmpty={() => closeTab(tab.id)} />
            </Suspense>
          )}
          {tab.kind === "side" && <Suspense fallback={<p className="p-3 text-xs text-ink-muted">Loading side chat…</p>}>
            <SideChatPane sideId={tab.sideId} visible={visible} />
          </Suspense>}
        </section>
      );
    })}
    </div>
  </>;
}
