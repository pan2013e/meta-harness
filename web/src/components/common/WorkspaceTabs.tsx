import { useState, type ReactNode } from "react";
import { ExternalLink, FileCode2, Globe, MessageSquare, PanelLeftOpen, Plus, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import { FilePreview } from "../modals/FilePreviewModal";

export function WorkspaceTabs({ children, navigation }: { children: ReactNode; navigation?: () => void }) {
  const { tabs, activeId, activateTab, closeTab, openWebTab } = useAppStore(useShallow((state) => ({
    tabs: state.workspaceTabs,
    activeId: state.activeTabId,
    activateTab: state.activateTab,
    closeTab: state.closeTab,
    openWebTab: state.openWebTab,
  })));
  const [newPage, setNewPage] = useState(false);
  const [address, setAddress] = useState("");
  const active = tabs.find(({ id }) => id === activeId);
  const auxiliary = active?.kind === "file" || active?.kind === "web";

  return <>
    <div className="flex shrink-0 items-center border-b border-line bg-panel pr-2">
      {auxiliary && navigation && <button type="button" className="p-2 text-ink-muted hover:text-ink"
        aria-label="Open sidebar" onClick={navigation}><PanelLeftOpen className="h-4 w-4" /></button>}
      <nav aria-label="Open tabs" className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto px-1.5 py-1">
        {tabs.map((tab) => {
          const Icon = tab.kind === "session" ? MessageSquare : tab.kind === "file" ? FileCode2 : Globe;
          return (
            <div key={tab.id}
              className={`flex max-w-52 shrink-0 items-center rounded-md ${tab.id === activeId ? "bg-brand-soft text-ink" : "text-ink-muted hover:bg-hover"}`}>
              <button type="button" title={tab.title} aria-current={tab.id === activeId ? "page" : undefined}
                className="flex min-w-0 items-center gap-1.5 py-1.5 pl-2 pr-1 text-xs" onClick={() => void activateTab(tab.id)}>
                <Icon className="h-3.5 w-3.5 shrink-0" />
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
      <button type="button" aria-label="New web tab" aria-expanded={newPage} onClick={() => setNewPage(!newPage)}
        className="rounded-md p-1.5 text-ink-muted hover:bg-hover hover:text-ink">
        <Plus className="h-4 w-4" />
      </button>
    </div>
    {newPage && <form className="flex shrink-0 items-center gap-2 border-b border-line bg-panel px-3 py-2"
      onSubmit={(event) => {
        event.preventDefault();
        try {
          openWebTab(address.trim());
          setNewPage(false);
          setAddress("");
        } catch (error) {
          reportInAppError(error);
        }
      }}>
      <input autoFocus aria-label="Web address" type="url" required placeholder="https://example.com"
        className="min-w-0 flex-1 rounded-md border border-line bg-inset px-2.5 py-1.5 text-xs"
        value={address} onChange={(event) => setAddress(event.currentTarget.value)} />
      <button type="submit" className="settings-button">Open</button>
    </form>}
    <div className={auxiliary ? "hidden" : "flex min-h-0 flex-1"}>{children}</div>
    {tabs.map((tab) => {
      if (tab.kind === "session") return null;
      return (
        <section key={tab.id} className={tab.id === activeId ? "flex min-h-0 flex-1 flex-col" : "hidden"}>
          {tab.kind === "file" ? <FilePreview sessionId={tab.sessionId} path={tab.path} /> : <>
            <header className="flex items-center gap-3 border-b border-line px-3 py-1.5 text-xs text-ink-muted">
              <span className="min-w-0 flex-1 truncate" title={tab.url}>{tab.url}</span>
              <a href={tab.url} target="_blank" rel="noopener noreferrer" className="inline-flex shrink-0 items-center gap-1.5 text-brand-ink">
                <ExternalLink className="h-3.5 w-3.5" /> Open in browser
              </a>
            </header>
            <iframe title={tab.title} src={tab.url} sandbox="allow-scripts" referrerPolicy="no-referrer"
              className="min-h-0 w-full flex-1 border-0 bg-white" />
          </>}
        </section>
      );
    })}
  </>;
}
