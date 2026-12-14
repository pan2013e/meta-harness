import { Switch } from "./FormControls";
import { OrchestratorPicker } from "./OrchestratorPicker";
import { quotaWindows } from "./Badges";
import { Button } from "./Button";
import { useContextMenu } from "./ContextMenu";
import { SessionActivityBadge } from "./SessionActivityBadge";
import { lazy, Suspense, useEffect, useRef, useState, type ReactNode } from "react";
import { Activity, BookOpen, Brain, Columns2, FileCode2, GitMerge, Globe, History, LayoutTemplate, Loader2, MessageCircle, MessageSquare, MoreHorizontal, PanelLeftOpen, RefreshCw, Settings2, Terminal, ListCollapse, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { PortPreview } from "./PortPreview";
import { chatAdapterAvailable, useAppStore } from "../../store/useAppStore";
import { sketchboardTitle } from "../../sketchboardLinks";
import { InboxMenuItem } from "./InboxMenuItem";
import { openSessionRecap } from "../../recapActions";

import { OPEN_SESSION_VERSIONS, openSessionVersions, type SessionVersionsTarget } from "../../sessionVersionActions";

const VersionHistory = lazy(() => import("../modals/VersionHistory").then((m) => ({ default: m.VersionHistory })));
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

export function WorkspaceTabs({ children, navigation }: {
  children: ReactNode;
  navigation?: { collapsed: boolean; toggle: () => void };
}) {
  const {
    tabs, activeId, activateTab, closeTab, openShellTab, activeProjectId, activeSession, sessionLoading,
    pendingTitle, projectName, members, sessionDiff, memoryCount,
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
  const quietChat = useAppStore(state => state.quietChat);
  const setQuietChat = useAppStore(state => state.setQuietChat);
  const active = tabs.find(({ id }) => id === activeId);

  const [portRefresh, setPortRefresh] = useState<{ id: string; request: number } | null>(null);
  const [wideViewport, setWideViewport] = useState(() => (typeof window !== "undefined" ? window.innerWidth >= 1024 : true));
  const [compactHeader, setCompactHeader] = useState(() => (typeof window !== "undefined" ? window.innerWidth < 640 : false));
  const [mobileActionsOpen, setMobileActionsOpen] = useState(false);
  const [versionTarget, setVersionTarget] = useState<SessionVersionsTarget>();
  useEffect(() => {
    const open = (event: Event) => setVersionTarget((event as CustomEvent<SessionVersionsTarget>).detail);
    window.addEventListener(OPEN_SESSION_VERSIONS, open);
    return () => window.removeEventListener(OPEN_SESSION_VERSIONS, open);
  }, []);
  const versionsSessionId = sessionLoading || !activeSession?.integration_branch
    ? undefined : activeSession.id;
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
      if (event.target instanceof Element && event.target.closest(".action-menu")) return;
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
  const chatMenu = useContextMenu("Chat actions");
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
  const recapSessionId = active?.kind === "side" ? active.sideId : chatVisible && !sessionLoading ? activeSession?.id : undefined;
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
  const inboxUnread = useAppStore(state => state.inboxUnread);
  const sidebarInboxDot = collapsed && !compactHeader && inboxUnread > 0;

  return <>
    {versionTarget && <Suspense fallback={null}>
      <VersionHistory key={`${versionTarget.sessionId}:${versionTarget.revision ?? ""}`}
        target={versionTarget} onClose={() => setVersionTarget(undefined)} />
    </Suspense>}
    <header role="banner" className="workspace-header workspace-main-header relative z-40 gap-1.5">
      <h1 className="sr-only">Meta-Harness</h1>
      {(collapsed || navigation) && (
        <Button variant="plain" type="button" className={`relative ${actionClass}`} aria-label="Toggle sidebar" aria-expanded={!collapsed}
          aria-description={sidebarInboxDot ? `${inboxUnread} unread in Inbox` : undefined}
          tooltip="Toggle sidebar (Ctrl+B)" onClick={navigation?.toggle ?? toggleSidebar}>
          <PanelLeftOpen className="h-4 w-4" />
          {sidebarInboxDot && <span aria-hidden="true" className="absolute right-1 top-1 size-1.5 rounded-full bg-brand" />}
        </Button>
      )}
      <span aria-hidden="true" className="hidden h-5 w-px shrink-0 bg-line sm:block" />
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
        aria-label="Show all tabs" aria-haspopup="menu"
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
            {!sessionLoading && <OrchestratorPicker className="inline-flex" />}
            {versionsSessionId && <Button variant="plain" aria-label="Saved versions" tooltip="Saved versions" className={actionClass}
              onClick={() => openSessionVersions(versionsSessionId)}><History className="size-3.5" /></Button>}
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
          {recapSessionId && <Button variant="plain" type="button" aria-label="Quiet" aria-pressed={quietChat}
            tooltip="Quiet · Fold routine updates"
            className={`${actionClass} ${quietChat ? "bg-brand-soft text-brand-ink" : ""}`}
            onClick={() => setQuietChat(!quietChat)}>
            <ListCollapse aria-hidden="true" className="h-4 w-4" />
          </Button>}
          {recapSessionId && <Button variant="plain" type="button"
            aria-label="Chat actions" aria-haspopup="menu" className={actionClass} onClick={event => {
              const anchor = event.currentTarget;
              const rect = anchor.getBoundingClientRect();
              chatMenu.openMenu({ x: rect.left, y: rect.bottom + 4, anchor }, [{
                label: "Since you were away", icon: BookOpen, action: () => openSessionRecap(recapSessionId),
              }]);
            }}><MoreHorizontal aria-hidden="true" className="h-4 w-4" /></Button>}
          {chatMenu.contextMenu}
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
            <Button variant="plain" type="button" aria-label="Return to chat" tooltip={active?.kind === "shell" ? "Return to chat (Ctrl+`)" : undefined} className={actionClass}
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
            <Button variant="plain" type="button" aria-label="Refresh preview" className={actionClass}
              onClick={() => setPortRefresh((current) => ({ id: active.id, request: (current?.request ?? 0) + 1 }))}>
              <RefreshCw aria-hidden="true" className="h-3.5 w-3.5" />
              <span className="hidden md:inline">Refresh preview</span>
            </Button>
          )}
          {collapsed && (
            <Button variant="plain" type="button" aria-label="Settings" className={actionClass} onClick={() => setSettingsOpen(true)}>
              <Settings2 className="h-4 w-4" />
            </Button>
          )}
        </div>}
        {compactHeader && <div className="relative flex items-center gap-1" ref={mobileActionsRef}>
          {showReturnToChat && (
            <Button variant="plain" type="button" aria-label="Return to chat" className={actionClass}
              onClick={returnToSessionChat}>
              <MessageSquare className="h-4 w-4" />
            </Button>
          )}
          {active?.kind === "port" && (
            <Button variant="plain" type="button" aria-label="Refresh preview" className={actionClass}
              onClick={() => setPortRefresh((current) => ({ id: active.id, request: (current?.request ?? 0) + 1 }))}>
              <RefreshCw aria-hidden="true" className="h-4 w-4" />
            </Button>
          )}
          <Button variant="plain"
              type="button"
              aria-label="Workspace actions" aria-description={inboxUnread ? `${inboxUnread} unread in Inbox` : undefined}
              aria-expanded={mobileActionsOpen}
              className={`relative ${actionClass} ${mobileActionsOpen ? "bg-hover text-ink" : ""}`}
              onClick={() => {
                setSideChatsOpen(false);
                setMobileActionsOpen((open) => !open);
              }}
            >
              <MoreHorizontal className="h-4 w-4" />
              {(inboxUnread > 0 || showDiff || availableUpdate) && (
                <span aria-hidden="true" className={`absolute right-1 top-1 h-1.5 w-1.5 rounded-full ${inboxUnread > 0 || !showDiff ? "bg-brand" : "bg-pos"}`} />
              )}
          </Button>
          {mobileActionsOpen && (
            <div
              role="region"
              aria-label="Workspace actions menu"
              data-header-menu=""
              className="absolute right-0 top-full z-40 mt-1.5 max-h-[min(70dvh,32rem)] w-56 space-y-0.5 overflow-y-auto overscroll-contain rounded-menu border border-line-strong bg-panel p-1.5 text-xs shadow-xl"
            >
              <MobileQuotas />
              <InboxMenuItem onOpen={() => setMobileActionsOpen(false)} />
              {recapSessionId && <Button variant="plain" type="button"
                className={mobileActionClass} onClick={() => { setMobileActionsOpen(false); openSessionRecap(recapSessionId); }}>
                <span className="flex items-center gap-2"><BookOpen aria-hidden="true" className="h-3.5 w-3.5" />Since you were away</span>
              </Button>}
              {recapSessionId && <label className="flex min-h-11 cursor-pointer items-center justify-between gap-3 rounded-md px-2.5 hover:bg-hover">
                <span className="flex items-center gap-2"><ListCollapse aria-hidden="true" className="size-3.5" />Quiet</span>
                <Switch checked={quietChat} onChange={setQuietChat} />
              </label>}
              {sessionActionsVisible && <>
                {!sessionLoading && <OrchestratorPicker className="inline-flex w-full justify-between" />}
                {versionsSessionId && <Button variant="plain" className={`${mobileActionClass} min-h-11`}
                  onClick={() => { setMobileActionsOpen(false); openSessionVersions(versionsSessionId); }}>
                  <span className="flex items-center gap-2"><History className="size-3.5" />Saved versions</span>
                </Button>}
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
    <div ref={splitContainerRef} className="workspace-body flex min-h-0 min-w-0 flex-1 overflow-hidden">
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

function MobileQuotas() {
  const probes = useAppStore(s => s.probes);
  const remote = useAppStore(s => s.remoteAccess);
  const quotas = useAppStore(s => s.quotas);
  useEffect(() => {
    if (remote) void useAppStore.getState().refreshHarnessProbes().catch(() => undefined);
  }, [remote]);
  return <div className="border-b border-line px-2 py-1.5 text-ink-muted">
    {probes.filter(p => chatAdapterAvailable(p, remote)).map(p => {
      const q = quotas[p.adapter_id];
      const windows = q ? quotaWindows(q).flatMap(w => w.remaining_pct == null ? [] : [w.remaining_pct]) : [];
      const label = (q?.rate_limited_until ?? 0) > Date.now() ? "Paused" :
        windows.length ? Math.round(Math.min(...windows)) + "% left" : "Unavailable";
      return <div className="flex justify-between gap-2 py-0.5" key={p.adapter_id}>
        <span>{p.display_name}</span><span className="tabular-nums">{label}</span>
      </div>;
    })}
  </div>;
}
