import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import axe from "axe-core";
import { WebShellPane } from "./WebShellPane";
import { WorkspaceTabs } from "../common/WorkspaceTabs";
import { useAppStore } from "../../store/useAppStore";

const terminalClipboard = vi.hoisted(() => ({
  registerOsc: vi.fn(),
  registerData: vi.fn(),
  registerKey: vi.fn(),
  write: vi.fn((_data: string, rendered?: () => void) => rendered?.()),
  getSelection: vi.fn(() => "selected terminal output"),
  hasSelection: vi.fn(() => true),
  paste: vi.fn(),
}));

vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    cols = 80;
    rows = 24;
    readonly textarea = document.createElement("textarea");
    modes = { applicationCursorKeysMode: false };
    private handleData?: (data: string) => void;
    parser = { registerOscHandler: terminalClipboard.registerOsc };
    buffer = { active: { type: "normal", baseY: 0, viewportY: 0, cursorX: 4, cursorY: 2 } };
    getSelection = terminalClipboard.getSelection;
    hasSelection = terminalClipboard.hasSelection;
    paste = terminalClipboard.paste;
    loadAddon = vi.fn();
    open(host: HTMLElement) { const screen = document.createElement("div"); screen.className = "xterm-screen"; host.append(screen, this.textarea); }
    onScroll = vi.fn();
    onSelectionChange = vi.fn();
    attachCustomKeyEventHandler = terminalClipboard.registerKey;
    focus = vi.fn();
    write = terminalClipboard.write;
    dispose = vi.fn();
    onData = (cb: (data: string) => void) => { this.handleData = cb; terminalClipboard.registerData(cb); return { dispose: vi.fn() }; };
    input(data: string) { this.handleData?.(data); }

    constructor(public options: { disableStdin: boolean }) {}
  },
}));

vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));

class TestTerminalSocket {
  static OPEN = 1;
  static instances: TestTerminalSocket[] = [];
  readyState = TestTerminalSocket.OPEN;
  onopen?: () => void;
  onmessage?: (event: { data: string }) => void;
  onclose?: (event: { code: number }) => void;
  send = vi.fn();
  close = vi.fn();

  constructor(readonly url: string) { TestTerminalSocket.instances.push(this); }

  emit(frame: Record<string, unknown>) {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }
}

function renderShell() {
  vi.stubGlobal("WebSocket", TestTerminalSocket);
  return render(<WebShellPane sessionId="s_terminal" shared visible defaultCwd="/workspace" members={[]} onEmpty={vi.fn()} />);
}

afterEach(() => {
  cleanup();
  TestTerminalSocket.instances = [];
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.clearAllMocks();
  useAppStore.setState(useAppStore.getInitialState(), true);
});

it("opens a new terminal at the project checkout while keeping the integration tab", async () => {
  vi.stubGlobal("WebSocket", TestTerminalSocket);
  render(<WebShellPane sessionId="s_terminal" hasProject shared={false} visible
    defaultCwd="/project/.meta-harness/worktrees/s_terminal/_integration" members={[]} onEmpty={vi.fn()} />);
  await waitFor(() => expect(TestTerminalSocket.instances).toHaveLength(1));
  const integration = new URL(TestTerminalSocket.instances[0].url);
  expect(integration.searchParams.has("project_checkout")).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "New terminal tab" }));
  fireEvent.click(screen.getByRole("button", { name: "Project checkout" }));
  await waitFor(() => expect(TestTerminalSocket.instances).toHaveLength(2));
  expect(new URL(TestTerminalSocket.instances[1].url).searchParams.get("project_checkout")).toBe("true");
  expect(screen.getByRole("button", { name: "Integration" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Project checkout" })).toBeTruthy();
});

it("puts clipboard and OS-specific shortcut controls in the terminal tab toolbar", async () => {
  renderShell();
  await waitFor(() => expect(terminalClipboard.registerData).toHaveBeenCalledOnce());
  const [socket] = TestTerminalSocket.instances;
  act(() => { socket.onopen?.(); socket.emit({ type: "ready", terminal: "pty", os: "windows" }); });
  const toolbar = screen.getByRole("group", { name: "Terminal controls" });
  expect(within(toolbar).getByRole("button", { name: "Paste into terminal" })).toBeTruthy();
  expect(within(toolbar).getByRole("button", { name: "Search terminal output" })).toBeTruthy();
  expect((await axe.run(toolbar, { runOnly: ["button-name", "aria-valid-attr-value"] })).violations).toEqual([]);
  expect(toolbar.closest("header")?.contains(screen.getByRole("button", { name: "Workspace" }))).toBe(true);
  fireEvent.click(within(toolbar).getByRole("button", { name: "Terminal shortcuts" }));
  const menu = screen.getByRole("menu", { name: "Terminal actions" });
  expect(within(menu).queryByRole("menuitem", { name: /Ctrl\+D/ })).toBeNull();
  fireEvent.click(within(menu).getByRole("menuitem", { name: /Ctrl\+←/ }));
  expect(socket.send).toHaveBeenCalledWith(JSON.stringify({ type: "input", data: "\x1b[1;5D" }));
});

it("uses an in-app touch keyboard with Linux shortcuts even when browser and shell OS differ", async () => {
  vi.stubGlobal("matchMedia", vi.fn((query: string) => ({ matches: query === "(pointer: coarse)" })));
  renderShell();
  await waitFor(() => expect(terminalClipboard.registerData).toHaveBeenCalledOnce());
  const [socket] = TestTerminalSocket.instances;
  act(() => { socket.onopen?.(); socket.emit({ type: "ready", terminal: "pty", os: "linux" }); });
  expect(screen.getByTestId("xterm-pane-tab_1").querySelector("textarea")?.getAttribute("inputmode")).toBe("none");
  const toggle = screen.getByRole("button", { name: "Toggle terminal keyboard" });
  fireEvent.click(toggle);
  const keyboard = screen.getByRole("region", { name: "In-app terminal keyboard" });
  const special = within(keyboard).getByRole("group", { name: "Terminal special keys" });
  fireEvent.click(within(special).getByRole("button", { name: /Ctrl\+A/ }));
  fireEvent.click(within(special).getByRole("button", { name: "Ctrl" }));
  fireEvent.click(within(keyboard).getByRole("button", { name: "c" }));
  fireEvent.click(within(keyboard).getByRole("button", { name: "Numbers and symbols" }));
  fireEvent.click(within(keyboard).getByRole("button", { name: "9" }));
  fireEvent.click(within(keyboard).getByRole("button", { name: "Enter" }));
  expect(socket.send.mock.calls.map(([value]) => JSON.parse(value)).filter(frame => frame.type === "input").map(frame => frame.data))
    .toEqual(["\x01", "\x03", "9", "\r"]);
  fireEvent.click(toggle);
  expect(screen.queryByRole("region", { name: "In-app terminal keyboard" })).toBeNull();
});

it("can reconnect when the socket opens but the terminal never responds", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  try {
    renderShell();
    await act(async () => {});
    const [socket] = TestTerminalSocket.instances;
    act(() => socket.onopen?.());
    expect(screen.queryByRole("button", { name: "Reconnect" })).toBeNull();

    act(() => vi.advanceTimersByTime(45_000));
    expect(socket.close).toHaveBeenCalledOnce();
    expect(screen.getByRole("button", { name: "Reconnect" })).toBeTruthy();
  } finally {
    vi.useRealTimers();
  }
});

it("reattaches the same terminal and starts a fresh shell in the same tab after expiry", async () => {
  const fetch = vi.fn().mockResolvedValue(new Response(null, { status: 204 }));
  vi.stubGlobal("fetch", fetch);
  const { unmount } = renderShell();
  await waitFor(() => expect(terminalClipboard.registerData).toHaveBeenCalledOnce());
  const pane = screen.getByTestId("xterm-pane-tab_1");
  const [initial] = TestTerminalSocket.instances;
  act(() => {
    initial.onopen?.();
    initial.emit({ type: "ready", terminal: "shell-1" });
    initial.emit({ type: "output", seq: 1, data: "first" });
    initial.onclose?.({ code: 1006 });
  });
  expect(screen.getByText("Reconnecting terminal…")).toBeTruthy();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Paste into terminal" }).disabled).toBe(true);
  await waitFor(() => expect(TestTerminalSocket.instances).toHaveLength(2), { timeout: 2000 });
  const resumed = TestTerminalSocket.instances[1];
  expect(new URL(resumed.url).searchParams.get("terminal")).toBe("shell-1");
  expect(new URL(resumed.url).searchParams.get("after")).toBe("1");
  act(() => {
    resumed.onopen?.();
    resumed.emit({ type: "output", seq: 1, data: "first" });
    resumed.emit({ type: "output", seq: 2, data: "missed output" });
    resumed.emit({ type: "ready", terminal: "shell-1" });
  });
  expect(terminalClipboard.write.mock.calls.map(([text]) => text)).toEqual(["first", "missed output"]);
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Paste into terminal" }).disabled).toBe(false);
  act(() => resumed.emit({ type: "gone" }));
  fireEvent.click(screen.getByRole("button", { name: "Reconnect" }));
  const fresh = TestTerminalSocket.instances[2];
  expect(new URL(fresh.url).searchParams.has("terminal")).toBe(false);
  expect(screen.getByTestId("xterm-pane-tab_1")).toBe(pane);
  expect(terminalClipboard.registerData).toHaveBeenCalledOnce();
  act(() => fresh.emit({ type: "ready", terminal: "shell-2" }));
  unmount();
  expect(fresh.send).toHaveBeenCalledWith(JSON.stringify({ type: "terminate" }));
  expect(fetch).toHaveBeenCalledWith("/api/sessions/s_terminal/pty?terminal=shell-2", expect.objectContaining({ method: "DELETE" }));
});

it("copies terminal selection with Ctrl+C and preserves interrupt without a selection", async () => {
  const copyText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("metaHarnessDesktop", { copyText });
  renderShell();
  await waitFor(() => expect(terminalClipboard.registerKey).toHaveBeenCalledOnce());
  const keyHandler = terminalClipboard.registerKey.mock.calls[0][0];
  const event = () => new KeyboardEvent("keydown", { key: "c", ctrlKey: true, cancelable: true });
  expect(keyHandler(event())).toBe(false);
  expect(copyText).toHaveBeenCalledWith("selected terminal output");
  terminalClipboard.hasSelection.mockReturnValueOnce(false);
  const interrupt = event();
  expect(keyHandler(interrupt)).toBe(true);
  expect(interrupt.defaultPrevented).toBe(false);
});

it("offers a native paste field when clipboard permission is denied", async () => {
  if (!HTMLDialogElement.prototype.showModal) {
    Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value(this: HTMLDialogElement) { this.open = true; } });
  }
  const readClipboard = vi.fn().mockRejectedValue(new Error("Permission denied"));
  vi.stubGlobal("metaHarnessDesktop", { readClipboard });
  renderShell();
  await waitFor(() => expect(terminalClipboard.registerData).toHaveBeenCalledOnce());
  act(() => TestTerminalSocket.instances[0].onopen?.());
  fireEvent.click(screen.getByRole("button", { name: "Paste into terminal" }));
  const field = await screen.findByRole("textbox", { name: "Paste text here" });
  fireEvent.change(field, { target: { value: "first line\nsecond line" } });
  fireEvent.submit(field.closest("form")!);
  expect(terminalClipboard.paste).toHaveBeenCalledWith("first line\nsecond line");
});

it("keeps the shell connection across tab switches and closes it on middle-click", async () => {
  const close = vi.fn();
  const connect = vi.fn();
  vi.stubGlobal("WebSocket", class {
    static OPEN = 1;
    readyState = 1;
    send = vi.fn();
    close = close;
    constructor(url: string) { connect(url); }
  });
  const session = {
    id: "s_shell", title: "Shell test", project_id: null, base_branch: null, base_commit_sha: null,
    integration_branch: null, integration_wt_path: null, isolation_mode: "shared_cwd" as const,
    orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
    permission_policy: "require_approval" as const, working_summary: "", created_at: 0, updated_at: 0,
  };
  useAppStore.setState({ activeSession: session });
  await useAppStore.getState().openSessionTab(session.id);
  render(<WorkspaceTabs><p>Chat content</p></WorkspaceTabs>);
  fireEvent.click(screen.getByRole("button", { name: "Open shell" }));
  expect(screen.getByRole("button", { name: "Close Shell test tab" })).toBeTruthy();
  const terminal = await screen.findByRole("region", { name: "In-web session shell" });
  await waitFor(() => expect(connect).toHaveBeenCalledOnce());
  fireEvent.click(screen.getByRole("button", { name: "Return to chat" }));
  expect(screen.queryByRole("region", { name: "In-web session shell" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Open shell" }));
  expect(screen.getByRole("region", { name: "In-web session shell" })).toBe(terminal);
  expect(close).not.toHaveBeenCalled();

  const shellTab = screen.getByRole("button", { name: "Shell" });
  fireEvent(shellTab, new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 }));
  expect(screen.queryByRole("button", { name: "Shell" })).toBeNull();
  expect(close).toHaveBeenCalledOnce();
  expect(screen.getByRole("heading", { name: "Shell test" }).getAttribute("aria-current")).toBe("page");
});

it("uses the terminal selection and xterm's paste handling for the desktop menu", async () => {
  let socket: { onopen?: () => void } | undefined;
  vi.stubGlobal("WebSocket", class {
    static OPEN = 1;
    readyState = 1;
    onopen?: () => void;
    send = vi.fn();
    close = vi.fn();

    constructor() { socket = this; }
  });
  const readClipboard = vi.fn().mockResolvedValue({ type: "paste", text: "pasted terminal text" });
  vi.stubGlobal("metaHarnessDesktop", { readClipboard });

  render(<WebShellPane sessionId="s_terminal" shared={false} visible defaultCwd="/test" members={[]} onEmpty={vi.fn()} />);
  const pane = screen.getByTestId("xterm-pane-tab_1");
  await waitFor(() => expect(terminalClipboard.registerData).toHaveBeenCalled());
  act(() => socket?.onopen?.());
  fireEvent.contextMenu(pane);

  fireEvent.click(screen.getByRole("menuitem", { name: "Paste" }));
  await waitFor(() => expect(terminalClipboard.paste).toHaveBeenCalledWith("pasted terminal text"));
  expect(terminalClipboard.getSelection).toHaveBeenCalledOnce();
  expect(readClipboard).toHaveBeenCalledWith(false);
});

it("predicts typing on the terminal only at a marked prompt and renders canonical PTY output once", async () => {
  const send = vi.fn();
  const sockets: { onopen?: () => void; onmessage?: (event: {data: string}) => void }[] = [];
  vi.stubGlobal("WebSocket", class {
    static OPEN = 1; readyState = 1; onopen?: () => void; onmessage?: (event: {data:string}) => void;
    send = send; close = vi.fn();
    constructor() { sockets.push(this); }
  });
  useAppStore.setState({ remoteAccess: true });
  const { container } = render(<WebShellPane sessionId="local" shared visible defaultCwd="/workspace" members={[]} onEmpty={vi.fn()} />);
  await waitFor(() => expect(terminalClipboard.registerData).toHaveBeenCalledOnce());
  act(() => sockets[0].onopen?.());
  const marker = terminalClipboard.registerOsc.mock.calls.find(([code]) => code === 133)?.[1];
  const type = terminalClipboard.registerData.mock.calls[0][0];
  const echo = container.querySelector(".terminal-prediction") as HTMLElement;
  expect(echo.hidden).toBe(true);
  act(() => { marker("B;mh"); type("p"); type("w"); });
  expect(echo.textContent).toBe("pw");
  expect(send.mock.calls.map(([frame]) => JSON.parse(frame).data)).toEqual(["p", "w"]);
  act(() => sockets[0].onmessage?.({data: JSON.stringify({type:"output", data:"pw"})}));
  expect(echo.hidden).toBe(true);
  expect(terminalClipboard.write.mock.calls.filter(([data]) => data === "pw")).toHaveLength(1);
  act(() => { type("\r"); type("s"); });
  expect(echo.hidden).toBe(true);
  expect(send).toHaveBeenLastCalledWith(JSON.stringify({ type:"input", data:"s" }));
  expect(screen.queryByRole("textbox", { name: "Local command line" })).toBeNull();
});
