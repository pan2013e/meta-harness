import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { WebShellPane } from "./WebShellPane";
import { WorkspaceTabs } from "../common/WorkspaceTabs";
import { useAppStore } from "../../store/useAppStore";

const terminalClipboard = vi.hoisted(() => ({
  registerOsc: vi.fn(),
  registerData: vi.fn(),
  write: vi.fn((_data: string, rendered?: () => void) => rendered?.()),
  getSelection: vi.fn(() => "selected terminal output"),
  paste: vi.fn(),
}));

vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    cols = 80;
    rows = 24;
    parser = { registerOscHandler: terminalClipboard.registerOsc };
    buffer = { active: { type: "normal", baseY: 0, viewportY: 0, cursorX: 4, cursorY: 2 } };
    getSelection = terminalClipboard.getSelection;
    paste = terminalClipboard.paste;
    loadAddon = vi.fn();
    open(host: HTMLElement) { const screen = document.createElement("div"); screen.className = "xterm-screen"; host.append(screen); }
    onScroll = vi.fn();
    focus = vi.fn();
    write = terminalClipboard.write;
    dispose = vi.fn();
    onData = (cb: (data: string) => void) => { terminalClipboard.registerData(cb); return { dispose: vi.fn() }; };

    constructor(public options: { disableStdin: boolean }) {}
  },
}));

vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
  useAppStore.setState(useAppStore.getInitialState(), true);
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
  const terminal = await screen.findByRole("region", { name: "In-web session shell" });
  await waitFor(() => expect(connect).toHaveBeenCalledOnce());
  fireEvent.click(screen.getByRole("button", { name: "Return to chat" }));
  expect(screen.queryByRole("region", { name: "In-web session shell" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Open shell" }));
  expect(screen.getByRole("region", { name: "In-web session shell" })).toBe(terminal);
  expect(close).not.toHaveBeenCalled();

  const shellTab = screen.getByRole("button", { name: "Shell · Shell test" });
  fireEvent(shellTab, new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 }));
  expect(screen.queryByRole("button", { name: "Shell · Shell test" })).toBeNull();
  expect(close).toHaveBeenCalledOnce();
  expect(screen.getByRole("button", { name: "Shell test" }).getAttribute("aria-current")).toBe("page");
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
