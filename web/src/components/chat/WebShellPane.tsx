import { Tooltip } from "../common/Tooltip";
import { Button } from "../common/Button";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { PromptEcho } from "./promptEcho";
import { LoadingRows } from "../common/LoadingRows";
import type { Terminal as XTerm } from "@xterm/xterm";
import type { SearchAddon as TerminalSearchAddon } from "@xterm/addon-search";
import { Clipboard, Copy, Search, Keyboard, Loader2, Plus, RotateCw, X } from "lucide-react";
import { closePty, ptyWsUrl, type TerminalTarget } from "../../api/client";
import { copyPlainText, readClipboard } from "../../desktop";
import { useAppStore } from "../../store/useAppStore";
import { useEffectiveTheme } from "../common/useEffectiveTheme";
import type { SessionMember, ThemeId } from "../../types/api";
import { contextMenuLocation, useContextMenu } from "../common/ContextMenu";
import { SearchInput } from "../common/FormControls";
import { ModalDialog } from "../modals/ModalDialog";
import { terminalDirectory, workspacePathLabel } from "./terminalPaths";
import { TerminalKeyboard } from "./TerminalKeyboard";
import { interruptKey, terminalKeyLabel, terminalShortcuts, type TerminalKey } from "./terminalKeys";

interface TerminalTab {
  id: string;
  label: string;
  target: TerminalTarget | null;
  status: "connecting" | "open" | "reconnecting" | "closed";
  cwd?: string;
}

function getXtermTheme(doc: Document) {
  const theme = doc.defaultView?.getComputedStyle(doc.documentElement);
  const read = (name: string) => theme?.getPropertyValue(name).trim() || undefined;
  return {
    background: read("--mh-terminal-bg"),
    foreground: read("--mh-ink"),
    cursor: read("--mh-brand-ink"),
    selectionBackground: read("--mh-terminal-selection"),
  };
}

export const preloadTerminal = () => import("./terminalRenderer");

const HEARTBEAT_TIMEOUT_MS = 45_000;
const RECONNECT_WINDOW_MS = 120_000;

function TerminalTabPane({ sessionId, tab, active, theme, remote, toolbar, touchKeyboard, onStatusChange, onCwdChange }: {
  sessionId: string; tab: TerminalTab; active: boolean; theme: ThemeId; remote: boolean;
  toolbar: HTMLDivElement | null; touchKeyboard: boolean;
  onStatusChange: (id: string, status: TerminalTab["status"]) => void;
  onCwdChange: (id: string, cwd: string) => void;
}) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<XTerm | null>(null);
  const searchRef = useRef<TerminalSearchAddon>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchText, setSearchText] = useState("");
  useEffect(() => { if (searchOpen) searchInput.current?.focus(); }, [searchOpen]);
  const resizeRef = useRef<(() => void) | null>(null);
  const retryRef = useRef<(() => void) | null>(null);
  const interactiveSocket = useRef<WebSocket | null>(null);
  const [failure, setFailure] = useState("");
  const [notice, setNotice] = useState("");
  const [rendered, setRendered] = useState(false);
  const [shellOs, setShellOs] = useState<string>();
  const [keyboardOpen, setKeyboardOpen] = useState(false);
  const [hasSelection, setHasSelection] = useState(false);
  const [clipboard, setClipboard] = useState<{ kind: "copy"; text: string } | { kind: "paste"; text: string; socket: WebSocket } | null>(null);
  const { openMenu, contextMenu } = useContextMenu("Terminal actions");
  const latest = useRef({ active, touchKeyboard, onStatusChange, onCwdChange });
  latest.current = { active, touchKeyboard, onStatusChange, onCwdChange };
  useEffect(() => { if (termRef.current) termRef.current.options.theme = getXtermTheme(termRef.current.element?.ownerDocument ?? document); }, [theme]);
  useEffect(() => { termRef.current?.textarea?.setAttribute("inputmode", touchKeyboard ? "none" : "text"); }, [touchKeyboard]);

  const canType = tab.status === "open" && rendered;
  const keyboardVisible = touchKeyboard && keyboardOpen;
  const sendText = (data: string) => {
    const terminal = termRef.current;
    if (!terminal || interactiveSocket.current?.readyState !== WebSocket.OPEN) return;
    terminal.input(data, true);
    if (!touchKeyboard) terminal.focus();
  };
  const sendKey = (key: TerminalKey) => sendText(
    termRef.current?.modes?.applicationCursorKeysMode ? key.applicationData ?? key.data : key.data,
  );

  const copy = useCallback(async (selection: string) => {
    if (!selection) return;
    try { await copyPlainText(selection); }
    catch { setClipboard({ kind: "copy", text: selection }); }
  }, []);

  const paste = useCallback((text: string, socket: WebSocket) => {
    const terminal = termRef.current;
    if (!text || !terminal || interactiveSocket.current !== socket) return;
    terminal.focus();
    terminal.paste(text);
  }, []);

  const pasteClipboard = useCallback(async () => {
    const socket = interactiveSocket.current;
    if (!socket) return;
    try { paste(await readClipboard(), socket); }
    catch {
      if (interactiveSocket.current === socket) setClipboard({ kind: "paste", text: "", socket });
    }
  }, [paste]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    let disposed = false, reconnectStarted: number | null = null, attempts = 0;
    let term: XTerm | undefined, echo: PromptEcho | undefined, observer: ResizeObserver | undefined;
    let socket: WebSocket | undefined;
    let terminalId: string | undefined, lastSeq = 0, openedPreviously = false;
    let retryTimer: number | undefined, heartbeatTimer: number | undefined;
    let cols = Math.max(20, Math.min(400, Math.floor(host.clientWidth / 8) || 80));
    let rows = Math.max(6, Math.min(200, Math.floor(host.clientHeight / 17) || 24));
    let sentCols = cols, sentRows = rows;
    const output: string[] = [];
    let queued = 0;
    const status = (phase: TerminalTab["status"], message = "") => {
      setNotice(message);
      latest.current.onStatusChange(tab.id, phase);
    };
    const setInteractive = (connection: WebSocket | null) => {
      interactiveSocket.current = connection;
      if (term) term.options.disableStdin = connection === null;
      if (!connection) {
        echo?.reset();
        if (!disposed) setClipboard(current => current?.kind === "paste" ? null : current);
      }
    };
    const abandonSocket = () => {
      const previous = socket;
      socket = undefined;
      window.clearTimeout(heartbeatTimer);
      setInteractive(null);
      previous?.close();
    };
    const write = (data: string) => {
      if (term) { const rendered = echo?.receive(data); term.write(data, rendered); }
      else if (queued + data.length <= 1024 * 1024) { queued += data.length; output.push(data); }
      else {
        if (terminalId) void closePty(sessionId, terminalId).catch(() => undefined);
        terminalId = undefined;
        abandonSocket();
        status("closed", "Terminal output exceeded the startup buffer.");
      }
    };

    const disconnected = (code?: number) => {
      abandonSocket();
      if (code === 1008) { status("closed", "Sign in again to reconnect the terminal."); return; }
      if (!terminalId) { status("closed", openedPreviously ? "Terminal disconnected." : "Could not open the worktree terminal."); return; }
      reconnectStarted ??= Date.now();
      if (Date.now() - reconnectStarted >= RECONNECT_WINDOW_MS) {
        status("closed", "Could not reconnect to the terminal.");
        return;
      }
      status("reconnecting", "Reconnecting terminal…");
      const delay = Math.min(1000 * 2 ** Math.min(attempts++, 4), 10_000);
      retryTimer = window.setTimeout(connect, delay);
    };
    const watchConnection = () => {
      window.clearTimeout(heartbeatTimer);
      heartbeatTimer = window.setTimeout(() => disconnected(), HEARTBEAT_TIMEOUT_MS);
    };
    const retry = () => {
      reconnectStarted = null;
      attempts = 0;
      connect();
    };
    function connect() {
      if (disposed || socket) return;
      window.clearTimeout(retryTimer);
      status(terminalId ? "reconnecting" : "connecting", terminalId ? "Reconnecting terminal…" : "");
      const resuming = terminalId !== undefined;
      if (!resuming) {
        lastSeq = 0;
        if (openedPreviously) write("\r\n\x1b[90m[New shell started]\x1b[0m\r\n");
      }
      sentCols = cols; sentRows = rows;
      let connection: WebSocket;
      try {
        connection = new WebSocket(ptyWsUrl(sessionId, cols, rows, tab.target, terminalId ? { terminal: terminalId, after: lastSeq } : undefined));
      } catch { disconnected(); return; }
      socket = connection;
      watchConnection();
      const current = () => !disposed && socket === connection;
      connection.onopen = () => {
        if (!current() || resuming) return;
        openedPreviously = true;
        setInteractive(connection);
        status("open");
        resizeRef.current?.();
      };
      connection.onmessage = ev => {
        if (!current()) return;
        let frame: { type?: string; data?: string; path?: string; terminal?: string; message?: string; seq?: number; os?: string };
        try { frame = JSON.parse(String(ev.data)); } catch { return; }
        if (terminalId || frame?.type === "heartbeat" || frame?.type === "ready") watchConnection();
        if (frame?.type === "ready" && typeof frame.terminal === "string") {
          terminalId = frame.terminal;
          if (typeof frame.os === "string") setShellOs(frame.os);
          reconnectStarted = null; attempts = 0;
          setInteractive(connection);
          status("open");
          resizeRef.current?.();
        } else if (frame?.type === "output" && typeof frame.data === "string") {
          if (typeof frame.seq === "number") {
            if (frame.seq <= lastSeq) return;
            lastSeq = frame.seq;
          }
          write(frame.data);
        } else if (frame?.type === "cwd" && typeof frame.path === "string") {
          latest.current.onCwdChange(tab.id, frame.path);
        } else if (frame?.type === "output_skipped") {
          write("\x18\r\n\x1b[90m[Earlier output exceeded the reconnect buffer]\x1b[0m\r\n");
        } else if (frame?.type === "exit" || frame?.type === "gone" || frame?.type === "error") {
          terminalId = undefined;
          abandonSocket();
          status("closed", frame.type === "exit" ? "Shell exited." : frame.type === "gone" ? "The previous shell is unavailable." : frame.message ?? "Could not open the terminal.");
        }
      };
      connection.onclose = event => { if (current()) disconnected(event?.code); };
    }
    retryRef.current = retry;

    const start = async () => {
      if (disposed) return;
      connect();
      try {
        const { Terminal, FitAddon, SearchAddon, WebLinksAddon } = await preloadTerminal();
        if (disposed) return;
        const terminal = new Terminal({
          cursorBlink: true, disableStdin: interactiveSocket.current === null,
          fontSize: window.matchMedia?.("(max-width: 639px)").matches ? 14 : 12.5,
          lineHeight: 1.32, scrollback: 5000, convertEol: false,
          fontFamily: '"JetBrains Mono Variable", "Cascadia Mono", "Microsoft YaHei UI", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace',
          theme: getXtermTheme(host.ownerDocument),
        });
        termRef.current = term = terminal;
        const fit = new FitAddon();
        const search = new SearchAddon();
        searchRef.current = search;
        terminal.loadAddon(search);
        terminal.loadAddon(new WebLinksAddon((_event, target) => {
          try {
            const url = new URL(target);
            if (["http:", "https:"].includes(url.protocol)) window.open(url.href, "_blank", "noopener,noreferrer");
          } catch { /* Ignore malformed links in terminal output. */ }
        }));
        terminal.loadAddon(fit);
        terminal.open(host);
        if (latest.current.touchKeyboard) terminal.textarea?.setAttribute("inputmode", "none");
        terminal.onSelectionChange(() => setHasSelection(terminal.hasSelection()));
        terminal.attachCustomKeyEventHandler(event => {
          if (event.type !== "keydown" || event.altKey || !(event.ctrlKey || event.metaKey)) return true;
          const key = event.key.toLowerCase();
          if (key === "f" && event.shiftKey) {
            event.preventDefault();
            setSearchOpen(true);
            return false;
          }
          if (key === "c" && (event.shiftKey || terminal.hasSelection())) {
            event.preventDefault();
            void copy(terminal.getSelection());
            return false;
          }
          if (key === "v") {
            // Let the browser deliver ordinary paste events directly to xterm.
            if (event.shiftKey) { event.preventDefault(); void pasteClipboard(); }
            return false;
          }
          return true;
        });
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
          const connection = interactiveSocket.current;
          if (connection?.readyState !== WebSocket.OPEN) return;
          echo?.input(data); connection.send(JSON.stringify({ type: "input", data }));
        });
        const resize = () => {
          if (!host.clientWidth || !host.clientHeight || disposed) return;
          fit.fit();
          cols = Math.max(20, Math.min(400, terminal.cols));
          rows = Math.max(6, Math.min(200, terminal.rows));
          const connection = interactiveSocket.current;
          if (connection?.readyState === WebSocket.OPEN && (cols !== sentCols || rows !== sentRows)) {
            echo?.reset(); sentCols = cols; sentRows = rows;
            connection.send(JSON.stringify({ type: "resize", cols, rows }));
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
          setFailure("Could not initialize the terminal renderer. Reload the page to retry.");
          if (terminalId) void closePty(sessionId, terminalId).catch(() => undefined);
          terminalId = undefined;
          abandonSocket();
          status("closed");
        }
      }
    };
    // Avoid opening a disposable PTY during React's development mount check.
    queueMicrotask(() => void start());
    return () => {
      disposed = true;
      window.clearTimeout(retryTimer);
      if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ type: "terminate" }));
      if (terminalId) void closePty(sessionId, terminalId).catch(() => undefined);
      abandonSocket(); observer?.disconnect(); echo?.dispose(); term?.dispose();
      termRef.current = null; resizeRef.current = null; retryRef.current = null;
    };
  }, [sessionId, tab.id, tab.target, remote, copy, pasteClipboard]);

  useEffect(() => {
    if (!active) return;
    const raf = requestAnimationFrame(() => {
      resizeRef.current?.();
      if (!window.matchMedia?.("(pointer: coarse)").matches) termRef.current?.focus();
    });
    return () => cancelAnimationFrame(raf);
  }, [active]);

  return <div className={active ? "relative flex h-full min-h-0 flex-col" : "hidden"}>
    {active && toolbar && createPortal(<>
        {notice && <span role="status" className="sr-only">{notice}</span>}
        {tab.status === "reconnecting" && <Loader2 aria-hidden="true" className="mx-1 h-3.5 w-3.5 shrink-0 motion-safe:animate-spin" />}
        {tab.status === "closed" && !failure && <Button variant="plain" type="button" onClick={() => retryRef.current?.()}
          aria-label="Reconnect" tooltip={notice || "Reconnect"} className="terminal-toolbar-button text-brand-ink">
          <RotateCw aria-hidden="true" className="h-3.5 w-3.5" /><span className="hidden lg:inline">Reconnect</span>
        </Button>}
        <Button variant="plain" type="button" className="terminal-toolbar-button" aria-label="Search terminal output"
          tooltip="Search terminal output (Ctrl/⌘ Shift F)" disabled={!rendered} onClick={() => setSearchOpen((open) => !open)}>
          <Search size={14} />
        </Button>
        <Button variant="plain" type="button" className="terminal-toolbar-button" disabled={!rendered}
          onClick={() => termRef.current?.clear()}>Clear</Button>
        <Button variant="plain" type="button" className="terminal-toolbar-button" disabled={!hasSelection} onClick={() => {
          const selection = termRef.current?.getSelection().slice(0, 12_000) ?? "";
          if (!selection) return;
          const fence = "`".repeat(Math.max(3, ...Array.from(selection.matchAll(/`+/g), ([run]) => run.length + 1)));
          void useAppStore.getState().openSessionTab(sessionId).then(() => {
            useAppStore.getState().insertComposerText(`${fence}text\n${selection}\n${fence}`, false, sessionId);
          });
        }}>Send selection to chat</Button>
        {!touchKeyboard && <Button variant="plain" type="button" aria-label={terminalKeyLabel(interruptKey)} tooltip={terminalKeyLabel(interruptKey)}
          className="terminal-toolbar-button hidden lg:inline-flex" disabled={!canType} onClick={() => sendKey(interruptKey)}>Ctrl+C</Button>}
        <Button variant="plain" type="button" aria-label={touchKeyboard ? "Toggle terminal keyboard" : "Terminal shortcuts"}
          tooltip={touchKeyboard ? "Toggle terminal keyboard" : "Terminal shortcuts"} disabled={!canType}
          aria-expanded={touchKeyboard ? keyboardVisible : undefined} aria-haspopup={touchKeyboard ? undefined : "menu"}
          className="terminal-toolbar-button" onClick={event => {
            if (touchKeyboard) setKeyboardOpen(value => !value);
            else openMenu(contextMenuLocation(event, event.currentTarget), terminalShortcuts(shellOs).map(key => ({
              label: terminalKeyLabel(key), icon: Keyboard, action: () => sendKey(key),
            })));
          }}>
          <Keyboard aria-hidden="true" className="h-4 w-4" />
        </Button>
        <Button variant="plain" type="button" aria-label="Copy terminal selection" tooltip="Copy selection (Ctrl or ⌘+C)"
          disabled={!hasSelection} onClick={() => void copy(termRef.current?.getSelection() ?? "")}
          className="terminal-toolbar-button">
          <Copy aria-hidden="true" className="h-3.5 w-3.5" />
        </Button>
        <Button variant="plain" type="button" aria-label="Paste into terminal" tooltip="Paste (Ctrl or ⌘+V)"
          disabled={!canType} onClick={() => void pasteClipboard()}
          className="terminal-toolbar-button">
          <Clipboard aria-hidden="true" className="h-3.5 w-3.5" />
        </Button>
    </>, toolbar)}
    {searchOpen && <form className="flex items-center gap-1.5 border-b border-line bg-panel/80 px-2.5 py-1.5" onSubmit={(event) => {
      event.preventDefault(); if (searchText) searchRef.current?.findNext(searchText);
    }}>
      <SearchInput
        inputRef={searchInput}
        size="sm"
        value={searchText}
        placeholder="Search terminal…"
        ariaLabel="Search terminal buffer"
        className="w-44"
        onChange={(query) => {
          setSearchText(query);
          if (query) searchRef.current?.findNext(query, { incremental: true });
          else termRef.current?.clearSelection();
        }}
        onKeyDown={(event) => {
          if (event.key === "Escape") { setSearchOpen(false); termRef.current?.focus(); }
          if (event.key === "Enter" && event.shiftKey) { event.preventDefault(); searchRef.current?.findPrevious(searchText); }
        }}
      />
      <Button variant="plain" type="submit" className="terminal-toolbar-button h-7">Next</Button>
      <Button variant="plain" type="button" className="terminal-toolbar-button h-7" onClick={() => setSearchOpen(false)}>Close search</Button>
    </form>}
    {failure && <p role="alert" className="p-3 text-sm text-ink-muted">{failure}</p>}
    <div ref={hostRef} data-testid={`xterm-pane-${tab.id}`} className="relative min-h-0 w-full flex-1 px-2 py-1.5"
      onPointerDownCapture={event => { if (touchKeyboard && event.pointerType === "touch" && canType) setKeyboardOpen(true); }}
      onContextMenuCapture={e => {
        const terminal = termRef.current; if (!terminal) return;
        if (window.matchMedia?.("(pointer: coarse)").matches && e.target instanceof HTMLTextAreaElement) return;
        e.preventDefault(); e.stopPropagation();
        const selection = terminal.getSelection();
        openMenu(contextMenuLocation(e, e.currentTarget), [
          { label: "Copy", icon: Copy, disabled: !selection, action: () => void copy(selection) },
          { label: "Paste", icon: Clipboard, disabled: terminal.options.disableStdin, action: () => void pasteClipboard() },
        ]);
      }} />
    {active && keyboardVisible && <TerminalKeyboard os={shellOs} disabled={!canType} sendText={sendText} sendKey={sendKey} />}
    {(!rendered || tab.status === "connecting") && tab.status !== "closed" && !failure && <div className="pointer-events-none absolute inset-x-3 top-10 z-10"><LoadingRows label="Opening terminal" rows={2} /></div>}
    {active && contextMenu}
    {active && clipboard && <ModalDialog label={clipboard.kind === "copy" ? "Copy terminal text" : "Paste terminal text"}
      className="max-w-md overflow-hidden border border-line-strong bg-panel shadow-2xl" onClose={() => setClipboard(null)}>
      <form className="space-y-3 p-4" method="dialog" onSubmit={() => {
        if (clipboard.kind === "paste") paste(clipboard.text, clipboard.socket);
        setClipboard(null);
      }}>
        <label className="block space-y-1.5 text-xs font-medium text-ink-soft">
          <span>{clipboard.kind === "copy" ? "Copy the selected text" : "Paste text here"}</span>
          <textarea autoFocus rows={4} className="mh-textarea font-mono text-base sm:text-xs"
            value={clipboard.text} readOnly={clipboard.kind === "copy"}
            onFocus={event => { if (clipboard.kind === "copy") event.currentTarget.select(); }}
            onChange={event => setClipboard({ ...clipboard, text: event.target.value })} />
        </label>
        <div className="dialog-actions flex justify-end gap-2">
          {clipboard.kind === "paste" && <Button variant="plain" type="button" className="settings-button" onClick={() => setClipboard(null)}>Cancel</Button>}
          <Button type="submit" disabled={clipboard.kind === "paste" && !clipboard.text}>
            {clipboard.kind === "copy" ? "Done" : "Paste into terminal"}
          </Button>
        </div>
      </form>
    </ModalDialog>}
  </div>;
}

export const WebShellPane = memo(function WebShellPane({
  sessionId,
  defaultCwd,
  hasProject = false,
  shared,
  visible,
  members,
  onEmpty,
}: {
  sessionId: string;
  defaultCwd: string;
  hasProject?: boolean;
  shared: boolean;
  visible: boolean;
  members: SessionMember[];
  onEmpty: () => void;
}) {
  const probes = useAppStore((state) => state.probes);
  const theme = useEffectiveTheme();
  const remote = useAppStore(s => s.remoteAccess);
  const [newMenuOpen, setNewMenuOpen] = useState(false);
  const seqRef = useRef(1);
  const workspaceLabel = shared ? "Workspace" : "Integration";
  const [rename, setRename] = useState<{ id: string; label: string } | null>(null);
  const [tabs, setTabs] = useState<TerminalTab[]>([
    { id: "tab_1", label: workspaceLabel, target: null, status: "connecting" },
  ]);
  const [activeTabId, setActiveTabId] = useState("tab_1");
  const [toolbar, setToolbar] = useState<HTMLDivElement | null>(null);
  const [touchKeyboard, setTouchKeyboard] = useState(() => window.matchMedia?.("(pointer: coarse)").matches ?? false);
  useEffect(() => {
    const query = window.matchMedia?.("(pointer: coarse)");
    const change = (event: MediaQueryListEvent) => setTouchKeyboard(event.matches);
    query?.addEventListener?.("change", change);
    return () => query?.removeEventListener?.("change", change);
  }, []);

  const installedIds = useMemo(
    () => new Set(probes.filter((p) => p.installed).map((p) => p.adapter_id)),
    [probes]
  );
  const worktreeMembers = useMemo(
    () => shared ? [] : members.filter((m) => installedIds.has(m.adapter_id)),
    [members, installedIds, shared]
  );

  const addTab = (target: TerminalTarget | null, label: string) => {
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
  const startingPath = activeTab?.target
    ? ("member" in activeTab.target ? `@${activeTab.target.member} worktree` : "Project checkout")
    : defaultCwd;
  const targetLabel = activeTab?.cwd ?? startingPath;

  return (
    <section
      aria-label="In-web session shell"
      hidden={!visible}
      className={`min-h-0 flex-1 flex-col bg-inset ${visible ? "flex" : "hidden"}`}
    >
      {rename && <ModalDialog label="Rename terminal tab" onClose={() => setRename(null)}
        className="max-w-sm overflow-hidden border border-line-strong bg-panel shadow-2xl">
        <form className="space-y-3 p-4" onSubmit={(event) => {
          event.preventDefault();
          const label = rename.label.trim();
          if (label) setTabs((previous) => previous.map((tab) => tab.id === rename.id ? { ...tab, label } : tab));
          setRename(null);
        }}>
          <label className="block space-y-1 text-xs font-medium text-ink-soft">
            <span>Terminal tab name</span>
            <input autoFocus maxLength={60} className="mh-input" value={rename.label}
              onChange={(event) => setRename({ ...rename, label: event.currentTarget.value })} />
          </label>
          <div className="dialog-actions flex justify-end">
            <Button variant="plain" type="submit" className="mh-btn-primary" disabled={!rename.label.trim()}>Save name</Button>
          </div>
        </form>
      </ModalDialog>}
      <header className="relative flex shrink-0 items-center gap-1 border-b border-line bg-elevated/70 px-1.5 sm:gap-2 sm:px-3">
        <div className="flex min-w-0 flex-1 items-center gap-1">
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
                  className={`inline-flex shrink-0 items-center gap-0.5 rounded-md border px-1.5 text-xs font-mono transition-colors sm:gap-1 sm:px-2 ${
                    isActive
                      ? "bg-brand-soft border-brand/35 text-brand-ink font-medium"
                      : "bg-panel border-line text-ink-muted hover:text-ink"
                  }`}
                >
                  <Button variant="plain"
                    type="button"
                    aria-pressed={isActive}
                    onClick={() => setActiveTabId(tab.id)}
                    tooltip={tab.cwd ?? tab.label}
                    onDoubleClick={() => setRename({ id: tab.id, label: tab.label })}
                    className="inline-flex min-h-7 items-center gap-1 sm:gap-1.5"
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
                    <span className="max-w-[6.5rem] truncate sm:max-w-32">{tab.label}</span>
                  </Button>
                  <Button variant="plain"
                    type="button"
                    aria-label={`Close terminal ${tab.label}`}
                    onClick={() => closeTab(tab.id)}
                    className="grid h-7 w-5 place-items-center opacity-65 hover:opacity-100 hover:text-neg"
                  >
                    <X className="w-2.5 h-2.5" />
                  </Button>
                </div>
              );
            })}
          </div>

          {/* New Terminal Target Menu */}
          <div className="shrink-0">
            <Button variant="plain"
              type="button"
              aria-label="New terminal tab"
              aria-expanded={newMenuOpen}
              tooltip="Open another terminal"
              onClick={() => setNewMenuOpen((v) => !v)}
              className="terminal-toolbar-button"
            >
              <Plus className="w-3.5 h-3.5" />
            </Button>
            {newMenuOpen && (
              <>
                <div
                  className="fixed inset-0 z-20"
                  onClick={() => setNewMenuOpen(false)}
                />
                <div className="absolute left-3 top-full z-30 mt-1.5 w-52 space-y-0.5 rounded-menu border border-line-strong bg-panel p-1 text-xs shadow-xl">
                  <div className="px-2.5 py-1 text-2xs uppercase tracking-wider font-semibold text-ink-muted">
                    Launch terminal in
                  </div>
                  <Button variant="plain"
                    type="button"
                    onClick={() => addTab(null, workspaceLabel)}
                    className="w-full rounded-md px-2.5 py-1.5 text-left font-mono text-xs text-ink hover:bg-hover"
                  >
                    {workspaceLabel}
                  </Button>
                  {hasProject && !shared && (
                    <Button variant="plain"
                      type="button"
                      onClick={() => addTab({ projectCheckout: true }, "Project checkout")}
                      className="w-full rounded-md px-2.5 py-1.5 text-left font-mono text-xs text-ink hover:bg-hover"
                    >
                      Project checkout
                    </Button>
                  )}
                  {worktreeMembers.map((m) => (
                    <Button variant="plain"
                      key={m.handle}
                      type="button"
                      onClick={() => addTab({ member: m.handle }, `@${m.handle}`)}
                      className="w-full rounded-md px-2.5 py-1.5 text-left font-mono text-xs text-ink-soft hover:bg-hover"
                    >
                      @{m.handle}
                    </Button>
                  ))}
                </div>
              </>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <Tooltip asChild text={targetLabel}><span
            className="hidden max-w-[160px] truncate font-mono text-xs text-ink-muted 2xl:inline"

          >
            {workspacePathLabel(targetLabel)}
          </span></Tooltip>
          <div ref={setToolbar} role="group" aria-label="Terminal controls" className="flex items-center gap-0.5 text-xs text-ink-muted sm:gap-1" />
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
            toolbar={toolbar}
            touchKeyboard={touchKeyboard}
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
