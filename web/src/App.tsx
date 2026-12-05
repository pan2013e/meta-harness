import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { SignIn } from "./components/SignIn";
import { Loader2 } from "lucide-react";
import { ChatPane } from "./components/chat/ChatPane";
import { DesktopTitleBar } from "./components/common/DesktopTitleBar";
import { InputContextMenu } from "./components/common/InputContextMenu";
import { NotificationViewport } from "./components/common/NotificationViewport";
import { Sidebar } from "./components/sidebar/Sidebar";
import { useAppStore, type StartupTask } from "./store/useAppStore";
import { FileDownloadDialog } from "./components/common/FileDownload";
import { trackWorkspaceViewport } from "./components/common/workspaceViewport";
import { WorkspaceTabs } from "./components/common/WorkspaceTabs";

const DiffReviewModal = lazy(() => import("./components/modals/DiffReviewModal").then(m => ({ default: m.DiffReviewModal })));
const FolderPickerModal = lazy(() => import("./components/modals/FolderPickerModal").then(m => ({ default: m.FolderPickerModal })));
const MemoryModal = lazy(() => import("./components/modals/MemoryModal").then(m => ({ default: m.MemoryModal })));
const SettingsDialog = lazy(() => import("./components/modals/SettingsDialog").then(m => ({ default: m.SettingsDialog })));

const STARTUP_LABELS: Record<StartupTask, string> = {
  workspace: "Opening workspace",
  models: "Loading model choices",
  quota: "Checking subscription usage",
};
const DOCKED_SIDEBAR = "(min-width: 1024px)";

export function App() {
  return (
    <div className="app-frame flex w-full flex-col overflow-hidden bg-app text-ink">
      <DesktopTitleBar />
      <AppContent />
      <InputContextMenu />
      <NotificationViewport />
    </div>
  );
}

function AppContent() {
  useEffect(trackWorkspaceViewport, []);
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
  const drawerTrigger = useRef<HTMLElement | null>(null);
  const closeDrawer = useCallback(() => {
    setDrawerOpen(false);
    requestAnimationFrame(() => drawerTrigger.current?.focus());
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
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || document.querySelector("dialog[open], [aria-modal=true]") ||
          (e.target instanceof Element && e.target.closest(".xterm"))) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "b") {
        e.preventDefault();
        toggleNavigation();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [toggleNavigation]);

  if (bootstrapping) {
    return (
      <main className="grid min-h-0 flex-1 place-items-center bg-app px-4">
        <div role="status" className="min-w-60 rounded-2xl border border-line bg-panel px-7 py-6 text-center shadow-sm">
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

  if (authRequired && !authenticated) return <SignIn remote={remoteAccess} onConnected={init} />;

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {startupTasks.length > 0 && (
        <div role="status" className="flex shrink-0 items-center gap-2 border-b border-line bg-panel px-4 py-1.5 text-xs text-ink-muted">
          <Loader2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0 animate-spin text-brand-ink motion-reduce:animate-none" />
          <span>{startupTasks.map((task) => STARTUP_LABELS[task]).join(" · ")}</span>
        </div>
      )}

      <div className="relative isolate flex min-h-0 flex-1">
        {docked && <Sidebar />}
        {!docked && drawerOpen && (
          <>
            <button type="button" aria-label="Dismiss sidebar" tabIndex={-1}
              className="absolute inset-0 z-30 bg-black/45" onClick={closeDrawer} />
            <Sidebar drawer onClose={closeDrawer} onNavigate={closeDrawer} />
          </>
        )}
        <div className="flex min-h-0 min-w-0 flex-1 flex-col" inert={!docked && drawerOpen}>
          <WorkspaceTabs navigation={docked ? undefined : { collapsed: !drawerOpen, toggle: toggleNavigation }}>
            <ChatPane />
          </WorkspaceTabs>
        </div>
      </div>

      <FileDownloadDialog />
      <Suspense fallback={<div role="status" className="absolute right-4 top-14 z-50 rounded-lg border border-line bg-panel px-3 py-2 text-sm text-ink-muted shadow-lg">Opening panel…</div>}>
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
        {settingsOpen && <SettingsDialog onClose={() => setSettingsOpen(false)} />}
        {memoryModalOpen && <MemoryModal onClose={() => setMemoryModalOpen(false)} />}
        {diffModalOpen && <DiffReviewModal onClose={() => setDiffModalOpen(false)} />}
      </Suspense>
    </div>
  );
}
