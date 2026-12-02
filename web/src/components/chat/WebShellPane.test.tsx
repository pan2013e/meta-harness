import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { WebShellPane } from "./WebShellPane";
import { WorkspaceTabs } from "../common/WorkspaceTabs";
import { useAppStore } from "../../store/useAppStore";

const terminalClipboard = vi.hoisted(() => ({
  registerOsc: vi.fn(),
  getSelection: vi.fn(() => "selected terminal output"),
  paste: vi.fn(),
}));

vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    cols = 80;
    rows = 24;
    parser = { registerOscHandler: terminalClipboard.registerOsc };
    buffer = { active: { type: "normal" } };
    getSelection = terminalClipboard.getSelection;
    paste = terminalClipboard.paste;
    loadAddon = vi.fn();
    open = vi.fn();
    focus = vi.fn();
    write = vi.fn();
    dispose = vi.fn();
    onData = () => ({ dispose: vi.fn() });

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
  act(() => socket?.onopen?.());
  fireEvent.contextMenu(pane);

  fireEvent.click(screen.getByRole("menuitem", { name: "Paste" }));
  await waitFor(() => expect(terminalClipboard.paste).toHaveBeenCalledWith("pasted terminal text"));
  expect(terminalClipboard.getSelection).toHaveBeenCalledOnce();
  expect(readClipboard).toHaveBeenCalledWith(false);
});

it("edits locally only at a Docker Bash prompt and sends a single PTY input frame", async () => {
  const send = vi.fn();
  let socket: { onopen?: () => void } | undefined;
  vi.stubGlobal("WebSocket", class {
    static OPEN = 1;
    readyState = 1;
    onopen?: () => void;
    send = send;
    close = vi.fn();
    constructor() { socket = this; }
  });
  useAppStore.setState({ remoteAccess: true });
  render(<WebShellPane sessionId="local" shared visible defaultCwd="/workspace" members={[]} onEmpty={vi.fn()} />);
  act(() => socket?.onopen?.());
  expect(screen.queryByRole("button", { name: "Local input" })).toBeNull();
  const marker = terminalClipboard.registerOsc.mock.calls.find(([code]) => code === 133)?.[1];
  act(() => { marker("A"); });
  fireEvent.click(screen.getByRole("button", { name: "Local input" }));
  const input = screen.getByRole("textbox", { name: "Local command line" });
  fireEvent.change(input, { target: { value: "pwd" } });
  expect(send).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Run" }));
  expect(send).toHaveBeenCalledExactlyOnceWith(JSON.stringify({ type: "input", data: "pwd\r" }));
  expect(screen.queryByRole("textbox", { name: "Local command line" })).toBeNull();
});
