import { useShallow } from "zustand/react/shallow";
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal as XTerm } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { Clipboard, Copy, CornerDownLeft, Keyboard, Plus, X } from "lucide-react";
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
  promptAware?: boolean;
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

function TerminalTabPane({
  sessionId,
  tab,
  active,
  theme,
  localInput,
  onPromptDetected,
  onStatusChange,
  onCwdChange,
}: {
  sessionId: string;
  tab: TerminalTab;
  active: boolean;
  theme: ThemeId;
  localInput: boolean;
  onPromptDetected: (id: string) => void;
  onStatusChange: (tabId: string, status: TerminalTab["status"]) => void;
  onCwdChange: (tabId: string, cwd: string) => void;
}) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<XTerm | null>(null);
  const socketRef = useRef<WebSocket | null>(null);
  const [atPrompt, setAtPrompt] = useState(false);
  const [draft, setDraft] = useState("");
  const draftInput = useRef<HTMLInputElement>(null);
  const resizeRef = useRef<(() => void) | null>(null);
  const [fallbackMsg, setFallbackMsg] = useState<string | null>(null);
  const { openMenu, contextMenu } = useContextMenu("Terminal actions");

  const xtermTheme = useMemo(() => getXtermTheme(theme), [theme]);

  useEffect(() => {
    if (termRef.current) {
      termRef.current.options.theme = xtermTheme;
    }
  }, [xtermTheme]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host || typeof window === "undefined") return;

    let disposed = false;
    let term: XTerm | null = null;
    let fitAddon: FitAddon | null = null;
    let ws: WebSocket | null = null;
    let observer: ResizeObserver | null = null;

    try {
      term = new XTerm({
        cursorBlink: true,
        disableStdin: true,
        fontSize: window.matchMedia?.("(max-width: 639px)").matches ? 14 : 12.5,
        lineHeight: 1.32,
        scrollback: 5000,
        convertEol: false,
        fontFamily:
          '"JetBrains Mono Variable", "Cascadia Mono", "Sarasa Mono SC", "Microsoft YaHei UI", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace',
        theme: xtermTheme,
      });
      fitAddon = new FitAddon();
      term.loadAddon(fitAddon);
      term.open(host);
      let promptReported = false;
      term.parser.registerOscHandler(133, data => {
        if (data !== "A") return false;
        if (!promptReported) { promptReported = true; onPromptDetected(tab.id); }
        setAtPrompt(true);
        return true;
      });
      for (const osc of [7, 9] as const) {
        term.parser.registerOscHandler(osc, (data) => {
          const path = terminalDirectory(data, osc);
          if (path) onCwdChange(tab.id, path);
          return path !== null;
        });
      }
      try {
        fitAddon.fit();
      } catch {
        // ignore layout measurements in minimal headless test DOM
      }
      termRef.current = term;

      const cols = Math.max(20, term.cols || 80);
      const rows = Math.max(6, term.rows || 24);
      let remoteCols = cols;
      let remoteRows = rows;
      let connected = false;
      let exited = false;

      const sendResize = () => {
        if (!fitAddon || !term || disposed || !host.clientWidth || !host.clientHeight) return;
        try {
          fitAddon.fit();
          const cols = Math.max(20, term.cols);
          const rows = Math.max(6, term.rows);
          if (ws?.readyState === WebSocket.OPEN && (cols !== remoteCols || rows !== remoteRows)) {
            ws.send(JSON.stringify({ type: "resize", cols, rows }));
            remoteCols = cols;
            remoteRows = rows;
          }
        } catch {
          // The terminal can be between layouts while its drawer is toggled.
        }
      };
      resizeRef.current = sendResize;

      if (typeof WebSocket !== "undefined") {
        ws = new WebSocket(ptyWsUrl(sessionId, cols, rows, tab.target));

        socketRef.current = ws;
        ws.onopen = () => {
          if (disposed || !term) return;
          connected = true;
          term.options.disableStdin = false;
          onStatusChange(tab.id, "open");
          sendResize();
        };

        ws.onmessage = (ev) => {
          if (disposed || !term) return;
          try {
            const frame = JSON.parse(String(ev.data)) as {
              type: string;
              data?: string;
              path?: string;
            };
            if (frame.type === "output" && typeof frame.data === "string") {
              term.write(frame.data);
            } else if (frame.type === "cwd" && typeof frame.path === "string") {
              onCwdChange(tab.id, frame.path);
            } else if (frame.type === "exit") {
              exited = true;
              setAtPrompt(false);
              onStatusChange(tab.id, "closed");
              term.writeln("\r\n\x1b[90m[shell process exited]\x1b[0m");
            }
          } catch {
            // ignore malformed frame
          }
        };

        ws.onclose = () => {
          if (disposed || !term) return;
          term.options.disableStdin = true;
          setAtPrompt(false);
          setDraft("");
          onStatusChange(tab.id, "closed");
          if (!exited) {
            term.writeln(connected
              ? "\r\n[Terminal disconnected. Open a new terminal to reconnect.]"
              : "\r\n[Could not open this worktree terminal. Check that the session and worktree are available.]");
          }
        };
      }

      const dataSub = term.onData((data) => {
        if (ws?.readyState === WebSocket.OPEN) {
          setAtPrompt(false);
          ws.send(JSON.stringify({ type: "input", data }));
        }
      });

      if (typeof ResizeObserver !== "undefined") {
        observer = new ResizeObserver(() => sendResize());
        observer.observe(host);
      }

      return () => {
        disposed = true;
        observer?.disconnect();
        dataSub.dispose();
        socketRef.current = null;
        ws?.close();
        term?.dispose();
        termRef.current = null;
        resizeRef.current = null;
      };
    } catch {
      observer?.disconnect();
      ws?.close();
      term?.dispose();
      socketRef.current = null;
      setFallbackMsg("Interactive WebShell requires canvas support in a live browser.");
      return undefined;
    }
  }, [sessionId, tab.id, tab.target]);

  useEffect(() => {
    if (!active) return;
    const raf = window.requestAnimationFrame(() => {
      resizeRef.current?.();
      if (!window.matchMedia?.("(pointer: coarse)").matches) {
        if (draftInput.current) draftInput.current.focus(); else termRef.current?.focus();
      }
    });
    return () => window.cancelAnimationFrame(raf);
  }, [active]);

  // Focus locally only when the user explicitly opens the editor at an idle prompt.
  useEffect(() => {
    if (active && localInput && draftInput.current) draftInput.current.focus({ preventScroll: true });
  }, [localInput, active]);

  if (fallbackMsg) {
    return (
      <div
        className={`${
          active ? "flex" : "hidden"
        } h-full items-center justify-center px-4 text-xs font-mono text-ink-muted`}
      >
        {fallbackMsg}
      </div>
    );
  }

  return (
    <div className={active ? "flex h-full min-h-0 flex-col" : "hidden"}>
      <div
        ref={hostRef}
        data-testid={`xterm-pane-${tab.id}`}
        onContextMenuCapture={(event) => {
          const terminal = termRef.current;
          if (!terminal) return;
          event.preventDefault();
          event.stopPropagation();
          const selection = terminal.getSelection();
          openMenu(contextMenuLocation(event, event.currentTarget), [
            { label: "Copy", icon: Copy, disabled: !selection, action: () => void copyPlainText(selection).catch(reportInAppError) },
            {
              label: "Paste", icon: Clipboard, disabled: terminal.options.disableStdin,
              action: () => void readClipboard().then((text) => {
                if (!text || termRef.current !== terminal || terminal.options.disableStdin) return;
                terminal.focus();
                terminal.paste(text);
              }).catch(reportInAppError),
            },
          ]);
        }}
        className="min-h-0 w-full flex-1 px-2 py-1.5"
      />
      {active && localInput && atPrompt && tab.status === "open" && <form className="flex shrink-0 items-center gap-2 border-t border-line bg-panel px-3 py-2"
        onSubmit={event => {
          event.preventDefault();
          const socket = socketRef.current;
          if (!draft || !atPrompt || socket?.readyState !== WebSocket.OPEN || termRef.current?.buffer.active.type === "alternate") return;
          if (/[\u0000-\u001f\u007f]/.test(draft)) { reportInAppError(new Error("Enter one command line.")); return; }
          socket.send(JSON.stringify({ type: "input", data: draft + "\r" }));
          setDraft(""); setAtPrompt(false); termRef.current?.focus();
        }}>
        <span className="font-mono text-brand-ink" aria-hidden="true">$</span>
        <input ref={draftInput} type="text" aria-label="Local command line" value={draft}
          placeholder="Type locally, then run…" className="min-w-0 flex-1 bg-transparent font-mono text-sm focus:outline-none"
          onChange={event => setDraft(event.target.value)} autoComplete="off" autoCapitalize="off" spellCheck={false}
          onKeyDown={event => { if (event.key === "Enter" && (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229)) event.preventDefault(); }} />
        <button className="settings-button" disabled={!draft}><CornerDownLeft size={14} />Run</button>
      </form>}
      {active && contextMenu}
    </div>
  );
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
  const [localInput, setLocalInput] = useState(false);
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
          {remote && activeTab?.promptAware && <button type="button" className="settings-button" aria-pressed={localInput}
            title="Edit a command locally at the Bash prompt and send it in one round trip"
            onClick={() => setLocalInput(on => !on)}><Keyboard size={14} />Local input</button>}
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
            localInput={remote && localInput}
            onPromptDetected={id => setTabs(items => items.map(t => t.id === id ? { ...t, promptAware: true } : t))}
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
