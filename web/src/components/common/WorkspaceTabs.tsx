import { groupTabs } from "../../store/tabGroups";
import { Switch } from "./FormControls";
import { OrchestratorPicker } from "./OrchestratorPicker";
import { quotaWindows } from "./Badges";
import { Button } from "./Button";
import { useContextMenu } from "./ContextMenu";
import { SessionActivityBadge } from "./SessionActivityBadge";
import { lazy, Suspense, useEffect, useRef, useState, type ReactNode } from "react";
import { Check, ChevronDown, Activity, Columns2, FileCode2, GitMerge, Globe, History, LayoutTemplate, Loader2, MessageCircle, MessageSquare, MoreHorizontal, PanelLeftOpen, RefreshCw, Search, Settings2, Terminal, ListCollapse, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { PortPreview } from "./PortPreview";
import { chatAdapterAvailable, useAppStore } from "../../store/useAppStore";
import { sketchboardTitle } from "../../sketchboardLinks";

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
    allTabs, activeId, activateTab, closeTab, openShellTab, activeProjectId, activeSession, sessionLoading,
    pendingTitle, projectName, members, sessionDiff,
    whiteboardSplitOpen, whiteboardSplitWidthPct, setWhiteboardSplitWidthPct, splitWorkspaceTabId, setWorkspaceSplit,
    toggleWhiteboardWorkspace, activeWhiteboard, whiteboards,
    setSettingsOpen, setDiffModalOpen, dockedCollapsed, toggleSidebar,
  } = useAppStore(useShallow((state) => ({
    allTabs: state.workspaceTabs,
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
    whiteboardSplitOpen: state.whiteboardSplitOpen,
    splitWorkspaceTabId: state.splitWorkspaceTabId,
    setWorkspaceSplit: state.setWorkspaceSplit,
    whiteboardSplitWidthPct: state.whiteboardSplitWidthPct,
    setWhiteboardSplitWidthPct: state.setWhiteboardSplitWidthPct,
    toggleWhiteboardWorkspace: state.toggleWhiteboardWorkspace,
    activeWhiteboard: state.activeWhiteboard,
    whiteboards: state.whiteboards,
    setSettingsOpen: state.setSettingsOpen,
    setDiffModalOpen: state.setDiffModalOpen,
    dockedCollapsed: state.sidebarCollapsed,
    toggleSidebar: state.toggleSidebar,
  })));
  const tabs = useAppStore(useShallow(groupTabs));
  const quietChat = useAppStore(state => state.quietChat);
  const setQuietChat = useAppStore(state => state.setQuietChat);
  const active = tabs.find(({ id }) => id === activeId);

  const [portRefresh, setPortRefresh] = useState<{ id: string; request: number } | null>(null);
  const [wideViewport, setWideViewport] = useState(() => (typeof window !== "undefined" ? window.innerWidth >= 1024 : true));
  const [compactHeader, setCompactHeader] = useState(() => (typeof window !== "undefined" ? window.innerWidth < 640 : false));
  const [actionsOpen, setActionsOpen] = useState(false);
  const [versionTarget, setVersionTarget] = useState<SessionVersionsTarget>();
  useEffect(() => {
    const open = (event: Event) => setVersionTarget((event as CustomEvent<SessionVersionsTarget>).detail);
    window.addEventListener(OPEN_SESSION_VERSIONS, open);
    return () => window.removeEventListener(OPEN_SESSION_VERSIONS, open);
  }, []);
  const versionsSessionId = sessionLoading || !activeSession?.integration_branch
    ? undefined : activeSession.id;
  const [sideChatsOpen, setSideChatsOpen] = useState(false);
  const actionsTrigger = useRef<HTMLButtonElement>(null);
  const actionsRef = useRef<HTMLDivElement>(null);
  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const selectedTab = useRef<HTMLButtonElement>(null);
  const tabStrip = useRef<HTMLElement>(null);
  useEffect(() => {
    const onResize = () => {
      const compact = window.innerWidth < 640;
      setWideViewport(window.innerWidth >= 1024);
      setCompactHeader(compact);
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);
  useEffect(() => { setActionsOpen(false); setSideChatsOpen(false); }, [activeId, compactHeader]);
  useEffect(() => {
    if (!actionsOpen) return;
    const dismissOutside = (event: Event) => {
      if (event.target instanceof Element && event.target.closest(".action-menu")) return;
      if (event.target instanceof Node && !actionsRef.current?.contains(event.target)) {
        setActionsOpen(false);
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) {
        setActionsOpen(false);
        actionsTrigger.current?.focus();
      }
    };
    document.addEventListener("pointerdown", dismissOutside);
    document.addEventListener("focusin", dismissOutside);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", dismissOutside);
      document.removeEventListener("focusin", dismissOutside);
      document.removeEventListener("keydown", onKey);
    };
  }, [actionsOpen]);
  const [tabsOverflow, setTabsOverflow] = useState(false);
  const tabMenu = useContextMenu("Open workspace tabs");
  useEffect(() => {
    const strip = tabStrip.current;
    if (!strip || compactHeader) return;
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
  }, [active?.id, tabs.length, compactHeader]);
  const chatVisible = !active || active.kind === "session" || active.kind === "draft";
  const showTitle = chatVisible && tabs.length <= 1;
  const visibleChatId = active?.kind === "side" ? active.sideId : chatVisible && !sessionLoading ? activeSession?.id : undefined;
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
  const sketchboardLabel = whiteboardCardCount > 0 ? `Sketchboard ${whiteboardCardCount}` : "Sketchboard";
  const attentionCount = useAppStore(state => state.attentionChats.length);
  const sidebarDot = (collapsed || navigation) && attentionCount > 0;

  return <>
    {versionTarget && <Suspense fallback={null}>
      <VersionHistory key={`${versionTarget.sessionId}:${versionTarget.revision ?? ""}`}
        target={versionTarget} onClose={() => setVersionTarget(undefined)} />
    </Suspense>}
    <header role="banner" className={`workspace-header workspace-main-header relative z-40 gap-1.5 ${showTitle ? "sm:bg-app sm:border-b-0" : ""}`}>
      <h1 className="sr-only">Meta-Harness</h1>
      {(collapsed || navigation) && (
        <Button variant="plain" type="button" className={`relative ${actionClass}`} aria-label="Toggle sidebar" aria-expanded={!collapsed}
          aria-description={sidebarDot ? `${attentionCount} needing attention` : undefined}
          tooltip="Toggle sidebar (Ctrl+B)" onClick={navigation?.toggle ?? toggleSidebar}>
          <PanelLeftOpen className="h-4 w-4" />
          {sidebarDot && <span aria-hidden="true" className="absolute right-1 top-1 size-1.5 rounded-full bg-brand" />}
        </Button>
      )}
      <nav ref={tabStrip} aria-label="Open tabs" className={compactHeader ? "min-w-0 flex-1" : "workspace-tab-strip flex min-w-0 flex-1 items-center gap-1 overflow-x-auto pl-0.5 pr-4 py-1"}>
        {showTitle ? (
          <h2 aria-current="page" className="min-w-0 truncate px-2 text-sm font-medium text-ink">
            {pendingTitle ?? active?.title ?? activeSession?.title ?? projectName ?? "Quick Sessions"}
          </h2>
        ) : compactHeader ? <CompactTabs /> : tabs.map((tab) => {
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
              className={`group/tab flex max-w-52 shrink-0 items-center rounded-md transition-colors ${selected ? "bg-elevated font-medium text-ink" : "text-ink-muted hover:bg-hover hover:text-ink-soft"}`}>
              <Button variant="plain" type="button" ref={selected ? selectedTab : undefined} tooltip={title} aria-label={title} aria-current={selected ? "page" : undefined}
                aria-busy={loading || undefined}
                className="flex h-7 min-w-0 items-center gap-1.5 pl-2 pr-1 text-xs"
                onClick={() => void activateTab(tab.id)}>
                <Icon aria-hidden="true" className={`h-3.5 w-3.5 shrink-0 ${loading ? "motion-safe:animate-spin" : selected ? "text-brand-ink" : ""}`} />
                <span className="truncate">{title}{(tab.kind === "file" && tab.dirty) || (tab.kind === "diff" && tab.draft) ? " •" : ""}</span>
              </Button>
              {(tab.kind === "session" || tab.kind === "side") &&
                <SessionActivityBadge sessionId={tab.kind === "side" ? tab.sideId : tab.sessionId} />}
              <Button variant="plain" type="button" aria-label={`Close ${title} tab`} onClick={() => closeTab(tab.id)}
                className={`mr-0.5 grid size-6 shrink-0 place-items-center text-ink-muted transition-opacity hover:bg-hover hover:text-ink ${selected ? "" : "pointer-fine:opacity-0 group-hover/tab:opacity-100 group-focus-within/tab:opacity-100"}`}>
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
          tabMenu.openMenu({ x: rect.left, y: Math.max(rect.bottom, headerBottom) + 4, anchor, toggleOnAnchor: true, keyboard: event.detail === 0 }, tabs.map(tab => ({
            label: tab.kind === "whiteboard" ? sketchboardTitle(tab.title) : tab.title,
            icon: TAB_ICONS[tab.kind],
            action: () => { void activateTab(tab.id); },
          })));
        }}>
        <MoreHorizontal className="size-4" />
      </Button>}
      {tabMenu.contextMenu}
      <div className="relative z-10 flex shrink-0 items-center gap-1 bg-inherit pl-2">
        {!compactHeader && <div className="flex items-center gap-1">
          {availableUpdate && <Button variant="plain" type="button" className={actionClass} tooltip={`Update ${availableUpdate} available`}
            onClick={() => { const state = useAppStore.getState(); state.setSettingsSection("about"); state.setSettingsOpen(true); }}>
            Update available
          </Button>}
          {sessionActionsVisible && <>
            {showDiff && (
              <Button variant="plain" type="button" aria-label={activeSession?.project_id != null ? "Review & Promote" : "Review Diff"}
                tooltip={activeSession?.project_id != null ? "Review and promote changes" : "Review changes"}
                className="inline-flex h-7 items-center gap-1.5 rounded-md px-2 text-xs font-medium tabular-nums hover:bg-hover"
                onClick={() => setDiffModalOpen(true)}>
                <span className="text-pos">+{stat?.insertions ?? 0}</span>
                <span className="text-neg">−{stat?.deletions ?? 0}</span>
              </Button>
            )}
            {activeSession && activeSession.archived_at == null && !sessionLoading && (
              <Button variant="plain" type="button" aria-label="Open shell" tooltip="Open shell (Ctrl+`)" className={actionClass} onPointerEnter={warmTerminal} onFocus={warmTerminal} onClick={openShellTab}>
                <Terminal className="size-4" />
              </Button>
            )}
            {chatVisible && showWhiteboardButton && (
              <Button variant="plain" type="button" aria-label={sketchboardLabel} aria-pressed={showBoardSplit} tooltip="Open Sketchboard"
                className={`${actionClass} ${showBoardSplit ? "bg-brand-soft text-brand-ink" : ""}`}
                onClick={() => void toggleWhiteboardWorkspace()}>
                <LayoutTemplate className="size-4" />
                {whiteboardCardCount > 0 && <span className="text-2xs tabular-nums text-ink-muted">{` ${whiteboardCardCount}`}</span>}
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
        {(compactHeader || sessionActionsVisible || visibleChatId) && <div className="relative flex items-center gap-1" ref={actionsRef}>
          {compactHeader && showReturnToChat && (
            <Button variant="plain" type="button" aria-label="Return to chat" className={actionClass}
              onClick={returnToSessionChat}>
              <MessageSquare className="h-4 w-4" />
            </Button>
          )}
          {compactHeader && active?.kind === "port" && (
            <Button variant="plain" type="button" aria-label="Refresh preview" className={actionClass}
              onClick={() => setPortRefresh((current) => ({ id: active.id, request: (current?.request ?? 0) + 1 }))}>
              <RefreshCw aria-hidden="true" className="h-4 w-4" />
            </Button>
          )}
          <Button variant="plain"
              type="button"
              ref={actionsTrigger}
              aria-label={compactHeader ? "Workspace actions" : "Session actions"}
              tooltip={compactHeader ? undefined : "Session actions"}
              aria-expanded={actionsOpen}
              className={`relative ${actionClass} ${actionsOpen ? "bg-hover text-ink" : ""}`}
              onClick={() => {
                setSideChatsOpen(false);
                setActionsOpen((open) => !open);
              }}
            >
              <MoreHorizontal className="h-4 w-4" />
              {compactHeader && (showDiff || availableUpdate) && (
                <span aria-hidden="true" className={`absolute right-1 top-1 h-1.5 w-1.5 rounded-full ${!showDiff ? "bg-brand" : "bg-pos"}`} />
              )}
          </Button>
          {actionsOpen && (
            <div
              role="region"
              aria-label={compactHeader ? "Workspace actions menu" : "Session actions menu"}
              data-header-menu=""
              className="absolute right-0 top-full z-40 mt-1.5 max-h-[min(70dvh,32rem)] w-56 space-y-0.5 overflow-y-auto overscroll-contain rounded-menu border border-line-strong bg-panel p-1.5 text-xs shadow-xl"
            >
              {compactHeader && <MobileQuotas />}
              {sessionActionsVisible && !sessionLoading && <OrchestratorPicker showLabel />}
              {visibleChatId && <label className="workspace-action cursor-pointer">
                <span className="workspace-action-label"><ListCollapse aria-hidden="true" />Quiet updates</span>
                <Switch checked={quietChat} onChange={setQuietChat} />
              </label>}
              {visibleChatId && <Button variant="plain" className="workspace-action"
                onClick={() => {
                  setActionsOpen(false);
                  window.dispatchEvent(new CustomEvent("mh-search-chat", { detail: visibleChatId }));
                }}>
                <span className="workspace-action-label"><Search aria-hidden="true" />Search chat</span>
              </Button>}
              {sessionActionsVisible && versionsSessionId && <Button variant="plain" className="workspace-action"
                onClick={() => { setActionsOpen(false); openSessionVersions(versionsSessionId); }}>
                <span className="workspace-action-label"><History />Saved versions</span>
              </Button>}
              {compactHeader && sessionActionsVisible && <>
                {showDiff && (
                  <Button variant="plain"
                    type="button"
                    aria-label={activeSession?.project_id != null ? "Review & Promote" : "Review Diff"}
                    className="workspace-action"
                    onClick={() => { setActionsOpen(false); setDiffModalOpen(true); }}
                  >
                    <span className="workspace-action-label"><GitMerge />{activeSession?.project_id != null ? "Review & Promote" : "Review Diff"}</span>
                    <span className="whitespace-nowrap tabular-nums"><span className="text-pos">+{stat?.insertions ?? 0}</span> <span className="text-neg">−{stat?.deletions ?? 0}</span></span>
                  </Button>
                )}
                {activeSession && activeSession.archived_at == null && !sessionLoading && (
                  <Button variant="plain"
                    type="button"
                    aria-label="Open shell"
                    className="workspace-action"
                    onClick={() => { setActionsOpen(false); openShellTab(); }}
                  >
                    <span className="workspace-action-label"><Terminal />Shell</span>
                  </Button>
                )}
                {chatVisible && showWhiteboardButton && (
                  <Button variant="plain"
                    type="button"
                    aria-label={sketchboardLabel}
                    aria-pressed={showBoardSplit}
                    className="workspace-action"
                    onClick={() => { setActionsOpen(false); void toggleWhiteboardWorkspace(); }}
                  >
                    <span className="workspace-action-label"><LayoutTemplate />Sketchboard</span>
                    {whiteboardCardCount > 0 && <span className="text-xs tabular-nums text-ink-muted">{` ${whiteboardCardCount}`}</span>}
                  </Button>
                )}
                {activeSession && !sessionLoading && (
                  <Button variant="plain"
                    type="button"
                    aria-label="Side chats"
                    className="workspace-action"
                    onClick={() => { setActionsOpen(false); setSideChatsOpen(true); }}
                  >
                    <span className="workspace-action-label"><MessageCircle />Side chats</span>
                  </Button>
                )}
              </>}
              {compactHeader && availableUpdate && (
                <Button variant="plain"
                  type="button"
                  className="workspace-action"
                  onClick={() => {
                    setActionsOpen(false);
                    const state = useAppStore.getState();
                    state.setSettingsSection("about");
                    state.setSettingsOpen(true);
                  }}
                >
                  <span className="workspace-action-label"><RefreshCw />Update available</span>
                </Button>
              )}
              {compactHeader && collapsed && (
                <Button variant="plain"
                  type="button"
                  aria-label="Settings"
                  className="workspace-action"
                  onClick={() => { setActionsOpen(false); setSettingsOpen(true); }}
                >
                  <span className="workspace-action-label"><Settings2 />Settings</span>
                </Button>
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
    {allTabs.map((tab) => {
      if (tab.kind === "session" || tab.kind === "draft") return null;
      const docked = showExternalSplit && tab.id === splitWorkspaceTabId;
      const visible = tab.id === activeId || docked;
      return (
        <section key={tab.id} hidden={!visible} style={docked ? { width: `${whiteboardSplitWidthPct}%` } : undefined}
          className={docked ? "flex min-h-0 min-w-[320px] shrink-0 flex-col border-l border-line" : visible ? "flex min-h-0 min-w-0 flex-1 flex-col" : "hidden"}>
          {docked && <div className="flex items-center justify-between gap-2 border-b border-line px-2 py-1">
            <span className="min-w-0 truncate text-xs text-ink-soft">{tab.title}{(tab.kind === "file" && tab.dirty) || (tab.kind === "diff" && tab.draft) ? " •" : ""}</span>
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
          {tab.kind === "whiteboard" && visible && (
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

function CompactTabs() {
  const tabs = useAppStore(useShallow(groupTabs));
  const { activeId, activateTab, closeTab } = useAppStore(useShallow(state => ({
    activeId: state.activeTabId,
    activateTab: state.activateTab, closeTab: state.closeTab,
  })));
  const current = tabs.find(tab => tab.id === activeId) ?? tabs[0];
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const dismiss = () => {
    setOpen(false);
    trigger.current?.focus({ preventScroll: true });
  };
  useEffect(() => {
    if (!open) return;
    root.current?.querySelector('[aria-current="page"]')?.scrollIntoView({ block: "nearest" });
    const outside = (event: Event) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) {
        event.preventDefault();
        dismiss();
      }
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);
  if (!current) return null;
  const title = (tab: typeof current) => tab.kind === "whiteboard" ? sketchboardTitle(tab.title) : tab.title;
  const dirty = (tab: typeof current) => (tab.kind === "file" && tab.dirty) || (tab.kind === "diff" && tab.draft);
  const Icon = TAB_ICONS[current.kind];
  if (tabs.length === 1) return <div className="flex items-center">
    <h2 aria-current="page" className="truncate text-sm font-medium">{title(current)}{dirty(current) && " •"}</h2>
    <Button variant="plain" aria-label={`Close ${title(current)} tab`} className="grid shrink-0 place-items-center text-ink-muted" onClick={() => void closeTab(current.id)}>
      <X className="size-4" />
    </Button>
  </div>;
  return <div ref={root}>
    <Button ref={trigger} variant="plain"
      aria-expanded={open} aria-controls={open ? "compact-tabs" : undefined}
      className="flex max-w-full items-center gap-1.5 px-1 font-medium text-ink hover:bg-hover"
      onClick={() => setOpen(value => !value)}>
      <span className="sr-only">Open tabs, </span>
      <Icon aria-hidden="true" className="size-4 shrink-0 text-ink-muted" />
      <span className="truncate">{title(current)}</span>
      {dirty(current) && <span aria-label="Unsaved">•</span>}
      <span className="rounded bg-inset px-1.5 text-xs tabular-nums text-ink-muted">{tabs.length}<span className="sr-only"> tabs</span></span>
      <ChevronDown className="size-3.5 shrink-0 text-ink-muted" />
    </Button>
    {open && <section id="compact-tabs" aria-label="Open tabs" data-header-menu=""
      className="absolute inset-x-3 top-full z-30 mt-1 max-h-[65dvh] overflow-y-auto overscroll-contain rounded-menu bg-elevated p-1 shadow-xl ring-1 ring-line-strong">
      <h2 className="px-3 py-1.5 text-xs font-medium text-ink-muted">Open tabs</h2>
      {tabs.map(tab => {
        const TabIcon = TAB_ICONS[tab.kind];
        const selected = tab.id === current.id;
        return <div key={tab.id} className={`flex items-center rounded-md ${selected ? "bg-hover text-ink" : "text-ink-soft"}`}>
          <Button variant="plain" aria-label={title(tab)} aria-current={selected ? "page" : undefined}
            className="flex min-w-0 flex-1 items-center gap-2 px-3 text-left hover:bg-hover"
            onClick={() => { dismiss(); void activateTab(tab.id); }}>
            <TabIcon className="size-4 shrink-0 text-ink-muted" />
            <span className="flex-1 truncate">{title(tab)}{dirty(tab) && " •"}</span>
            {selected && <Check className="size-4 shrink-0 text-brand-ink" />}
          </Button>
          <Button variant="plain" aria-label={`Close ${title(tab)} tab`} className="grid size-11 shrink-0 place-items-center text-ink-muted hover:bg-hover"
            onClick={() => { dismiss(); void closeTab(tab.id); }}>
            <X className="size-4" />
          </Button>
        </div>;
      })}
    </section>}
  </div>;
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
