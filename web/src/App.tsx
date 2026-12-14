import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { api } from "./api/client";
import { reportInAppError } from "./inAppNotifications";
import { ChatPane } from "./components/chat/ChatPane";
import { Loader2 } from "lucide-react";
import { DesktopTitleBar } from "./components/common/DesktopTitleBar";
import { InputContextMenu } from "./components/common/InputContextMenu";
import { useConfirmationQueue } from "./components/common/confirm";
import { NotificationViewport } from "./components/common/NotificationViewport";
import { Sidebar } from "./components/sidebar/Sidebar";
import { applyThemeToDom, useAppStore, type StartupTask } from "./store/useAppStore";
import { FileDownloadDialog } from "./components/common/FileDownload";
import { trackWorkspaceViewport } from "./components/common/workspaceViewport";
import { Inbox } from "./components/common/Inbox";
import { WorkspaceTabs } from "./components/common/WorkspaceTabs";

const QuickOpen = lazy(() => import("./components/modals/QuickOpen").then(({ QuickOpen }) => ({ default: QuickOpen })));
const ImportSessionModal = lazy(() => import("./components/modals/ImportSessionModal").then(({ ImportSessionModal }) => ({ default: ImportSessionModal })));
const CommandPalette = lazy(() => import("./components/modals/CommandPalette").then(({ CommandPalette }) => ({ default: CommandPalette })));
const KeyboardShortcutsModal = lazy(() => import("./components/modals/KeyboardShortcutsModal").then(({ KeyboardShortcutsModal }) => ({ default: KeyboardShortcutsModal })));
const DiffReviewModal = lazy(() => import("./components/modals/DiffReviewModal").then(m => ({ default: m.DiffReviewModal })));
const FolderPickerModal = lazy(() => import("./components/modals/FolderPickerModal").then(m => ({ default: m.FolderPickerModal })));
const MemoryModal = lazy(() => import("./components/modals/MemoryModal").then(m => ({ default: m.MemoryModal })));
const InterruptedGitDialog = lazy(() => import("./components/modals/InterruptedGitDialog").then(m => ({ default: m.InterruptedGitDialog })));
const SettingsDialog = lazy(() => import("./components/modals/SettingsDialog").then(m => ({ default: m.SettingsDialog })));
const SignIn = lazy(() => import("./components/SignIn").then(m => ({ default: m.SignIn })));
const ConfirmDialogViewport = lazy(() => import("./components/common/ConfirmDialog").then(m => ({ default: m.ConfirmDialogViewport })));
const PushNoticeDialog = lazy(() => import("./components/modals/PushNoticeDialog").then(m => ({ default: m.PushNoticeDialog })));

const STARTUP_LABELS: Record<StartupTask, string> = {
  workspace: "Opening workspace",
  models: "Loading model choices",
  quota: "Checking subscription usage",
};
const DOCKED_SIDEBAR = "(min-width: 1024px)";

export function App() {
  const checkMessageSpelling = useAppStore((state) => state.checkMessageSpelling);
  useEffect(() => {
    void window.metaHarnessDesktop?.setSpellCheck?.(checkMessageSpelling).catch(reportInAppError);
  }, [checkMessageSpelling]);
  const hasConfirmation = useConfirmationQueue(state => state.requests.length > 0);
  return (
    <div className="app-frame flex w-full flex-col overflow-hidden bg-app text-ink">
      <DesktopTitleBar />
      <AppContent />
      <InputContextMenu />
      <NotificationViewport />
      {hasConfirmation && <Suspense fallback={null}><ConfirmDialogViewport /></Suspense>}
    </div>
  );
}

function AppContent() {
  const importOpen = useAppStore((state) => state.importModalOpen);
  useEffect(trackWorkspaceViewport, []);
  useEffect(() => {
    if (!window.metaHarnessDesktop || window.metaHarnessDesktop.windowsStore) return;
    let current = true;
    const check = () => void api.checkForUpdate("desktop").then((result) => {
      if (current) useAppStore.setState({ availableUpdate: result.status === "available" ? result.latest_version ?? null : null });
    }).catch(() => undefined);
    const startup = window.setTimeout(check, 5_000);
    const daily = window.setInterval(check, 86_400_000);
    return () => { current = false; window.clearTimeout(startup); window.clearInterval(daily); };
  }, []);
  const wsStatus = useAppStore((state) => state.wsStatus);
  useEffect(() => {
    const desktop = window.metaHarnessDesktop;
    if (!desktop) return;
    const handle = desktop.onWorkspaceAction?.((action) => {
      const state = useAppStore.getState();
      if (action.type === "navigate") void state.openNotificationSession(action.sessionId).catch(reportInAppError);
      else if (action.type === "quick") void state.selectProject(null, null);
      else {
        const active = Object.values(state.sessionActivity).filter((item) => item.active_turn_count > 0);
        void Promise.all(active.map(({ session_id }) => api.cancelSession(session_id))).catch(reportInAppError);
      }
    });
    const sync = (state: ReturnType<typeof useAppStore.getState>, previous?: ReturnType<typeof useAppStore.getState>) => {
      if (state.sessionActivity === previous?.sessionActivity) return;
      const items = Object.values(state.sessionActivity);
      void desktop.setActivity?.(
        items.reduce((total, entry) => total + entry.active_turn_count, 0),
        items.reduce((total, entry) => total + entry.pending_permission_count + entry.pending_question_count, 0),
      ).catch(() => undefined);
    };
    sync(useAppStore.getState());
    const unsubscribe = useAppStore.subscribe(sync);
    return () => { handle?.(); unsubscribe(); };
  }, []);
  useEffect(() => {
    const media = window.matchMedia?.("(prefers-color-scheme: dark)");
    const update = () => {
      const { theme, systemDarkTheme } = useAppStore.getState();
      if (theme === "system") applyThemeToDom("system", systemDarkTheme);
    };
    media?.addEventListener("change", update);
    return () => media?.removeEventListener("change", update);
  }, []);
  const {
    authRequired,
    remoteAccess,
    authenticated,
    bootstrapping,
    startupFailed,
    startupPhase,
    startupTasks,
    folderModalOpen,
    projectPickerMode,
    settingsOpen,
    memoryModalOpen,
    diffModalOpen,
    setSettingsOpen,
    setFolderModalOpen,
    setMemoryModalOpen,
    setDiffModalOpen,
    createAndSelectProject,
    cloneAndSelectProject,
    openSshProject,
    toggleSidebar,
    init,
  } = useAppStore(useShallow((state) => ({
    authRequired: state.authRequired,
    remoteAccess: state.remoteAccess,
    authenticated: state.authenticated,
    bootstrapping: state.bootstrapping,
    startupFailed: state.startupFailed,
    startupPhase: state.startupPhase,
    startupTasks: state.startupTasks,
    folderModalOpen: state.folderModalOpen,
    projectPickerMode: state.projectPickerMode,
    settingsOpen: state.settingsOpen,
    memoryModalOpen: state.memoryModalOpen,
    diffModalOpen: state.diffModalOpen,
    setSettingsOpen: state.setSettingsOpen,
    setFolderModalOpen: state.setFolderModalOpen,
    setMemoryModalOpen: state.setMemoryModalOpen,
    setDiffModalOpen: state.setDiffModalOpen,
    createAndSelectProject: state.createAndSelectProject,
    cloneAndSelectProject: state.cloneAndSelectProject,
    openSshProject: state.openSshProject,
    toggleSidebar: state.toggleSidebar,
    init: state.init,
  })));

  const [docked, setDocked] = useState(() => window.matchMedia?.(DOCKED_SIDEBAR).matches ?? true);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const drawerVisible = !docked && drawerOpen && !settingsOpen;
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [quickOpenTarget, setQuickOpenTarget] = useState<{ kind: "session" | "project"; id: string } | null>(null);
  const [interruptedGit, setInterruptedGit] = useState<{ id: string; archived: boolean } | null>(null);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const drawerTrigger = useRef<HTMLElement | null>(null);
  const closeDrawer = useCallback(() => {
    setDrawerOpen(false);
    const trigger = drawerTrigger.current;
    requestAnimationFrame(() => {
      // A tap in the newly opened chat can already have focused its editor.
      if (document.activeElement === document.body) trigger?.focus();
    });
  }, []);
  const toggleNavigation = useCallback(() => {
    if (docked) toggleSidebar();
    else if (drawerOpen) closeDrawer();
    else {
      drawerTrigger.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setDrawerOpen(true);
    }
  }, [docked, drawerOpen, toggleSidebar, closeDrawer]);

  useEffect(() => {
    if (settingsOpen && drawerOpen) setDrawerOpen(false);
  }, [settingsOpen, drawerOpen]);

  useEffect(() => {
    const media = window.matchMedia?.(DOCKED_SIDEBAR);
    if (!media) return;
    const onChange = () => { setDocked(media.matches); setDrawerOpen(false); };
    const closeOnRotate = () => setDrawerOpen(false);
    media.addEventListener("change", onChange);
    window.addEventListener("orientationchange", closeOnRotate);
    return () => {
      media.removeEventListener("change", onChange);
      window.removeEventListener("orientationchange", closeOnRotate);
    };
  }, []);

  useEffect(() => {
    void init();
  }, [init]);

  useEffect(() => {
    function openLinkedSetting() {
      if (["#session-guidance", "#project-check-command"].includes(window.location.hash)) {
        setSettingsOpen(true);
      }
    }
    openLinkedSetting();
    window.addEventListener("hashchange", openLinkedSetting);
    return () => window.removeEventListener("hashchange", openLinkedSetting);
  }, [setSettingsOpen]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || document.querySelector("dialog[open], [aria-modal=true]") ||
          (e.target instanceof Element && e.target.closest(".xterm"))) return;
      if (bootstrapping || startupFailed || (authRequired && !authenticated)) return;
      const key = e.key.toLowerCase();
      if (e.isComposing || e.getModifierState("AltGraph")) return;
      const editable = e.target instanceof Element &&
        Boolean(e.target.closest("input, textarea, select, [contenteditable], .monaco-editor"));
      const command = (e.ctrlKey || e.metaKey) && !e.altKey;
      const modifier = command && !e.shiftKey;
      const altShortcut = e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && !editable;
      const state = useAppStore.getState();
      const desktop = Boolean(window.metaHarnessDesktop);
      if (modifier && key === "b") {
        e.preventDefault();
        toggleNavigation();
      } else if (modifier && key === "k") {
        e.preventDefault();
        setPaletteOpen(true);
      } else if (modifier && key === "p") {
        if (state.activeSession && state.activeSession.archived_at == null) {
          e.preventDefault();
          setQuickOpenTarget({ kind: "session", id: state.activeSession.id });
        } else {
          const project = state.projects.find((item) => item.id === state.activeProjectId);
          if (project && project.kind !== "ssh") {
            e.preventDefault();
            setQuickOpenTarget({ kind: "project", id: project.id });
          }
        }
      } else if (modifier && key === ",") {
        e.preventDefault();
        state.setSettingsOpen(true);
      } else if ((key === "n" && command && (e.shiftKey || desktop)) || (altShortcut && e.code === "KeyN")) {
        e.preventDefault();
        state.startSessionDraft();
      } else if (key === "w" && modifier && desktop && state.activeTabId) {
        e.preventDefault();
        state.closeTab(state.activeTabId);
      } else if (altShortcut && /^Digit[1-9]$/.test(e.code)) {
        const tab = state.workspaceTabs[Number(e.code.slice(-1)) - 1];
        if (!tab) return;
        e.preventDefault();
        void state.activateTab(tab.id);
      } else if (key === "?" && !editable && !e.altKey && !e.ctrlKey && !e.metaKey) {
        e.preventDefault();
        setShortcutsOpen(true);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [authenticated, authRequired, bootstrapping, startupFailed, toggleNavigation]);

  if (bootstrapping) {
    return (
      <main className="grid min-h-0 flex-1 place-items-center bg-app px-4">
        <div role="status" aria-label="Workspace startup" className="min-w-60 rounded-2xl border border-line bg-panel px-7 py-6 text-center shadow-sm">
          <img src="/meta-harness.svg" alt="" className="mx-auto mb-3 h-11 w-11" />
          <h1 className="font-semibold text-ink">Meta-Harness</h1>
          <p className="mt-2 flex items-center justify-center gap-2 text-xs text-ink-muted">
            <Loader2 aria-hidden="true" className="h-3.5 w-3.5 animate-spin text-brand-ink motion-reduce:animate-none" />
            {startupPhase === "connecting" ? "Connecting to the server" : "Checking harnesses and projects"}
          </p>
        </div>
      </main>
    );
  }

  if (startupFailed) {
    return (
      <main className="grid min-h-0 flex-1 place-items-center">
        <div role="alert" className="space-y-3 rounded-lg border border-line bg-panel p-5">
          <p>Could not load Meta-Harness.</p>
          <button type="button" className="settings-button" onClick={() => void init()}>Retry</button>
        </div>
      </main>
    );
  }

  if (authRequired && !authenticated) {
    return <div className="flex min-h-0 flex-1 flex-col pt-[var(--mh-safe-area-top)] pr-[var(--mh-safe-area-right)] pb-[var(--mh-safe-area-bottom)] pl-[var(--mh-safe-area-left)]">
      <Suspense fallback={null}><SignIn remote={remoteAccess} onConnected={init} /></Suspense>
    </div>;
  }

  const showConnectionStatus = wsStatus === "disconnected" || (wsStatus === "connecting" && !startupTasks.length);
  return (
    <div className="relative isolate flex min-h-0 flex-1 flex-col overflow-hidden">
      {(startupTasks.length > 0 || showConnectionStatus) && (
        <div className="workspace-status shrink-0 bg-panel" inert={drawerVisible}>
          {startupTasks.length > 0 && (
            <div role="status" aria-label="Workspace startup" className="flex items-center gap-2 border-b border-line bg-panel px-4 py-1.5 text-xs text-ink-muted">
              <Loader2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0 animate-spin text-brand-ink motion-reduce:animate-none" />
              <span>{startupTasks.map((task) => STARTUP_LABELS[task]).join(" · ")}</span>
            </div>
          )}
          {showConnectionStatus && <div role="status" aria-label="Live connection" className="workspace-connection-status flex items-center justify-center gap-2 border-b border-line bg-warn-soft px-3 py-1 text-xs text-warn">
            <span>{wsStatus === "connecting" ? "Connecting to live updates…" : "Live updates disconnected."}</span>
            {wsStatus === "disconnected" && <button type="button" className="rounded-md px-2 py-1 underline"
              onClick={() => useAppStore.getState().wsClient?.reconnectNow()}>Reconnect now</button>}
          </div>}
        </div>
      )}
      <a href="#workspace-main" onClick={(event) => {
        const main = document.getElementById("workspace-main");
        if (!main || main.inert) return;
        event.preventDefault();
        main.focus();
      }} className="sr-only focus:not-sr-only focus:absolute focus:left-2 focus:top-2 focus:z-50 focus:rounded-sm focus:bg-panel focus:px-3 focus:py-2">
        Skip to main content
      </a>
      <div className="workspace-surface relative isolate flex min-h-0 flex-1 bg-app">
        {docked && <Sidebar onOpenInterruptedGit={setInterruptedGit} />}
        <div id="workspace-main" tabIndex={-1} className="isolate flex min-h-0 min-w-0 flex-1 flex-col" inert={drawerVisible}>
          <WorkspaceTabs navigation={docked ? undefined : { collapsed: !drawerVisible, toggle: toggleNavigation }}>
            <ChatPane />
          </WorkspaceTabs>
        </div>
      </div>
      {drawerVisible && (
        <>
          <button type="button" aria-label="Dismiss sidebar" tabIndex={-1}
            className="workspace-scrim absolute inset-0 z-30 bg-black/45" onClick={closeDrawer} />
          <Sidebar drawer onClose={closeDrawer} onNavigate={closeDrawer} onOpenInterruptedGit={setInterruptedGit} />
        </>
      )}

      <Inbox />
      <Suspense fallback={null}>
        {interruptedGit && <InterruptedGitDialog session={interruptedGit.id} archived={interruptedGit.archived} onClose={() => setInterruptedGit(null)} />}
        {importOpen && <ImportSessionModal onClose={() => useAppStore.getState().setImportModalOpen(false)} />}
        {quickOpenTarget && <QuickOpen target={quickOpenTarget} onClose={() => setQuickOpenTarget(null)} />}
        {paletteOpen && (
          <CommandPalette
            onClose={() => setPaletteOpen(false)}
            onOpenShortcuts={() => {
              setPaletteOpen(false);
              setShortcutsOpen(true);
            }}
          />
        )}
        {shortcutsOpen && <KeyboardShortcutsModal onClose={() => setShortcutsOpen(false)} />}
      </Suspense>
      <FileDownloadDialog />
      {remoteAccess && !startupTasks.includes("workspace") && <Suspense fallback={null}><PushNoticeDialog /></Suspense>}
      <Suspense fallback={<div role="status" className="absolute right-4 top-14 z-50 rounded-md border border-line bg-panel px-3 py-2 text-sm text-ink-muted shadow-lg">Opening panel…</div>}>
        {folderModalOpen && (
          <FolderPickerModal
            key={projectPickerMode}
            initialMode={projectPickerMode}
            onClose={() => setFolderModalOpen(false)}
            onSelect={(path, signal) => createAndSelectProject(path, undefined, signal)}
            onClone={cloneAndSelectProject}
            onOpenSsh={openSshProject}
          />
        )}
        {settingsOpen && (
          <SettingsDialog
            onClose={() => setSettingsOpen(false)}
            onOpenShortcuts={() => {
              setSettingsOpen(false);
              setShortcutsOpen(true);
            }}
          />
        )}
        {memoryModalOpen && <MemoryModal onClose={() => setMemoryModalOpen(false)} />}
        {diffModalOpen && <DiffReviewModal onClose={() => setDiffModalOpen(false)} />}
      </Suspense>
    </div>
  );
}
