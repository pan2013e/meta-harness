import { useShallow } from "zustand/react/shallow";
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { PromptEcho } from "./promptEcho";
import { LoadingRows } from "../common/LoadingRows";
import type { Terminal as XTerm } from "@xterm/xterm";
import { Clipboard, Copy, Plus, X } from "lucide-react";
import { ptyWsUrl } from "../../api/client";
import { copyPlainText, readClipboard } from "../../desktop";
import { reportInAppError } from "../../inAppNotifications";
import { useAppStore } from "../../store/useAppStore";
import type { SessionMember, ThemeId } from "../../types/api";
import { contextMenuLocation, useContextMenu } from "../common/ContextMenu";
import { terminalDirectory, workspacePathLabel } from "./terminalPaths";

interface TerminalTab {
  id: string;
  label: string;
  target: string | null;
  status: "connecting" | "open" | "closed";
  cwd?: string;
}

function getXtermTheme(theme: ThemeId) {
  if (theme === "daylight") {
    return {
      background: "#f8fafc",
      foreground: "#0f172a",
      cursor: "#4338ca",
      selectionBackground: "rgba(79, 70, 229, 0.22)",
    };
  }
  if (theme === "tokyo-night") {
    return {
      background: "#12131c",
      foreground: "#c8d3f5",
      cursor: "#7aa2f7",
      selectionBackground: "rgba(122, 162, 247, 0.26)",
    };
  }
  if (theme === "catppuccin") {
    return {
      background: "#11111b",
      foreground: "#cdd6f4",
      cursor: "#cba6f7",
      selectionBackground: "rgba(203, 166, 247, 0.24)",
    };
  }
  return {
    background: "#06080c",
    foreground: "#e2e8f0",
    cursor: "#818cf8",
    selectionBackground: "rgba(99, 102, 241, 0.28)",
  };
}

export const preloadTerminal = () => import("./terminalRenderer");

function TerminalTabPane({ sessionId, tab, active, theme, remote, onStatusChange, onCwdChange }: {
  sessionId: string; tab: TerminalTab; active: boolean; theme: ThemeId; remote: boolean;
  onStatusChange: (id: string, status: TerminalTab["status"]) => void;
  onCwdChange: (id: string, cwd: string) => void;
}) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<XTerm | null>(null);
  const resizeRef = useRef<(() => void) | null>(null);
  const [failure, setFailure] = useState("");
  const [rendered, setRendered] = useState(false);
  const { openMenu, contextMenu } = useContextMenu("Terminal actions");
  const latest = useRef({ theme, active, onStatusChange, onCwdChange });
  latest.current = { theme, active, onStatusChange, onCwdChange };
  useEffect(() => { if (termRef.current) termRef.current.options.theme = getXtermTheme(theme); }, [theme]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    let disposed = false, exited = false, opened = false, receivedOutput = false;
    let term: XTerm | undefined, echo: PromptEcho | undefined, observer: ResizeObserver | undefined;
    let socket: WebSocket | undefined;
    let cols = Math.max(20, Math.min(400, Math.floor(host.clientWidth / 8) || 80));
    let rows = Math.max(6, Math.min(200, Math.floor(host.clientHeight / 17) || 24));
    const output: string[] = [];
    let queued = 0;
    const write = (data: string) => {
      if (term) { const rendered = echo?.receive(data); term.write(data, rendered); }
      else if (queued + data.length <= 1024 * 1024) { queued += data.length; output.push(data); }
      else { setFailure("Terminal output exceeded the startup buffer. Open a new shell to reconnect."); socket?.close(); }
    };
    const start = async () => {
      if (disposed) return;
      try {
        // Start the handshake and shell before fetching or initializing the renderer.
        socket = new WebSocket(ptyWsUrl(sessionId, cols, rows, tab.target));
        socket.onopen = () => {
          if (disposed) return;
          opened = true;
          if (term) term.options.disableStdin = false;
          resizeRef.current?.();
        };
        socket.onmessage = ev => {
          if (disposed) return;
          let frame: { type?: string; data?: string; path?: string };
          try { frame = JSON.parse(String(ev.data)); } catch { return; }
          if (frame?.type === "output" && typeof frame.data === "string") {
            if (!receivedOutput) { receivedOutput = true; latest.current.onStatusChange(tab.id, "open"); }
            write(frame.data);
          }
          else if (frame?.type === "cwd" && typeof frame.path === "string") latest.current.onCwdChange(tab.id, frame.path);
          else if (frame?.type === "exit") {
            exited = true; echo?.reset();
            latest.current.onStatusChange(tab.id, "closed"); write("\r\n\x1b[90m[shell process exited]\x1b[0m");
          }
        };
        socket.onclose = () => {
          if (disposed) return;
          if (term) term.options.disableStdin = true;
          echo?.reset(); latest.current.onStatusChange(tab.id, "closed");
          if (!exited) write(opened ? "\r\n[Terminal disconnected. Open a new terminal to reconnect.]"
            : "\r\n[Could not open this worktree terminal. Check that the session and worktree are available.]");
        };
        const { Terminal, FitAddon } = await preloadTerminal();
        if (disposed) return;
        const terminal = new Terminal({
          cursorBlink: true, disableStdin: socket.readyState !== WebSocket.OPEN,
          fontSize: window.matchMedia?.("(max-width: 639px)").matches ? 14 : 12.5,
          lineHeight: 1.32, scrollback: 5000, convertEol: false,
          fontFamily: '"JetBrains Mono Variable", "Cascadia Mono", "Microsoft YaHei UI", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace',
          theme: getXtermTheme(latest.current.theme),
        });
        termRef.current = term = terminal;
        const fit = new FitAddon(); terminal.loadAddon(fit); terminal.open(host);
        const screen = host.querySelector<HTMLElement>(".xterm-screen");
        if (remote && screen) {
          echo = new PromptEcho(terminal, screen);
          terminal.parser.registerOscHandler(133, marker => {
            if (marker === "B;mh") echo?.prompt(); else echo?.reset();
            return false;
          });
          terminal.onScroll(() => echo?.reset());
        }
        for (const osc of [7, 9] as const) {
          terminal.parser.registerOscHandler(osc, data => {
            const path = terminalDirectory(data, osc);
            if (path) latest.current.onCwdChange(tab.id, path);
            return path !== null;
          });
        }
        terminal.onData(data => {
          if (socket?.readyState !== WebSocket.OPEN) return;
          echo?.input(data); socket.send(JSON.stringify({ type: "input", data }));
        });
        const resize = () => {
          if (!host.clientWidth || !host.clientHeight || disposed) return;
          fit.fit();
          const nextCols = Math.max(20, terminal.cols), nextRows = Math.max(6, terminal.rows);
          if (socket?.readyState === WebSocket.OPEN && (nextCols !== cols || nextRows !== rows)) {
            echo?.reset(); cols = nextCols; rows = nextRows;
            socket.send(JSON.stringify({ type: "resize", cols, rows }));
          }
        };
        resizeRef.current = resize; resize();
        if (typeof ResizeObserver !== "undefined") { observer = new ResizeObserver(resize); observer.observe(host); }
        for (const data of output) write(data);
        output.length = 0;
        setRendered(true);
        if (latest.current.active && !window.matchMedia?.("(pointer: coarse)").matches) terminal.focus();
      } catch {
        if (!disposed) {
          setFailure("Could not initialize the terminal. Open a new shell to retry.");
          latest.current.onStatusChange(tab.id, "closed"); socket?.close();
        }
      }
    };
    // Avoid opening a disposable PTY during React's development mount check.
    queueMicrotask(() => void start());
    return () => {
      disposed = true; observer?.disconnect(); echo?.dispose(); socket?.close(); term?.dispose();
      termRef.current = null; resizeRef.current = null;
    };
  }, [sessionId, tab.id, tab.target, remote]);

  useEffect(() => {
    if (!active) return;
    const raf = requestAnimationFrame(() => {
      resizeRef.current?.();
      if (!window.matchMedia?.("(pointer: coarse)").matches) termRef.current?.focus();
    });
    return () => cancelAnimationFrame(raf);
  }, [active]);

  return <div className={active ? "relative flex h-full min-h-0 flex-col" : "hidden"}>
    {failure && <p role="alert" className="p-3 text-sm text-ink-muted">{failure}</p>}
    {(!rendered || tab.status === "connecting") && !failure && <div className="pointer-events-none absolute inset-x-3 top-2 z-10"><LoadingRows label="Opening terminal" rows={2} /></div>}
    <div ref={hostRef} data-testid={`xterm-pane-${tab.id}`} className="min-h-0 w-full flex-1 px-2 py-1.5"
      onContextMenuCapture={e => {
        const terminal = termRef.current; if (!terminal) return;
        e.preventDefault(); e.stopPropagation();
        const selection = terminal.getSelection();
        openMenu(contextMenuLocation(e, e.currentTarget), [
          { label: "Copy", icon: Copy, disabled: !selection, action: () => void copyPlainText(selection).catch(reportInAppError) },
          { label: "Paste", icon: Clipboard, disabled: terminal.options.disableStdin, action: () => void readClipboard().then(text => {
            if (text && terminal === termRef.current && !terminal.options.disableStdin) { terminal.focus(); terminal.paste(text); }
          }).catch(reportInAppError) },
        ]);
      }} />
    {active && contextMenu}
  </div>;
}

export const WebShellPane = memo(function WebShellPane({
  sessionId,
  defaultCwd,
  shared,
  visible,
  members,
  onEmpty,
}: {
  sessionId: string;
  defaultCwd: string;
  shared: boolean;
  visible: boolean;
  members: SessionMember[];
  onEmpty: () => void;
}) {
  const { probes, theme } = useAppStore(useShallow((state) => ({
    probes: state.probes,
    theme: state.theme,
  })));
  const remote = useAppStore(s => s.remoteAccess);
  const [newMenuOpen, setNewMenuOpen] = useState(false);
  const seqRef = useRef(1);
  const workspaceLabel = shared ? "Workspace" : "Integration";
  const [tabs, setTabs] = useState<TerminalTab[]>([
    { id: "tab_1", label: workspaceLabel, target: null, status: "connecting" },
  ]);
  const [activeTabId, setActiveTabId] = useState("tab_1");

  const installedIds = useMemo(
    () => new Set(probes.filter((p) => p.installed).map((p) => p.adapter_id)),
    [probes]
  );
  const worktreeMembers = useMemo(
    () => shared ? [] : members.filter((m) => installedIds.has(m.adapter_id)),
    [members, installedIds, shared]
  );

  const addTab = (target: string | null, label: string) => {
    const id = `tab_${++seqRef.current}`;
    setTabs((prev) => [...prev, { id, label, target, status: "connecting" }]);
    setActiveTabId(id);
    setNewMenuOpen(false);
  };

  const closeTab = (id: string) => {
    const next = tabs.filter((tab) => tab.id !== id);
    setTabs(next);
    if (next.length === 0) {
      onEmpty();
      return;
    }
    if (activeTabId === id) setActiveTabId(next[next.length - 1].id);
  };

  const activeTab = tabs.find((t) => t.id === activeTabId) ?? tabs[0];
  const targetLabel = activeTab?.cwd ?? (activeTab?.target ? `@${activeTab.target} worktree` : defaultCwd);

  return (
    <section
      aria-label="In-web session shell"
      hidden={!visible}
      className={`min-h-0 flex-1 flex-col bg-inset ${visible ? "flex" : "hidden"}`}
    >
      <header className="relative px-3 py-1.5 border-b border-line bg-elevated/70 flex items-center justify-between gap-2 shrink-0">
        <div className="flex items-center gap-1.5 min-w-0">
          <div className="flex min-w-0 items-center gap-1 overflow-x-auto">
            {tabs.map((tab) => {
              const isActive = tab.id === activeTab?.id;
              return (
                <div
                  key={tab.id}
                  onMouseDown={(event) => { if (event.button === 1) event.preventDefault(); }}
                  onAuxClick={(event) => {
                    if (event.button !== 1) return;
                    event.preventDefault();
                    closeTab(tab.id);
                  }}
                  className={`inline-flex items-center gap-1 rounded-lg border px-2 py-0.5 text-[11px] font-mono transition-colors ${
                    isActive
                      ? "bg-brand-soft border-brand/35 text-brand-ink font-medium"
                      : "bg-panel border-line text-ink-muted hover:text-ink"
                  }`}
                >
                  <button
                    type="button"
                    aria-pressed={isActive}
                    onClick={() => setActiveTabId(tab.id)}
                    className="inline-flex items-center gap-1.5"
                  >
                    <span
                      className={`w-1.5 h-1.5 rounded-full ${
                        tab.status === "open"
                          ? "bg-pos"
                          : tab.status === "closed"
                            ? "bg-ink-muted"
                            : "bg-warn"
                      }`}
                    />
                    <span>{tab.label}</span>
                  </button>
                  <button
                    type="button"
                    aria-label={`Close terminal ${tab.label}`}
                    onClick={() => closeTab(tab.id)}
                    className="ml-0.5 opacity-65 hover:opacity-100 hover:text-neg"
                  >
                    <X className="w-2.5 h-2.5" />
                  </button>
                </div>
              );
            })}
          </div>

          {/* New Terminal Target Menu */}
          <div className="shrink-0">
            <button
              type="button"
              aria-label="New terminal tab"
              aria-expanded={newMenuOpen}
              title="Open another worktree terminal"
              onClick={() => setNewMenuOpen((v) => !v)}
              className="p-1 rounded-md text-ink-muted hover:text-ink hover:bg-hover transition-colors"
            >
              <Plus className="w-3.5 h-3.5" />
            </button>
            {newMenuOpen && (
              <>
                <div
                  className="fixed inset-0 z-20"
                  onClick={() => setNewMenuOpen(false)}
                />
                <div className="absolute left-3 top-full mt-1.5 w-52 rounded-xl border border-line-strong bg-panel shadow-2xl p-1 z-30 space-y-0.5 text-xs">
                  <div className="px-2.5 py-1 text-[10px] uppercase tracking-wider font-semibold text-ink-muted">
                    Launch terminal in
                  </div>
                  <button
                    type="button"
                    onClick={() => addTab(null, workspaceLabel)}
                    className="w-full px-2.5 py-1.5 rounded-lg text-left hover:bg-hover text-ink font-mono text-[11px]"
                  >
                    {workspaceLabel}
                  </button>
                  {worktreeMembers.map((m) => (
                    <button
                      key={m.handle}
                      type="button"
                      onClick={() => addTab(m.handle, `@${m.handle}`)}
                      className="w-full px-2.5 py-1.5 rounded-lg text-left hover:bg-hover text-ink-soft font-mono text-[11px]"
                    >
                      @{m.handle}
                    </button>
                  ))}
                </div>
              </>
            )}
          </div>
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          <span
            className="hidden lg:inline text-[10.5px] font-mono text-ink-muted truncate max-w-[260px]"
            title={targetLabel}
          >
            {workspacePathLabel(targetLabel)}
          </span>
        </div>
      </header>

      <div className="flex-1 min-h-0 relative">
        {tabs.map((tab) => (
          <TerminalTabPane
            key={tab.id}
            sessionId={sessionId}
            tab={tab}
            active={visible && tab.id === activeTab?.id}
            theme={theme}
            remote={remote}
            onCwdChange={(tabId, cwd) => setTabs((prev) => prev.map(
              (item) => item.id === tabId && item.cwd !== cwd ? { ...item, cwd } : item
            ))}
            onStatusChange={(tabId, status) =>
              setTabs((prev) =>
                prev.map((t) => (t.id === tabId ? { ...t, status } : t))
              )
            }
          />
        ))}
      </div>
    </section>
  );
});
