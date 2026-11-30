import { useShallow } from "zustand/react/shallow";
import { useEffect, useState } from "react";
import { KeyRound, Loader2 } from "lucide-react";
import { ChatPane } from "./components/chat/ChatPane";
import { DesktopTitleBar } from "./components/common/DesktopTitleBar";
import { NotificationViewport } from "./components/common/NotificationViewport";
import { DiffReviewModal } from "./components/modals/DiffReviewModal";
import { FilePreviewModal } from "./components/modals/FilePreviewModal";
import { FolderPickerModal } from "./components/modals/FolderPickerModal";
import { MemoryModal } from "./components/modals/MemoryModal";
import { SettingsDialog } from "./components/modals/SettingsDialog";
import { Sidebar } from "./components/sidebar/Sidebar";
import { useAppStore, type StartupTask } from "./store/useAppStore";

const STARTUP_LABELS: Record<StartupTask, string> = {
  workspace: "Opening workspace",
  models: "Loading model choices",
  quota: "Checking subscription usage",
};

export function App() {
  return (
    <div className="flex h-dvh w-full flex-col overflow-hidden bg-app text-ink">
      <DesktopTitleBar />
      <AppContent />
      <NotificationViewport />
    </div>
  );
}

function AppContent() {
  const {
    authRequired,
    authenticated,
    bootstrapping,
    startupFailed,
    startupPhase,
    startupTasks,
    folderModalOpen,
    settingsOpen,
    memoryModalOpen,
    diffModalOpen,
    filePreview,
    setSettingsOpen,
    setFolderModalOpen,
    setMemoryModalOpen,
    setDiffModalOpen,
    setFilePreview,
    createAndSelectProject,
    toggleSidebar,
    init,
    authenticateWithToken,
  } = useAppStore(useShallow((state) => ({
    authRequired: state.authRequired,
    authenticated: state.authenticated,
    bootstrapping: state.bootstrapping,
    startupFailed: state.startupFailed,
    startupPhase: state.startupPhase,
    startupTasks: state.startupTasks,
    folderModalOpen: state.folderModalOpen,
    settingsOpen: state.settingsOpen,
    memoryModalOpen: state.memoryModalOpen,
    diffModalOpen: state.diffModalOpen,
    filePreview: state.filePreview,
    setSettingsOpen: state.setSettingsOpen,
    setFolderModalOpen: state.setFolderModalOpen,
    setMemoryModalOpen: state.setMemoryModalOpen,
    setDiffModalOpen: state.setDiffModalOpen,
    setFilePreview: state.setFilePreview,
    createAndSelectProject: state.createAndSelectProject,
    toggleSidebar: state.toggleSidebar,
    init: state.init,
    authenticateWithToken: state.authenticateWithToken,
  })));

  const [tokenInput, setTokenInput] = useState("");

  useEffect(() => {
    void init();
  }, [init]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || document.querySelector("dialog[open], [aria-modal=true]") ||
          (e.target instanceof Element && e.target.closest(".xterm"))) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "b") {
        e.preventDefault();
        toggleSidebar();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [toggleSidebar]);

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

  if (authRequired && !authenticated) {
    return (
      <div className="flex min-h-0 flex-1 items-center justify-center bg-app p-4">
        <form onSubmit={(event) => { event.preventDefault(); void authenticateWithToken(tokenInput.trim()); }}
          className="w-full max-w-sm rounded-2xl border border-line-strong bg-panel p-6 space-y-4 shadow-2xl">
          <div className="flex items-center gap-2 text-brand-ink">
            <KeyRound className="w-5 h-5" />
            <h1 className="text-base font-semibold text-ink">Remote Access Token</h1>
          </div>
          <p className="text-xs text-ink-muted leading-relaxed">
            Enter the pairing bearer token printed in the Meta-Harness server terminal.
          </p>
          <input
            type="password"
            value={tokenInput}
            onChange={(e) => setTokenInput(e.target.value)}
            placeholder="Paste access token..."
            className="w-full rounded-xl bg-inset border border-line focus:border-brand px-3 py-2 text-sm text-ink font-mono focus:outline-none"
          />
          <button
            type="submit"
            disabled={!tokenInput.trim()}
            className="w-full py-2.5 rounded-xl bg-brand hover:bg-brand-hover text-sm font-medium text-white transition-colors"
          >
            Connect
          </button>
        </form>
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {startupTasks.length > 0 && (
        <div role="status" className="flex shrink-0 items-center gap-2 border-b border-line bg-panel px-4 py-1.5 text-xs text-ink-muted">
          <Loader2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0 animate-spin text-brand-ink motion-reduce:animate-none" />
          <span>{startupTasks.map((task) => STARTUP_LABELS[task]).join(" · ")}</span>
        </div>
      )}

      <div className="flex-1 flex min-h-0">
        <Sidebar />
        <ChatPane />
      </div>

      {folderModalOpen && (
        <FolderPickerModal
          onClose={() => setFolderModalOpen(false)}
          onSelect={(path, signal) => createAndSelectProject(path, undefined, signal)}
        />
      )}
      {settingsOpen && <SettingsDialog onClose={() => setSettingsOpen(false)} />}
      {memoryModalOpen && <MemoryModal onClose={() => setMemoryModalOpen(false)} />}
      {diffModalOpen && <DiffReviewModal onClose={() => setDiffModalOpen(false)} />}
      {filePreview && (
        <FilePreviewModal key={JSON.stringify(filePreview)} {...filePreview} onClose={() => setFilePreview(null)} />
      )}
    </div>
  );
}
