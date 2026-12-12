import { afterEach, describe, expect, it, vi } from "vitest";
import axe from "axe-core";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { App } from "./App";
import { MarkdownBlock } from "./components/common/MarkdownBlock";
import { NotificationViewport } from "./components/common/NotificationViewport";
import { WorkspaceTabs } from "./components/common/WorkspaceTabs";
import { formatCreditsDisplay, QuotaMeter, QuotaSnapshotSummary } from "./components/common/Badges";
import { DiffViewer, parseUnifiedDiff } from "./components/common/DiffViewer";
import { ChatPane } from "./components/chat/ChatPane";
import { DOCTOR_DISMISSAL_KEY } from "./components/chat/FirstRunDoctor";
import { InputContextMenu } from "./components/common/InputContextMenu";
import { SideChatPane } from "./components/chat/SideChatPane";
import { Composer } from "./components/chat/Composer";
import { MentionEditor, serializeMentionDom } from "./components/chat/MentionEditor";
import { MessageRow } from "./components/chat/MessageRow";
import { TurnActivityTimeline } from "./components/chat/TurnActivityTimeline";
import { DiffReviewModal } from "./components/modals/DiffReviewModal";
import { FilePreviewModal } from "./components/modals/FilePreviewModal";
import { FolderPickerModal } from "./components/modals/FolderPickerModal";
import { MemoryModal } from "./components/modals/MemoryModal";
import { CommandPalette } from "./components/modals/CommandPalette";
import { SettingsDialog } from "./components/modals/SettingsDialog";
import { SharedAntigravityUsage } from "./components/modals/SharedAntigravityUsage";
import { HarnessMaintenance, HarnessUpdates } from "./components/modals/HarnessMaintenance";
import { AboutUpdates } from "./components/modals/AboutUpdates";
import { NetworkSettings } from "./components/modals/NetworkSettings";
import { SettingsBackup } from "./components/modals/SettingsBackup";
import { HelpBubble } from "./components/common/HelpBubble";
import { PersonaModelFields } from "./components/modals/PersonaModelFields";
import { Sidebar } from "./components/sidebar/Sidebar";
import { cleanWorktreePath, groupTrajectoryEvents } from "./components/drawer/trajectory";
import { TrajectoryRow } from "./components/drawer/TrajectoryRow";
import { terminalDirectory } from "./components/chat/terminalPaths";
import { api, WsHubClient } from "./api/client";
import { composerDraftKey, createAppStore, useAppStore } from "./store/useAppStore";
import { notifyInApp, useInAppNotifications } from "./inAppNotifications";
import type { ChatMessage, HarnessOperation, PendingPermissionView, Session, TrajectoryEvent, TurnTrajectory } from "./types/api";

const testSession: Session = {
  id: "test-chat", title: "Test chat", project_id: null, isolation_mode: "shared_cwd",
  base_branch: null, base_commit_sha: null, integration_branch: null, integration_wt_path: null,
  orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
  permission_policy: "require_approval", working_summary: "", created_at: 0, updated_at: 0,
};

it("keeps backup details in a dismissible help bubble with keyboard focus", () => {
  render(<SettingsBackup />);
  const paragraph = /Backups include your theme/;
  const help = screen.getByRole("button", { name: "Help for Settings backup" });
  expect(screen.queryByText(paragraph)).toBeNull();
  expect(screen.getByText(/Keep backups private/)).toBeTruthy();
  fireEvent.click(help);
  const bubble = screen.getByRole("dialog", { name: "Settings backup" });
  expect(within(bubble).getByText(paragraph)).toBeTruthy();
  expect(help.getAttribute("aria-expanded")).toBe("true");
  expect(document.activeElement).toBe(bubble);
  fireEvent.keyDown(bubble, { key: "Escape" });
  expect(screen.queryByRole("dialog", { name: "Settings backup" })).toBeNull();
  expect(document.activeElement).toBe(help);
  fireEvent.click(help);
  fireEvent.pointerDown(screen.getByRole("button", { name: "Export settings" }));
  expect(screen.queryByText(paragraph)).toBeNull();
  expect(help.getAttribute("aria-expanded")).toBe("false");
});

it("positions help within a narrow visual viewport and adjusts when it moves", () => {
  const viewport = Object.assign(new EventTarget(), { width: 280, height: 360, offsetLeft: 15, offsetTop: 20 });
  vi.stubGlobal("visualViewport", viewport);
  const { container } = render(<HelpBubble topic="Viewport">An explanation</HelpBubble>);
  const button = within(container).getByRole("button", { name: "Help for Viewport" });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this === button) return new DOMRect(245, 313, 28, 28);
    return new DOMRect(0, 0, 256, 100);
  });
  fireEvent.click(button);
  const bubble = screen.getByRole("dialog", { name: "Viewport" });
  expect(bubble.style.width).toBe("256px");
  expect(bubble.style.left).toBe("27px");
  expect(bubble.style.top).toBe("207px");
  act(() => {
    viewport.width = 240;
    viewport.offsetLeft = 33;
    viewport.dispatchEvent(new Event("resize"));
  });
  expect(bubble.style.width).toBe("216px");
  expect(bubble.style.left).toBe("45px");
});

it("dismisses idle help based on text length and pauses while reading or using its controls", () => {
  vi.useFakeTimers();
  const { rerender } = render(<HelpBubble topic="Temporary help"><a href="#details">{"x".repeat(200)}</a></HelpBubble>);
  const help = screen.getByRole("button", { name: "Help for Temporary help" });
  fireEvent.click(help);
  const bubble = screen.getByRole("dialog", { name: "Temporary help" });
  act(() => vi.advanceTimersByTime(9_999));
  expect(bubble.isConnected).toBe(true);
  fireEvent(bubble, Object.assign(new Event("pointerenter"), { pointerType: "mouse" }));
  act(() => vi.advanceTimersByTime(10_000));
  expect(bubble.isConnected).toBe(true);
  fireEvent(bubble, Object.assign(new Event("pointerleave"), { pointerType: "mouse" }));
  act(() => within(bubble).getByRole("link").focus());
  act(() => vi.advanceTimersByTime(10_000));
  expect(bubble.isConnected).toBe(true);
  act(() => bubble.focus());
  act(() => vi.advanceTimersByTime(10_000));
  expect(bubble.isConnected).toBe(false);
  expect(document.activeElement).toBe(help);

  rerender(<HelpBubble topic="Temporary help">{"x".repeat(600)}</HelpBubble>);
  fireEvent.click(help);
  act(() => vi.advanceTimersByTime(14_999));
  expect(screen.getByRole("dialog", { name: "Temporary help" })).toBeTruthy();
  act(() => vi.advanceTimersByTime(1));
  expect(screen.queryByRole("dialog", { name: "Temporary help" })).toBeNull();

  rerender(<HelpBubble topic="Temporary help">Short hint</HelpBubble>);
  fireEvent.click(help);
  act(() => vi.advanceTimersByTime(5_000));
  expect(screen.queryByRole("dialog", { name: "Temporary help" })).toBeNull();
});

const cachedChatMessage: ChatMessage = {
  id: "cached-chat-message", seq: 1, session_id: "cached-chat", chain_id: "chain", parent_msg_id: null,
  sender_kind: "user", sender_id: "user", recipients: [], kind: "text", content: "Already loaded",
  turn_id: null, metadata: {}, created_at: 0,
};

if (!HTMLDialogElement.prototype.showModal) {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  useAppStore.setState(useAppStore.getInitialState(), true);
  useInAppNotifications.setState({ items: [] });
  localStorage.clear();
});

it("offers browser and device-code sign-in from one Codex control", async () => {
  vi.spyOn(api, "harnessOperation").mockResolvedValue({ operation: null });
  const operation = vi.spyOn(api, "startHarnessOperation").mockRejectedValue(new Error("fixture"));
  render(<HarnessMaintenance adapterId="codex" hasSavedProfile={false} offersSignIn offersDeviceCode />);
  expect(screen.queryByRole("button", { name: "Use device code" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Sign in to separate profile" }));
  expect(screen.getByRole("button", { name: "Sign in with browser" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Use device code" }));
  await waitFor(() => expect(operation).toHaveBeenCalledWith("codex", "sign_in", "device_code"));
});

it("keeps a running CLI upgrade cancellable after a failed check and reopening updates", async () => {
  useAppStore.setState({ probes: [{
    adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f", installed: true,
    resolved_command: "codex-acp", auth_detected: true, auth_hint: "Signed in", strengths: [],
  }] });
  let operation: HarnessOperation | null = null;
  vi.spyOn(api, "harnessOperation").mockImplementation(async () => ({ operation }));
  vi.spyOn(api, "checkHarnessVersion")
    .mockResolvedValueOnce({ version: { installed: "1.0.0", published: "2.0.0", can_upgrade: true, can_sign_in: false } })
    .mockRejectedValue(new Error("This harness is undergoing maintenance."));
  vi.spyOn(api, "startHarnessOperation").mockImplementation(async () => {
    operation = { kind: "upgrade", status: "running", output: "Updating CLI", accepts_input: false };
    return { operation };
  });
  const cancel = vi.spyOn(api, "cancelHarnessOperation").mockResolvedValue({ cancelled: true });

  const { unmount } = render(<HarnessUpdates />);
  const check = () => fireEvent.click(screen.getByRole("button", { name: "Check all CLIs and ACP wrappers" }));
  check();
  fireEvent.click(await screen.findByRole("button", { name: "Upgrade CLI" }));
  await screen.findByText("CLI upgrade · running");
  check();
  await screen.findByText("Version check failed");
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Cancel" }).disabled).toBe(false);

  unmount();
  render(<HarnessUpdates />);
  expect(await screen.findByText("CLI upgrade · running")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await waitFor(() => expect(cancel).toHaveBeenCalledExactlyOnceWith("codex"));
});

it("requires a detected sign-in in the Docker composer", () => {
  const probe = {
    adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f", installed: true,
    resolved_command: "/usr/bin/codex", auth_detected: false, auth_hint: "Sign in", strengths: [],
  };
  useAppStore.setState({ remoteAccess: true, probes: [probe] });
  render(<Composer draftPreset={{ kind: "starter", text: "Keep this draft" }} />);
  const editor = screen.getByRole("textbox", { name: "Message group chat" });
  const send = screen.getByRole<HTMLButtonElement>("button", { name: "Send" });
  expect(send.disabled).toBe(true);
  expect(screen.queryByRole("button", { name: /, model and reasoning effort$/ })).toBeNull();
  act(() => useAppStore.setState({ remoteAccess: false }));
  expect(send.disabled).toBe(false);

  act(() => useAppStore.setState({ remoteAccess: true, probes: [{ ...probe, auth_detected: true }] }));
  expect(send.disabled).toBe(false);
  expect(screen.getByRole("button", { name: /, model and reasoning effort$/ })).toBeTruthy();
  expect(serializeMentionDom(editor)).toBe("Keep this draft");
});

it("updates the workspace on the first keyboard frame for the composer and text fields", () => {
  vi.useFakeTimers();
  vi.spyOn(window.navigator, "userAgent", "get").mockReturnValue("iPhone");
  const viewport = Object.assign(new EventTarget(), { height: 810, offsetTop: 0, scale: 1 });
  vi.stubGlobal("visualViewport", viewport);
  vi.stubGlobal("matchMedia", vi.fn(() => Object.assign(new EventTarget(), { matches: false })));
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => window.setTimeout(() => callback(performance.now()), 16));
  vi.stubGlobal("cancelAnimationFrame", (frame: number) => window.clearTimeout(frame));
  useAppStore.setState({ bootstrapping: false, init: vi.fn().mockResolvedValue(undefined) });
  render(<><App /><input aria-label="Text field" /></>);
  const style = document.documentElement.style;
  expect(style.getPropertyValue("--workspace-height")).toBe("810px");

  act(() => screen.getByRole("textbox", { name: "Message group chat" }).focus());
  Object.assign(viewport, { height: 386, offsetTop: 26, scale: 1.001 });
  act(() => vi.advanceTimersByTime(16));
  expect(style.getPropertyValue("--workspace-height")).toBe("386px");
  expect(style.getPropertyValue("--workspace-top")).toBe("26px");

  Object.assign(viewport, { height: 810, offsetTop: 0, scale: 1 });
  viewport.dispatchEvent(new Event("resize"));
  expect(style.getPropertyValue("--workspace-height")).toBe("810px");

  const field = screen.getByRole("textbox", { name: "Text field" });
  const reveal = vi.fn();
  Object.defineProperty(field, "scrollIntoView", { value: reveal });
  act(() => field.focus());
  Object.assign(viewport, { height: 400 });
  act(() => vi.advanceTimersByTime(16));
  expect(style.getPropertyValue("--workspace-height")).toBe("400px");
  expect(reveal).toHaveBeenCalledWith({ block: "nearest", inline: "nearest" });
});

it("discards the old viewport measurements on rotation and ignores the idle scroll offset", () => {
  vi.useFakeTimers();
  vi.spyOn(window.navigator, "userAgent", "get").mockReturnValue("iPhone");
  const viewport = Object.assign(new EventTarget(), { height: 810, offsetTop: 0, scale: 1 });
  vi.stubGlobal("visualViewport", viewport);
  useAppStore.setState({ bootstrapping: false, init: vi.fn().mockResolvedValue(undefined) });
  render(<App />);
  const style = document.documentElement.style;
  window.dispatchEvent(new Event("orientationchange"));
  expect(style.getPropertyValue("--workspace-height")).toBe("");
  Object.assign(viewport, { height: 380, offsetTop: 60 });
  viewport.dispatchEvent(new Event("resize"));
  expect(style.getPropertyValue("--workspace-height")).toBe("380px");
  expect(style.getPropertyValue("--workspace-top")).toBe("0px");
  Object.assign(viewport, { height: 810, offsetTop: 60 });
  viewport.dispatchEvent(new Event("resize"));
  expect(style.getPropertyValue("--workspace-height")).toBe("810px");
  expect(style.getPropertyValue("--workspace-top")).toBe("0px");
});

it("sends from the shared side-chat composer without changing the parent chat", async () => {
  const session = { ...testSession, id: "side", title: "Follow-up", side_chat_parent_id: testSession.id };
  const member = {
    session_id: session.id, handle: "codex", display_name: "Codex", adapter_id: "codex", role: "executor" as const,
    persona_prompt: "", worktree_path: null, worktree_branch: null, acp_session_id: null,
    active_model: null, active_effort: null, last_seen_msg_seq: 0,
  };
  const choice = { model: "gpt-6-astra", effort: "high" };
  localStorage.setItem("mh_composer_models:side", JSON.stringify({ "codex/codex": choice }));
  useAppStore.setState({ activeSession: testSession, probes: [{
    adapter_id: "codex", display_name: "Codex", installed: true, auth_detected: true,
    auth_hint: "", resolved_command: "codex-acp", accent_color: "", strengths: [],
  }] });
  vi.spyOn(WsHubClient.prototype, "connect").mockImplementation(() => undefined);
  vi.spyOn(api, "getSession").mockResolvedValue({
    session, members: [member], messages: [], permission_rules: [], statuses: {}, pending_permissions: [],
  });
  vi.spyOn(api, "listTrajectories").mockResolvedValue({ trajectories: [] });
  vi.spyOn(api, "getSessionContext").mockRejectedValue(new Error("No report"));
  const post = vi.spyOn(api, "postMessage").mockResolvedValue({ message: {
    id: "side-msg", session_id: session.id, seq: 1, chain_id: "side-chain", sender_kind: "user",
    sender_id: "user", recipients: ["codex"], parent_msg_id: null, turn_id: null, kind: "text", content: "Explain this", created_at: 0, metadata: {},
  } });
  render(<SideChatPane sideId={session.id} visible />);
  const editor = await screen.findByRole("textbox", { name: "Message group chat" });
  expect(screen.queryByRole("button", { name: /, permission policy$/ })).toBeNull();
  editor.textContent = "Explain this";
  fireEvent.input(editor);
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send" })));
  expect(post).toHaveBeenCalledExactlyOnceWith(session.id, "Explain this", {
    recipient_overrides: { codex: choice }, client_message_id: expect.any(String),
  });
  expect(useAppStore.getState().activeSession?.id).toBe(testSession.id);
  expect(useAppStore.getState().messages).toEqual([]);
});

it("opens the mention picker before the shared sign-in refresh completes", async () => {
  const codex = { adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f",
    installed: true, resolved_command: "codex-acp", auth_detected: true, auth_hint: "Signed in", strengths: [] };
  const claude = { ...codex, adapter_id: "claude", display_name: "Claude Code" };
  let finish!: () => void;
  const probe = vi.spyOn(api, "probeAdapters").mockImplementation(() => new Promise((resolve) => {
    finish = () => resolve({ probes: [codex, { ...claude, auth_detected: false, auth_hint: "Sign in" }] });
  }));
  useAppStore.setState({ remoteAccess: true, probes: [codex, claude] });
  render(<Composer />);
  const editor = screen.getByRole("textbox", { name: "Message group chat" });
  act(() => editor.focus());
  editor.textContent = "@";
  const selection = window.getSelection();
  const range = document.createRange();
  range.setStart(editor.firstChild!, 1);
  range.collapse(true);
  selection?.removeAllRanges();
  selection?.addRange(range);
  fireEvent.input(editor);

  expect(screen.getByRole("button", { name: /^@codex/ })).toBeTruthy();
  const refreshing = useAppStore.getState().refreshHarnessProbes();
  await act(async () => { finish(); await refreshing; });
  expect(probe).toHaveBeenCalledOnce();
  expect(screen.getByRole("button", { name: /^@codex/ })).toBeTruthy();
  expect(screen.queryByRole("button", { name: /@claude/ })).toBeNull();
});

it.each(["direct", "codex"])("restores an unsent answer and keeps a %s question in one turn step", async (shape) => {
  const pending: ChatMessage = {
    id: "question", seq: 1, session_id: "session", chain_id: "chain", parent_msg_id: null,
    sender_kind: "member", sender_id: "codex", recipients: [], kind: "user_question",
    content: "Proceed with the migration?", turn_id: "turn", created_at: 0,
    metadata: { question_state: "pending", turn_complete: false, fields: [{ key: "confirm", label: "Confirm migration", kind: "boolean", choices: [], required: true }] },
  };
  const resolved = { ...pending, metadata: { ...pending.metadata, question_state: "accept", answer: { confirm: true } } };
  const answer = vi.spyOn(api, "answerQuestion").mockResolvedValue({ message: resolved });
  const trajectory: TurnTrajectory = {
    turn_id: "turn", session_id: "session", member_handle: "codex", adapter_id: "codex",
    model: null, effort: null, worktree_branch: null, head_commit_sha: null, status: "completed",
    summary: "", touched_files: [], diff_stat: { files_changed: 0, insertions: 0, deletions: 0 },
    started_at: 0, finished_at: 1,
  };
  vi.spyOn(api, "getTrajectory").mockResolvedValue({
    trajectory, resolved_questions: [resolved], events: [{
      id: 1, turn_id: "turn", event_kind: "tool_call", created_at: 0,
      payload: {
        toolCallId: "question-tool", status: "completed",
        ...(shape === "codex"
          ? { title: "mcp.meta-harness-switch.user_ask_question", rawInput: { server: "meta-harness-switch", tool: "user_ask_question", arguments: { question: pending.content } } }
          : { name: "mcp_meta-harness-switch_user_ask_question", rawInput: { question: pending.content } }),
      },
    }],
  });
  useAppStore.setState({
    activeSession: {
      id: "session", title: "Migration", project_id: null, isolation_mode: "shared_cwd",
      base_branch: null, base_commit_sha: null, integration_branch: null, integration_wt_path: null,
      orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6, permission_policy: "require_approval",
      working_summary: "", created_at: 0, updated_at: 0,
    },
    messages: [pending],
  });
  function QuestionFixture() {
    const message = useAppStore((state) => state.messages[0]);
    return <MessageRow message={message} consultReplies={[]} />;
  }
  const { rerender } = render(<QuestionFixture />);
  expect(screen.getByText("@codex asks")).toBeTruthy();
  const combobox = screen.getByRole("combobox", { name: "Confirm migration" });
  fireEvent.click(combobox);
  fireEvent.click(screen.getByRole("option", { name: "Yes" }));
  rerender(<></>);
  rerender(<QuestionFixture />);
  expect(screen.getByRole("combobox", { name: "Confirm migration" }).getAttribute("data-value")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: "Send answer" }));
  await waitFor(() => expect(answer).toHaveBeenCalledWith("session", "question", { action: "accept", content: { confirm: true } }));
  await waitFor(() => expect(screen.queryByText("@codex asks")).toBeNull());
  expect(useAppStore.getState().turnQuestions.turn).toEqual([resolved]);
  expect(useAppStore.getState().questionDrafts.question).toBeUndefined();

  act(() => useAppStore.setState({ turnQuestions: {} }));
  rerender(<TurnActivityTimeline turnId="turn" sessionId="session" actor="@codex"
    streaming={false} waitingForApproval={false} intermediateNotes={[]} />);
  fireEvent.click(screen.getByRole("button", { name: /^Worked/ }));
  const details = (await screen.findByText("Question for you")).closest("details")!;
  expect(screen.queryByText(/asked you a question/i)).toBeNull();
  expect(screen.getByRole("button", { name: /^Worked · 1 step/ })).toBeTruthy();
  expect(details.open).toBe(false);
  expect(within(details).getByText("Answered")).toBeTruthy();
  fireEvent.click(details.querySelector("summary")!);
  expect(details.open).toBe(true);
  expect(within(details).getByText("Confirm migration")).toBeTruthy();
  expect(within(details).getByText("Yes")).toBeTruthy();
});

it("moves keyboard focus to the workspace from the skip link", async () => {
  useAppStore.setState({ bootstrapping: false, init: vi.fn().mockResolvedValue(undefined) });
  render(<App />);
  const link = screen.getByRole("link", { name: "Skip to main content" });
  const main = document.querySelector(link.getAttribute("href")!);
  expect(main?.getAttribute("tabindex")).toBe("-1");
  fireEvent.click(link);
  expect(document.activeElement).toBe(main);
  const audit = await axe.run(link, { runOnly: ["link-name"] });
  expect(audit.violations).toEqual([]);
});

it("keeps the desktop sidebar docked and opens a dismissible drawer at narrow widths", () => {
  const layout = Object.assign(new EventTarget(), { matches: true });
  vi.stubGlobal("matchMedia", vi.fn(() => layout));
  vi.stubGlobal("metaHarnessDesktop", { windowsTitleBar: true, setTitleBarColors: vi.fn().mockResolvedValue(undefined) });
  useAppStore.setState({ bootstrapping: false, init: vi.fn().mockResolvedValue(undefined) });
  render(<App />);
  expect(screen.getByRole("complementary", { name: "Workspace navigation" })).toBeTruthy();

  act(() => { layout.matches = false; layout.dispatchEvent(new Event("change")); });
  expect(screen.queryByRole("complementary", { name: "Workspace navigation" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Toggle sidebar" }));
  expect(screen.getByRole("complementary", { name: "Workspace navigation" })).toBeTruthy();
  expect(screen.getByRole("banner", { name: "Window title bar" }).closest("[inert]")).toBeNull();
  expect(document.querySelector("main")?.closest("[inert]")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Dismiss sidebar" }));
  expect(screen.queryByRole("complementary", { name: "Workspace navigation" })).toBeNull();
  expect(document.querySelector("main")?.closest("[inert]")).toBeNull();

  act(() => { layout.matches = true; layout.dispatchEvent(new Event("change")); });
  expect(screen.getByRole("complementary", { name: "Workspace navigation" })).toBeTruthy();
});

it("shows stopped turns and legacy Antigravity errors as explicit outcomes", () => {
  const cancelled: ChatMessage = {
    id: "cancelled", seq: 1, session_id: "session", chain_id: "chain", parent_msg_id: null,
    sender_kind: "orchestrator", sender_id: "antigravity", recipients: [], kind: "text",
    content: "[Cancelled]", turn_id: "turn_cancelled", metadata: { cancelled: true }, created_at: 0,
  };
  const diagnostic = "⚠ failed to construct executor: unknown model key MODEL_PLACEHOLDER_M534: model not found";
  const legacy: ChatMessage = {
    ...cancelled, id: "failed", seq: 2, content: diagnostic, turn_id: "turn_failed",
    metadata: { turn_complete: true },
  };
  const { rerender } = render(<><MessageRow message={cancelled} consultReplies={[]} /><MessageRow message={legacy} consultReplies={[]} /></>);
  expect(screen.getByText("Turn cancelled")).toBeTruthy();
  expect(screen.queryByText("[Cancelled]")).toBeNull();
  expect(screen.queryByText("Worked")).toBeNull();
  expect(screen.getByText("Model unavailable")).toBeTruthy();
  expect(screen.getByText(diagnostic).closest("details")?.open).toBe(false);

  const failed: ChatMessage = {
    ...legacy, content: "The harness did not respond in time. Try again.",
    metadata: { error: true, error_reason: "timeout", error_detail: "timeout: Configuring the harness" },
  };
  rerender(<MessageRow message={failed} consultReplies={[]} />);
  expect(screen.getByText("Harness timed out")).toBeTruthy();
  expect(screen.getByText(failed.content)).toBeTruthy();
  expect(screen.getByText("timeout: Configuring the harness").closest("details")?.open).toBe(false);
});

it("hides Resume on earlier outcomes after a user message and resumes the later turn without composer text", async () => {
  const stopped: ChatMessage = {
    id: "stopped", seq: 3, session_id: "session", chain_id: "original", parent_msg_id: null,
    sender_kind: "member", sender_id: "codex", recipients: [], kind: "text", content: "",
    turn_id: "turn_stopped", metadata: { cancelled: true }, created_at: 0,
  };
  const previous = { ...stopped, id: "previous", seq: 5, turn_id: "turn_previous", metadata: { cancelled: true, resume_anchor_seq: 1 } };
  useAppStore.setState({
    activeSession: {
      id: stopped.session_id, project_id: null, title: "Test", base_branch: null, base_commit_sha: null,
      integration_branch: null, integration_wt_path: null, isolation_mode: "shared_cwd", orchestrator_member: null,
      confirm_before_dispatch: false, max_hops: 6, permission_policy: "require_approval", working_summary: "",
      created_at: 0, updated_at: 0,
    },
    messages: [stopped, previous],
  });
  const resume = vi.spyOn(api, "resumeTurn").mockResolvedValue({ message: {
    ...stopped, id: "resume", seq: 6, chain_id: "resumed", parent_msg_id: stopped.id,
    sender_kind: "system", sender_id: "switch", kind: "system_notice", content: "Resuming @codex",
    turn_id: null, metadata: { resumed_turn_id: stopped.turn_id },
  } });
  const post = vi.spyOn(api, "postMessage");
  render(<><MessageRow message={previous} consultReplies={[]} /><MessageRow message={stopped} consultReplies={[]} /></>);
  expect(screen.getAllByRole("button", { name: "Resume" })).toHaveLength(2);
  act(() => useAppStore.getState().handleWsEvent({ type: "chat.message_created", message: {
    ...stopped, id: "follow-up", seq: 2, sender_kind: "user", sender_id: "user",
    content: "Here is my follow-up", turn_id: null, metadata: {},
  } }));
  expect(screen.getAllByText("Turn cancelled")).toHaveLength(2);
  fireEvent.click(screen.getByRole("button", { name: "Resume" }));
  await waitFor(() => expect(screen.queryByRole("button", { name: "Resume" })).toBeNull());
  expect(resume).toHaveBeenCalledExactlyOnceWith(stopped.session_id, stopped.id);
  expect(post).not.toHaveBeenCalled();
  expect(useAppStore.getState().messages.at(-1)?.content).toBe("Resuming @codex");
});

it("pastes a titled session pill, keeps the ID in the prompt, and opens it from chat", async () => {
  const id = "s_0123456789";
  const onChange = vi.fn();
  const selectSession = vi.fn().mockResolvedValue(undefined);
  const selectProject = vi.fn(async () => { useAppStore.setState({ activeProjectId: "p_other" }); });
  useAppStore.setState({ selectProject, selectSession });
  vi.spyOn(api, "sessionReference").mockResolvedValue({ id, title: "Earlier review", project_id: "p_other" });
  render(<MentionEditor value="" validHandles={new Set()} onChange={onChange} onMentionQuery={() => {}} />);
  const editor = screen.getByRole("textbox", { name: "Message group chat" });
  fireEvent.paste(editor, { clipboardData: { getData: () => `Read ${id}` } });
  expect(onChange).toHaveBeenCalledWith(`Read ${id}`);
  await waitFor(() => expect(editor.querySelector(`[data-session-id='${id}']`)?.textContent).toBe("Earlier review"));
  expect(serializeMentionDom(editor)).toBe(`Read ${id}`);

  render(<MarkdownBlock content={`See \`${id}\``} />);
  fireEvent.click(await screen.findByRole("button", { name: "Earlier review" }));
  await waitFor(() => expect(selectProject).toHaveBeenCalledWith("p_other", id));
  expect(selectSession).not.toHaveBeenCalled();
});

it("decodes Git's quoted UTF-8 filenames and falls back when a selected file disappears", () => {
  const patch = String.raw`diff --git "a/caf\303\251.txt" "b/caf\303\251.txt"
--- "a/caf\303\251.txt"
+++ "b/caf\303\251.txt"
@@ -1 +1 @@
-old
+new`;
  expect(parseUnifiedDiff(patch)[0].filename).toBe("caf\u00e9.txt");
  render(<DiffViewer diffText={patch} selectedFile="missing.txt" />);
  expect(screen.getByRole("button", { name: /caf/ }).textContent).toContain("caf\u00e9.txt");
});

it("leaves the modal open after a drag from its content to the backdrop", () => {
  const onClose = vi.fn();
  render(<MemoryModal onClose={onClose} />);
  const dialog = screen.getByRole("dialog", { name: "Project memory" });
  const heading = within(dialog).getByRole("heading");
  fireEvent.pointerDown(heading);
  fireEvent.click(dialog);
  expect(onClose).not.toHaveBeenCalled();
  fireEvent.pointerDown(dialog);
  fireEvent.click(dialog);
  expect(onClose).toHaveBeenCalledOnce();
});

it("keeps project memory search results out of the shared memory store", async () => {
  const savedFact = {
    id: "fact_1", project_id: "project_1", category: "architecture",
    summary: "Keep an integration branch", author_id: "test", created_at: 0, updated_at: 0,
  };
  useAppStore.setState({ activeProjectId: savedFact.project_id });
  const globalFacts = [savedFact];
  useAppStore.setState({ memoryFacts: globalFacts });
  const search = vi.spyOn(api, "getMemory").mockResolvedValue({ jobs: [], facts: [] });

  const { unmount } = render(<MemoryModal onClose={() => {}} />);
  fireEvent.change(screen.getByPlaceholderText("Search jobs and project facts"), {
    target: { value: "no matches" },
  });
  await waitFor(() => expect(search).toHaveBeenCalledWith(savedFact.project_id, "no matches"));
  expect(useAppStore.getState().memoryFacts).toBe(globalFacts);
  unmount();

  render(<MemoryModal onClose={() => {}} />);
  expect(screen.getByText(savedFact.summary)).toBeTruthy();
});

it("preserves tool output across subsequent updates and deduplicates repeated file edits", () => {
  const makeEvent = (id: number, payload: Record<string, unknown>): TrajectoryEvent => ({
    id, turn_id: "turn", event_kind: "tool_call", payload, created_at: 0,
  });
  const diff = { type: "diff", path: "file.txt", oldText: "before", newText: "after" };
  const entries = groupTrajectoryEvents([
    makeEvent(1, { toolCallId: "tool", content: [{ text: "output" }, diff] }),
    makeEvent(2, { toolCallId: "tool", content: [diff] }),
  ]);
  expect(entries[0]).toMatchObject({ content: ["output"], edits: [{ path: "file.txt" }] });
});

it("deduplicates in-app notices and supports dismissal and timed fade", () => {
  vi.useFakeTimers();
  render(<NotificationViewport />);
  act(() => {
    notifyInApp("Could not save the setting.", "error");
    notifyInApp("Could not save the setting.", "error");
  });
  expect(screen.getAllByRole("alert")).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "Dismiss notification" }));
  expect(screen.queryByRole("alert")).toBeNull();

  act(() => notifyInApp("Settings saved.", "success"));
  act(() => vi.advanceTimersByTime(6500));
  expect(screen.getByRole("status").parentElement?.parentElement?.classList.contains("opacity-0")).toBe(true);
  act(() => vi.advanceTimersByTime(220));
  expect(screen.queryByRole("status")).toBeNull();
});

describe("Opening project folders", () => {
  it("uses the desktop directory picker and preserves cancellation", async () => {
    const selectProjectFolder = vi.fn().mockResolvedValueOnce("C:\\Code\\Project").mockResolvedValueOnce(null);
    vi.stubGlobal("metaHarnessDesktop", { selectProjectFolder });
    const createAndSelectProject = vi.fn().mockResolvedValue(undefined);
    useAppStore.setState({ createAndSelectProject });
    const { openProjectWithNativeOrModal } = useAppStore.getState();
    await openProjectWithNativeOrModal();
    await openProjectWithNativeOrModal();
    expect(createAndSelectProject).toHaveBeenCalledExactlyOnceWith("C:\\Code\\Project");
    expect(useAppStore.getState().folderModalOpen).toBe(false);
  });

  it("replaces a pending locations request when browsing to a typed path", async () => {
    const listing = vi.spyOn(api, "listFs")
      .mockImplementationOnce((_path, signal) => new Promise((_, reject) => {
        signal?.addEventListener("abort", () => reject(signal.reason), { once: true });
      }))
      .mockResolvedValueOnce({ current: "/workspace", parent: "/", entries: [] });
    render(<FolderPickerModal onClose={vi.fn()} onSelect={vi.fn()} />);
    expect(screen.getByText("Reading directories…")).toBeTruthy();

    fireEvent.change(screen.getByRole("textbox"), { target: { value: "/workspace" } });
    fireEvent.click(screen.getByRole("button", { name: "Go" }));

    await screen.findByText(/No subdirectories here/);
    expect(listing.mock.calls[0][1]?.aborted).toBe(true);
    expect(listing.mock.calls[1][0]).toBe("/workspace");
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("creates a folder in the shared workspace and selects it for opening", async () => {
    const path = "/workspace/New project";
    const list = vi.spyOn(api, "listFs")
      .mockResolvedValueOnce({ root: "/workspace", current: "", parent: null, entries: [] })
      .mockResolvedValueOnce({ root: "/workspace", current: path, parent: "/workspace", entries: [] });
    const create = vi.spyOn(api, "createFolder").mockResolvedValue({ path });
    const open = vi.fn().mockResolvedValue(undefined);
    render(<FolderPickerModal onClose={vi.fn()} onSelect={open} />);
    fireEvent.click(await screen.findByRole("button", { name: "New folder" }));
    fireEvent.change(screen.getByRole("textbox", { name: "New folder name" }), { target: { value: "New project" } });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Create" })); });

    await waitFor(() => expect(list.mock.calls[1]?.[0]).toBe(path));
    expect(create).toHaveBeenCalledWith("/workspace", "New project", expect.any(AbortSignal));
    await screen.findByText(path);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Open project" })); });
    expect(open).toHaveBeenCalledWith(path, expect.any(AbortSignal));
  });

  it("suggests a clone directory and can clone directly into the current folder", async () => {
    vi.spyOn(api, "listFs").mockResolvedValue({ root: "/workspace", current: "/workspace", parent: null, entries: [] });
    const clone = vi.fn().mockRejectedValueOnce(new Error("The destination contains existing files.")).mockResolvedValueOnce(undefined);
    const open = vi.fn();
    render(<FolderPickerModal onClose={vi.fn()} onSelect={open} onClone={clone} />);
    fireEvent.click(await screen.findByRole("button", { name: "Clone repository" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Repository URL" }), { target: { value: "https://github.com/owner/demo.git" } });
    const destination = screen.getByRole<HTMLInputElement>("textbox", { name: "Destination folder" });
    expect(destination.value).toBe("/workspace/demo");
    fireEvent.click(screen.getByRole("button", { name: "Use current folder" }));
    expect(destination.value).toBe("/workspace");
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Clone and open" })); });
    expect((await screen.findByRole("alert")).textContent).toContain("The destination contains existing files.");
    expect(clone).toHaveBeenCalledWith("https://github.com/owner/demo.git", "/workspace", expect.any(AbortSignal));
    fireEvent.change(destination, { target: { value: "/workspace/custom name" } });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Clone and open" })); });
    expect(clone).toHaveBeenLastCalledWith("https://github.com/owner/demo.git", "/workspace/custom name", expect.any(AbortSignal));
    expect(open).not.toHaveBeenCalled();
  });

  it("opens the project returned by the clone request", async () => {
    const project = { id: "cloned", name: "Demo", root_path: "/workspace/demo", is_git_repo: true, created_at: 0, last_opened_at: 1 };
    const clone = vi.spyOn(api, "cloneProject").mockResolvedValue({ project });
    const selectProject = vi.fn().mockResolvedValue(undefined);
    useAppStore.setState({ folderModalOpen: true, projectPickerMode: "clone", selectProject });
    await useAppStore.getState().cloneAndSelectProject("git@example.org:demo.git", project.root_path);
    expect(clone).toHaveBeenCalledWith("git@example.org:demo.git", project.root_path, undefined);
    expect(selectProject).toHaveBeenCalledWith(project.id);
    expect(useAppStore.getState()).toMatchObject({ projects: [project], folderModalOpen: false });
  });

  it("pulls the selected local project and reports the result", async () => {
    const project = { id: "demo", name: "Demo", root_path: "/workspace/demo", is_git_repo: true, created_at: 0, last_opened_at: 1 };
    useAppStore.setState({ activeProjectId: project.id, projects: [project] });
    const pull = vi.spyOn(api, "gitPullProject").mockResolvedValueOnce({ message: "Updated main to its upstream." })
      .mockRejectedValueOnce(new Error("Set an upstream for main before pulling."));
    vi.spyOn(api, "projectUpstream").mockResolvedValue({ upstream: { ahead: 0, behind: 2 } });
    vi.spyOn(api, "projectDirectory").mockResolvedValue({ entries: [] });
    render(<Sidebar />);
    expect(screen.queryByRole("button", { name: "Pull from upstream" })).toBeNull();
    const files = screen.getByRole("button", { name: "Files" });
    fireEvent.click(files);
    const toolbarButton = await screen.findByRole<HTMLButtonElement>("button", { name: /^Git$/ });
    toolbarButton.focus();
    fireEvent.keyDown(toolbarButton, { key: "f", ctrlKey: true });
    expect(document.activeElement).toBe(screen.getByRole("searchbox", { name: "Filter workspace files" }));
    fireEvent.click(toolbarButton);
    fireEvent.click(await screen.findByRole("menuitem", { name: /^Pull from upstream/ }));
    expect(toolbarButton.disabled).toBe(true);
    await waitFor(() => expect(useInAppNotifications.getState().items).toContainEqual(
      expect.objectContaining({ message: "Updated main to its upstream.", severity: "success" }),
    ));
    expect(pull).toHaveBeenCalledWith(project.id);
    fireEvent.click(toolbarButton);
    fireEvent.click(await screen.findByRole("menuitem", { name: /^Pull from upstream/ }));
    await waitFor(() => expect(useInAppNotifications.getState().items).toContainEqual(
      expect.objectContaining({ message: "Set an upstream for main before pulling.", severity: "error" }),
    ));
  });

  it("pushes from the selected project's Files toolbar and reports the result", async () => {
    const project = { id: "demo", name: "Demo", root_path: "/workspace/demo", is_git_repo: true, created_at: 0, last_opened_at: 1 };
    useAppStore.setState({ activeProjectId: project.id, projects: [project] });
    const push = vi.spyOn(api, "gitPushProject").mockResolvedValue({ message: "Pushed main to origin/main." });
    vi.spyOn(api, "projectUpstream").mockResolvedValue({ upstream: { ahead: 2, behind: 0 } });
    vi.spyOn(api, "projectDirectory").mockResolvedValue({ entries: [] });
    render(<Sidebar />);
    fireEvent.click(screen.getByRole("button", { name: "Files" }));
    fireEvent.click(await screen.findByRole("button", { name: /^Git$/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /^Push to upstream/ }));
    await waitFor(() => expect(useInAppNotifications.getState().items).toContainEqual(
      expect.objectContaining({ message: "Pushed main to origin/main.", severity: "success" }),
    ));
    expect(push).toHaveBeenCalledExactlyOnceWith(project.id, undefined);
  });

  it("searches beyond the first repository page and keeps the selected clone destination", async () => {
    vi.spyOn(api, "listFs").mockResolvedValue({ root: "/workspace", current: "/workspace", parent: null, entries: [] });
    vi.spyOn(api, "githubSettings").mockResolvedValue({ status: "connected", login: "fixture", agents: {
      available: false, enabled: false, revocation_pending: false,
    } });
    const pages = vi.spyOn(api, "githubRepositories")
      .mockResolvedValueOnce({ repositories: [{ full_name: "fixture/public", private: false }], next_page: 2 })
      .mockResolvedValueOnce({ repositories: [{ full_name: "example/team-tool", private: true }], next_page: 4 })
      .mockResolvedValueOnce({ repositories: [{ full_name: "another-org/private-library", private: true }], next_page: null });
    const clone = vi.fn().mockResolvedValue(undefined);
    render(<FolderPickerModal onClose={vi.fn()} onSelect={vi.fn()} onClone={clone} initialMode="clone" />);
    fireEvent.change(await screen.findByRole("textbox", { name: "Repository URL" }), { target: { value: "https://git.example/manual.git" } });
    const destination = screen.getByRole<HTMLInputElement>("textbox", { name: "Destination folder" });
    fireEvent.change(destination, { target: { value: "/workspace/chosen" } });
    fireEvent.click(screen.getByRole("button", { name: "GitHub" }));
    expect(await screen.findByRole("button", { name: "fixture/public" })).toBeTruthy();
    expect(pages.mock.calls.map(([page]) => page)).toEqual([1]);
    const search = screen.getByRole("searchbox", { name: "Search GitHub repositories" });
    fireEvent.change(search, { target: { value: "PRIVATE-LIBRARY" } });
    fireEvent.keyDown(search, { key: "Enter" });
    expect(clone).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByRole("button", { name: "another-org/private-library Private" }));
    expect(pages.mock.calls.map(([page]) => page)).toEqual([1, 2, 4]);
    expect(destination.value).toBe("/workspace/chosen");
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Clone and open" })); });
    expect(clone).toHaveBeenCalledExactlyOnceWith(
      "https://github.com/another-org/private-library.git", "/workspace/chosen", expect.any(AbortSignal), "another-org/private-library",
    );
    fireEvent.click(screen.getByRole("button", { name: "Repository URL" }));
    expect(screen.getByRole<HTMLInputElement>("textbox", { name: "Repository URL" }).value).toBe("https://git.example/manual.git");
    expect(destination.value).toBe("/workspace/chosen");
  });

  it("retries the failed GitHub page after the search is cleared", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "listFs").mockResolvedValue({ current: "/workspace", parent: null, entries: [] });
    vi.spyOn(api, "githubSettings").mockResolvedValue({ status: "connected", login: "fixture", agents: {
      available: false, enabled: false, revocation_pending: false,
    } });
    const pages = vi.spyOn(api, "githubRepositories")
      .mockResolvedValueOnce({ repositories: [{ full_name: "fixture/one", private: false }], next_page: 2 })
      .mockRejectedValueOnce(new Error("temporary failure"))
      .mockResolvedValueOnce({ repositories: [{ full_name: "fixture/two", private: false }], next_page: null });
    await act(async () => { render(<FolderPickerModal onClose={vi.fn()} onSelect={vi.fn()} onClone={vi.fn()} initialMode="clone" />); });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "GitHub" })); });
    expect(screen.getByRole("button", { name: "fixture/one" })).toBeTruthy();
    const search = screen.getByRole("searchbox");
    fireEvent.change(search, { target: { value: "two" } });
    await act(async () => { await vi.advanceTimersByTimeAsync(220); });
    const retry = screen.getByRole("button", { name: "Retry loading repositories" });
    fireEvent.change(search, { target: { value: "" } });
    await act(async () => { await vi.advanceTimersByTimeAsync(220); });
    await act(async () => { fireEvent.click(retry); });
    expect(screen.getByRole("button", { name: "fixture/two" })).toBeTruthy();
    expect(pages.mock.calls.map(([page]) => page)).toEqual([1, 2, 2]);
  });

  it.each([
    { status: "missing", action: "Open GitHub settings" },
    { status: "signed_out", action: "Connect to GitHub" },
    { status: "unavailable", action: "Connect to GitHub" },
  ] as const)("routes a $status GitHub picker to Settings and keeps manual URLs available", async ({ status, action }) => {
    vi.spyOn(api, "listFs").mockResolvedValue({ current: "/workspace", parent: null, entries: [] });
    vi.spyOn(api, "githubSettings").mockResolvedValue({ status, login: null, agents: {
      available: false, enabled: false, revocation_pending: false,
    } });
    const pages = vi.spyOn(api, "githubRepositories");
    render(<FolderPickerModal onClose={vi.fn()} onSelect={vi.fn()} onClone={vi.fn()} initialMode="clone" />);
    fireEvent.click(screen.getByRole("button", { name: "GitHub" }));
    fireEvent.click(await screen.findByRole("button", { name: action }));
    expect(pages).not.toHaveBeenCalled();
    expect(useAppStore.getState()).toMatchObject({ settingsOpen: true, settingsSection: "github" });
    expect(screen.getByRole("button", { name: "Repository URL" })).toBeTruthy();
  });

  it("checks an SSH host and driver, displays errors, and opens the verified repository", async () => {
    vi.spyOn(api, "listFs").mockResolvedValue({ current: "/workspace", parent: "/", entries: [] });
    const check = vi.spyOn(api, "checkSshProject")
      .mockRejectedValueOnce(new Error("Host key verification failed."))
      .mockResolvedValueOnce({ ssh_target: "dev@host", ssh_remote_path: "/repo", driver: { driver: "fuse3", available: false, detail: "Install fusermount3." } })
      .mockResolvedValueOnce({ ssh_target: "dev@host", ssh_remote_path: "/repo", driver: { driver: "fuse3", available: true, detail: "FUSE is available." } });
    const onOpenSsh = vi.fn().mockResolvedValue(undefined);
    render(<FolderPickerModal onClose={vi.fn()} onSelect={vi.fn()} onOpenSsh={onOpenSsh} />);
    await screen.findByText(/No subdirectories here/);
    fireEvent.click(screen.getByRole("tab", { name: "Remote SSH (Beta)" }));
    expect(screen.getByRole("dialog", { name: "Open SSH repository (Beta)" })).toBeTruthy();
    expect(screen.getByText(/Harnesses run on the Meta-Harness host.+WinFsp/)).toBeTruthy();
    fireEvent.change(screen.getByRole("textbox", { name: "SSH target" }), { target: { value: "dev@host" } });
    fireEvent.change(screen.getByRole("textbox", { name: "Remote repository path" }), { target: { value: "/repo/subdir" } });
    const test = screen.getByRole("button", { name: "Test connection & driver" });
    const open = screen.getByRole<HTMLButtonElement>("button", { name: "Open project" });
    await act(async () => { fireEvent.click(test); });
    expect(screen.getByRole("alert").textContent).toContain("Host key verification failed.");
    expect(check).toHaveBeenCalledWith({ ssh_target: "dev@host", ssh_remote_path: "/repo/subdir" }, expect.any(AbortSignal));
    await act(async () => { fireEvent.click(test); });
    expect(screen.getByRole("alert").textContent).toContain("Install fusermount3.");
    expect(open.disabled).toBe(true);
    await act(async () => { fireEvent.click(test); });
    expect(screen.getByRole("status").textContent).toContain("FUSE is available.");
    await act(async () => { fireEvent.click(open); });
    expect(onOpenSsh).toHaveBeenCalledExactlyOnceWith({ ssh_target: "dev@host", ssh_remote_path: "/repo" }, expect.any(AbortSignal));
  });

  it("opens directly in SSH mode without listing local folders and submits the SSH form", async () => {
    const list = vi.spyOn(api, "listFs").mockResolvedValue({ current: "/workspace", parent: "/", entries: [] });
    vi.spyOn(api, "checkSshProject").mockResolvedValue({
      ssh_target: "dev@host", ssh_remote_path: "/repo", repository_state: "ready",
      driver: { driver: "fuse3", available: true, detail: "FUSE is available." },
    });
    const onOpenSsh = vi.fn().mockResolvedValue(undefined);
    render(<FolderPickerModal initialMode="ssh" onClose={vi.fn()} onSelect={vi.fn()} onOpenSsh={onOpenSsh} />);
    const target = screen.getByRole<HTMLInputElement>("textbox", { name: "SSH target" });
    const path = screen.getByRole<HTMLInputElement>("textbox", { name: "Remote repository path" });
    const open = screen.getByRole<HTMLButtonElement>("button", { name: "Open project" });
    expect(list).not.toHaveBeenCalled();
    expect(open.form).toBe(target.form);
    expect(open.type).toBe("submit");
    fireEvent.change(target, { target: { value: " dev@host " } });
    fireEvent.change(path, { target: { value: " /repo " } });
    await act(async () => { fireEvent.submit(screen.getByRole("form", { name: "Remote SSH" })); });
    expect(onOpenSsh).toHaveBeenCalledExactlyOnceWith({ ssh_target: "dev@host", ssh_remote_path: "/repo" }, expect.any(AbortSignal));
    fireEvent.click(screen.getByRole("tab", { name: "Local folder" }));
    await waitFor(() => expect(list).toHaveBeenCalledOnce());
  });

  it.each([
    ["missing", "The remote folder is not a Git repository.", "Initialize Git", "initialize"],
    ["empty", "The remote Git repository has no commits.", "Create initial commit", "initial_commit"],
  ] as const)("offers an explicit SSH setup action for a %s repository", async (state, message, actionLabel, action) => {
    const location = { ssh_target: "dev@host", ssh_remote_path: "/repo" };
    const driver = { driver: "fuse3" as const, available: true, detail: "FUSE is available." };
    vi.spyOn(api, "checkSshProject").mockResolvedValue({
      ...location, driver, repository_state: state, repository_message: message,
    });
    const initialize = vi.spyOn(api, "initializeSshProject").mockResolvedValue({
      ...location, driver, repository_state: "ready",
    });
    const onOpenSsh = vi.fn().mockResolvedValue(undefined);
    render(<FolderPickerModal initialMode="ssh" onClose={vi.fn()} onSelect={vi.fn()} onOpenSsh={onOpenSsh} />);
    fireEvent.change(screen.getByRole("textbox", { name: "SSH target" }), { target: { value: location.ssh_target } });
    fireEvent.change(screen.getByRole("textbox", { name: "Remote repository path" }), { target: { value: location.ssh_remote_path } });

    const open = screen.getByRole<HTMLButtonElement>("button", { name: "Open project" });
    await act(async () => { fireEvent.click(open); });
    expect(screen.getByText(message)).toBeTruthy();
    expect(open.disabled).toBe(true);
    expect(initialize).not.toHaveBeenCalled();

    await act(async () => { fireEvent.click(screen.getByRole("button", { name: actionLabel })); });
    expect(initialize).toHaveBeenCalledExactlyOnceWith(location, action, expect.any(AbortSignal));
    expect(open.disabled).toBe(false);
    await act(async () => { fireEvent.click(open); });
    expect(onOpenSsh).toHaveBeenCalledExactlyOnceWith(location, expect.any(AbortSignal));
  });

  it("browses an SSH home, opens a child folder, and returns to its parent", async () => {
    const home = {
      current: "/home/dev", parent: "/home", truncated: false,
      entries: [{ name: "workspace", path: "/home/dev/workspace" }],
    };
    const browse = vi.spyOn(api, "browseSshFolders")
      .mockResolvedValueOnce(home)
      .mockResolvedValueOnce({ current: "/home/dev/workspace", parent: "/home/dev", entries: [], truncated: false })
      .mockResolvedValueOnce(home);
    render(<FolderPickerModal initialMode="ssh" onClose={vi.fn()} onSelect={vi.fn()} onOpenSsh={vi.fn()} />);
    fireEvent.change(screen.getByRole("textbox", { name: "SSH target" }), { target: { value: "dev@host" } });
    const path = screen.getByRole<HTMLInputElement>("textbox", { name: "Remote repository path" });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Browse remote folders" })); });
    expect(path.value).toBe("/home/dev");
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "workspace" })); });
    expect(path.value).toBe("/home/dev/workspace");
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Up to parent" })); });
    expect(path.value).toBe("/home/dev");
    expect(browse.mock.calls.map(([target, path]) => [target, path])).toEqual([
      ["dev@host", ""], ["dev@host", "/home/dev/workspace"], ["dev@host", "/home/dev"],
    ]);
  });

  it("moves selection and focus together between project location tabs", async () => {
    vi.spyOn(api, "listFs").mockResolvedValue({ current: "/workspace", parent: "/", entries: [] });
    render(<FolderPickerModal onClose={vi.fn()} onSelect={vi.fn()} onOpenSsh={vi.fn()} />);
    await screen.findByText(/No subdirectories here/);
    const tabs = within(screen.getByRole("tablist", { name: "Project location" }));
    const local = tabs.getByRole("tab", { name: "Local folder", selected: true });
    const remote = tabs.getByRole("tab", { name: "Remote SSH (Beta)", selected: false });
    expect(local.tabIndex).toBe(0);
    expect(remote.tabIndex).toBe(-1);
    fireEvent.keyDown(local, { key: "ArrowRight" });
    expect(document.activeElement).toBe(remote);
    expect(tabs.getByRole("tab", { name: "Remote SSH (Beta)", selected: true })).toBe(remote);
    expect(screen.getByRole("tabpanel", { name: "Remote SSH (Beta)" }).id).toBe(remote.getAttribute("aria-controls"));
    fireEvent.keyDown(remote, { key: "Home" });
    expect(document.activeElement).toBe(local);
    expect(screen.getByRole("tabpanel", { name: "Local folder" }).id).toBe(local.getAttribute("aria-controls"));
  });

  it("shows SSH badges and the remote repository address in the sidebar, and exposes standalone SSH/Clone shortcuts only in desktop mode", () => {
    const project = { id: "ssh-project", kind: "ssh" as const, name: "Remote work", root_path: "/local/mount", ssh_target: "dev@host", ssh_remote_path: "/repo", is_git_repo: true, created_at: 0, last_opened_at: 1 };
    useAppStore.setState({ activeProjectId: project.id, projects: [project] });
    const { rerender } = render(<Sidebar />);
    expect(screen.queryByRole("button", { name: "Open SSH repository (Beta)" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Clone repository" })).toBeNull();
    const active = screen.getByRole("button", { name: /Remote work SSH/ });
    expect(within(active).getByText("SSH")).toBeTruthy();
    fireEvent.click(active);
    expect(screen.getByText("dev@host:/repo")).toBeTruthy();
    expect(screen.getAllByText("SSH")).toHaveLength(2);

    vi.stubGlobal("metaHarnessDesktop", { selectProjectFolder: async () => null });
    rerender(<Sidebar />);
    expect(screen.getByRole("button", { name: "Clone repository" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Open SSH repository (Beta)" })).toBeTruthy();
  });

  it("selects the opened project without reloading the project list", async () => {
    const project = { id: "p_1", name: "workspace", root_path: "/workspace", is_git_repo: false, created_at: 0, last_opened_at: 1 };
    const refresh = vi.spyOn(api, "listProjects");
    vi.spyOn(api, "createProject").mockResolvedValue({ project });
    const selectProject = vi.fn().mockResolvedValue(undefined);
    useAppStore.setState({ folderModalOpen: true, selectProject });

    await useAppStore.getState().createAndSelectProject(project.root_path);

    expect(refresh).not.toHaveBeenCalled();
    expect(selectProject).toHaveBeenCalledWith(project.id);
    expect(useAppStore.getState()).toMatchObject({ projects: [project], folderModalOpen: false });
  });
});

it("hides the timeline for a completed turn with no recorded activity", () => {
  const { container } = render(<TurnActivityTimeline turnId="empty" sessionId="session" actor="@codex"
    streaming={false} waitingForApproval={false} intermediateNotes={[]} />);
  expect(container.childElementCount).toBe(0);
});

it("delivers enabled desktop notifications for activity in another session", () => {
  const notify = vi.fn().mockResolvedValue(true);
  vi.stubGlobal("metaHarnessDesktop", { notify });
  useAppStore.setState({ notificationPreferences: { approval_requests: true, turn_completions: false } });
  const store = useAppStore.getState();
  store.handleWsEvent({ type: "activity.notification", session_id: "other", member_handle: "codex", kind: "approval_required", id: "approval" });
  store.handleWsEvent({ type: "activity.notification", session_id: "other", member_handle: "claude", kind: "turn_completed", id: "turn" });
  expect(notify).toHaveBeenCalledExactlyOnceWith("@codex is waiting for approval.", "other");
});

it("checks shared Antigravity usage on request and keeps it separate from the private quota", async () => {
  const original = useAppStore.getState().quotas;
  const check = vi.spyOn(api, "checkSharedUsage")
    .mockResolvedValueOnce({ windows: [{ id: "shared", label: "Shared daily", remaining_pct: 63, resets_at: null, window_mins: null }] })
    .mockRejectedValueOnce(new Error("Sign in to the shared CLI profile."));
  render(<SharedAntigravityUsage adapterId="antigravity" />);
  expect(check).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Check shared CLI usage" }));
  await screen.findByText("63% left");
  expect(useAppStore.getState().quotas).toBe(original);
  fireEvent.click(screen.getByRole("button", { name: "Check shared CLI usage" }));
  expect((await screen.findByRole("alert")).textContent).toContain("Sign in to the shared CLI profile");
  expect(screen.queryByText("63% left")).toBeNull();
});

it("shows direct fallback and recovery from a manual proxy check", async () => {
  const fallback = { host: "proxy.example:8080", checked_at: 1, proxy_not_used: true, desktop_override: true, generation: 1 };
  vi.spyOn(api, "proxyStatus").mockResolvedValue(fallback);
  vi.spyOn(api, "serviceLatency").mockResolvedValue({ measured_at: 1, generation: 1, measurements: [] });
  const check = vi.spyOn(api, "checkProxy").mockResolvedValue({ ...fallback, checked_at: 2, proxy_not_used: false, generation: 2 });
  render(<NetworkSettings />);
  await screen.findByText("Proxy not used");
  expect(screen.queryByRole("alert")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Check now" }));
  await screen.findByText("Proxy active");
  expect(check).toHaveBeenCalledTimes(1);
});

it("keeps direct connections disabled when fail-closed proxy checks fail", async () => {
  const unreachable = {
    host: "egress-proxy:3128",
    checked_at: 1,
    proxy_not_used: false,
    fail_closed: true,
    proxy_unreachable: true,
    desktop_override: false,
    generation: 1,
  };
  vi.spyOn(api, "proxyStatus").mockResolvedValue(unreachable);
  vi.spyOn(api, "serviceLatency").mockResolvedValue({ measured_at: 1, generation: 1, measurements: [] });
  const check = vi.spyOn(api, "checkProxy").mockResolvedValue({
    ...unreachable,
    checked_at: 2,
    proxy_unreachable: false,
    detected_time_zone: "Asia/Tokyo",
    generation: 2,
  });
  render(<NetworkSettings />);
  await screen.findByText("Proxy unreachable (fail-closed)");
  expect(screen.getByText("egress-proxy:3128")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Check now" }));
  await screen.findByText("Proxy active (fail-closed)");
  await screen.findByText("Asia/Tokyo");
  expect(check).toHaveBeenCalledTimes(1);
});

it("requires confirmation before saving an unreachable desktop proxy", async () => {
  const automatic = { host: null, checked_at: null, proxy_not_used: false, desktop_override: false, generation: 1 };
  const direct = { host: "proxy.example:8080", checked_at: 2, proxy_not_used: true, desktop_override: true, generation: 2 };
  vi.spyOn(api, "proxyStatus").mockResolvedValue(automatic);
  vi.spyOn(api, "serviceLatency").mockResolvedValue({ measured_at: 1, generation: 1, measurements: [] });
  const saveProxy = vi.fn().mockResolvedValueOnce({ saved: false, status: automatic })
    .mockResolvedValueOnce({ saved: true, status: direct });
  vi.stubGlobal("metaHarnessDesktop", { saveProxy });
  render(<NetworkSettings />);
  await screen.findByText("Direct connection");
  fireEvent.change(screen.getByRole("textbox", { name: "Proxy URL" }), { target: { value: "proxy.example:8080" } });
  fireEvent.click(screen.getByRole("button", { name: "Save proxy" }));
  await screen.findByText(/failed the internet check/);
  expect(screen.getByText("Direct connection")).toBeTruthy();
  expect(saveProxy).toHaveBeenCalledExactlyOnceWith("proxy.example:8080", false);
  fireEvent.click(screen.getByRole("button", { name: "Save anyway" }));
  await screen.findByText("Proxy not used");
  expect(saveProxy).toHaveBeenLastCalledWith("proxy.example:8080", true);
});

it("exposes authentication and persistent package installs to remote browsers", async () => {
  useAppStore.setState({ settingsSection: "appearance", remoteAccess: false });
  const pkg = { name: "sqlite", executable: "sqlite3", installed: false };
  vi.spyOn(api, "packageStatus")
    .mockResolvedValueOnce({ packages: [pkg], installing: null, error: null })
    .mockResolvedValue({ packages: [{ ...pkg, installed: true }], installing: null, error: null });
  const install = vi.spyOn(api, "installPackage").mockResolvedValue({});
  render(<SettingsDialog onClose={() => {}} />);
  expect(screen.queryByRole("button", { name: "Authentication" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Packages" })).toBeNull();
  act(() => useAppStore.setState({ remoteAccess: true }));
  fireEvent.click(screen.getByRole("button", { name: "Authentication" }));
  expect(screen.getByRole("button", { name: "Log out" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Packages" }));
  const filter = await screen.findByRole("searchbox", { name: "Search packages" });
  fireEvent.change(filter, { target: { value: "unlisted" } });
  expect(await screen.findByText("No matching packages.")).toBeTruthy();
  fireEvent.change(filter, { target: { value: "SQLITE3" } });
  const installButton = await screen.findByRole("button", { name: "Install sqlite" });
  await act(async () => { fireEvent.click(installButton); });
  expect(install).toHaveBeenCalledExactlyOnceWith("sqlite");
  expect((await screen.findByRole("button", { name: "Installed sqlite" }) as HTMLButtonElement).disabled).toBe(true);
});

it("shows measured response times, HTTP status, and timeouts in Network settings", async () => {
  vi.spyOn(api, "proxyStatus").mockResolvedValue({ host: null, checked_at: null, proxy_not_used: false, desktop_override: false, generation: 1 });
  const browser = vi.spyOn(api, "clientLatency").mockResolvedValue(48);
  const measure = vi.spyOn(api, "serviceLatency").mockResolvedValue({ measured_at: 1, generation: 1, measurements: [
    { service: "chatgpt", ttfb_ms: 123, http_status: 403, timed_out: false },
    { service: "gemini", ttfb_ms: 357, http_status: 200, timed_out: false },
    { service: "claude", ttfb_ms: null, http_status: null, timed_out: true },
  ] });
  render(<NetworkSettings />);
  fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
  await screen.findByText("48 ms");
  expect(browser).toHaveBeenCalledTimes(1);
  expect(measure).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Measure latency" }));
  await screen.findByText("123 ms");
  expect(screen.getByText("HTTP 403")).toBeTruthy();
  expect(screen.getByText("357 ms")).toBeTruthy();
  expect(screen.getByText("Timed out")).toBeTruthy();
  fireEvent.click(await screen.findByRole("button", { name: "Measure latency" }));
  await waitFor(() => expect(measure).toHaveBeenCalledTimes(2));
});

it("switches away from a session while its background deletion is pending", async () => {
  const session = {
    id: "old", project_id: null, title: "Old session", base_branch: null, base_commit_sha: null,
    integration_branch: null, integration_wt_path: null, isolation_mode: "shared_cwd" as const,
    orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
    permission_policy: "require_approval" as const, working_summary: "", created_at: 0, updated_at: 0,
  };
  const next = { ...session, id: "next", title: "Next session" };
  const selectSession = vi.fn().mockResolvedValue(undefined);
  useAppStore.setState({ activeSession: session, sessions: [session, next], selectSession });
  let complete!: () => void;
  vi.spyOn(api, "deleteSession").mockImplementation(() => new Promise((resolve) => {
    complete = () => resolve({ deleted: true });
  }));
  const deleting = useAppStore.getState().deleteSessionById(session.id);
  expect(useAppStore.getState().deletingSessionIds).toEqual([session.id]);
  expect(selectSession).toHaveBeenCalledWith(next.id);
  complete();
  await deleting;
  expect(useAppStore.getState().deletingSessionIds).toEqual([]);
  expect(useAppStore.getState().sessions).toEqual([next]);
});

it("retries a failed welcome-screen send in the same session", async () => {
  const session = {
    id: "s_0123456789", project_id: null, title: "New session", base_branch: null, base_commit_sha: null,
    integration_branch: null, integration_wt_path: null, isolation_mode: "shared_cwd" as const,
    orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
    permission_policy: "require_approval" as const, working_summary: "", created_at: 0, updated_at: 0,
  };
  const selectSession = vi.fn().mockResolvedValue(undefined);
  useAppStore.setState({ selectSession });
  const create = vi.spyOn(api, "createStandaloneSession").mockResolvedValue({ session, members: [] });
  const post = vi.spyOn(api, "postMessage")
    .mockRejectedValueOnce(new Error("Connection lost"))
    .mockResolvedValueOnce({ message: {
      id: "message", seq: 1, session_id: session.id, chain_id: "chain", parent_msg_id: null,
      sender_kind: "user", sender_id: "user", recipients: [], kind: "text", content: "Hello",
      turn_id: null, metadata: {}, created_at: 0,
    } });
  const { sendMessage, updateComposerDraft } = useAppStore.getState();
  const settings = { orchestrator_member: "claude", confirm_before_dispatch: true, permission_policy: "require_approval" as const };
  const patch = vi.spyOn(api, "patchSession").mockResolvedValue({ session });
  updateComposerDraft("welcome:", () => ({ settings }));
  expect(create).not.toHaveBeenCalled();
  expect(patch).not.toHaveBeenCalled();
  await expect(sendMessage("Hello")).rejects.toThrow("Connection lost");
  expect(selectSession).not.toHaveBeenCalled();
  expect(useAppStore.getState().sessions).toEqual([]);
  await sendMessage("Hello");
  expect(create).toHaveBeenCalledTimes(1);
  expect(create).toHaveBeenCalledWith(expect.objectContaining(settings));
  expect(patch).toHaveBeenCalledExactlyOnceWith(session.id, settings);
  expect(useAppStore.getState().composerDrafts["welcome:"]?.settings).toBeUndefined();
  expect(post.mock.calls.map(([id]) => id)).toEqual([session.id, session.id]);
  expect(selectSession).toHaveBeenCalledExactlyOnceWith(session.id);
});

it.each([undefined, 4])("applies the hop limit %s on first-send retry", async (maxHops) => {
  const session = { ...testSession, max_hops: 11 };
  const store = createAppStore();
  store.setState({ selectSession: vi.fn().mockResolvedValue(undefined) });
  const create = vi.spyOn(api, "createStandaloneSession").mockResolvedValue({ session, members: [] });
  const patch = vi.spyOn(api, "patchSession").mockImplementation(async (_id, settings) => ({
    session: { ...session, max_hops: settings.max_hops ?? 2 },
  }));
  const post = vi.spyOn(api, "postMessage")
    .mockRejectedValueOnce(new Error("Connection lost"))
    .mockResolvedValueOnce({ message: { ...cachedChatMessage, session_id: session.id } });
  const { sendMessage, updateComposerDraft } = store.getState();
  const key = composerDraftKey(undefined, null);
  updateComposerDraft(key, () => ({ settings: { max_hops: 2 } }));
  await expect(sendMessage("Hello")).rejects.toThrow("Connection lost");
  expect(patch).toHaveBeenNthCalledWith(1, session.id, { max_hops: 2 });

  updateComposerDraft(key, () => ({ settings: { max_hops: maxHops } }));
  await sendMessage("Hello");
  expect(create).toHaveBeenCalledOnce();
  expect(patch).toHaveBeenNthCalledWith(2, session.id, { max_hops: maxHops ?? 11 });
  expect(post.mock.calls.map(([id]) => id)).toEqual([session.id, session.id]);
});

it("keeps a new session draft across tab switches without creating a sidebar entry", async () => {
  const session: Session = {
    id: "s_existing", project_id: null, title: "Existing chat", base_branch: null, base_commit_sha: null,
    integration_branch: null, integration_wt_path: null, isolation_mode: "shared_cwd",
    orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
    permission_policy: "require_approval", working_summary: "", created_at: 0, updated_at: 0,
  };
  const create = vi.spyOn(api, "createStandaloneSession");
  useAppStore.setState({
    activeSession: session,
    sessions: [session],
    selectSession: async () => useAppStore.setState({ activeSession: session }),
  });
  await useAppStore.getState().openSessionTab(session.id);
  render(<><Sidebar /><WorkspaceTabs><ChatPane /></WorkspaceTabs></>);
  fireEvent.click(screen.getByRole("button", { name: "New chat" }));
  const editor = () => screen.getByRole("textbox", { name: "Message group chat" });
  editor().textContent = "Unsent draft";
  fireEvent.input(editor());
  const tabs = within(screen.getByRole("navigation", { name: "Open tabs" }));
  fireEvent.click(tabs.getByRole("button", { name: "Existing chat" }));
  fireEvent.click(tabs.getByRole("button", { name: "New session" }));
  expect(editor().textContent).toBe("Unsent draft");
  expect(create).not.toHaveBeenCalled();
  expect(useAppStore.getState().sessions).toEqual([session]);
});

it("inserts a re-run message once and keeps other workspace drafts separate", async () => {
  const message: ChatMessage = { ...cachedChatMessage, session_id: testSession.id, content: "Recheck this change" };
  useAppStore.setState({ activeSession: testSession, sessions: [testSession] });
  vi.spyOn(api, "getSession").mockResolvedValue({
    session: testSession, members: [], statuses: {}, permission_rules: [], pending_permissions: [],
  });
  vi.spyOn(api, "listMessages").mockResolvedValue({ messages: [] });
  vi.spyOn(api, "listTrajectories").mockResolvedValue({ trajectories: [] });
  vi.spyOn(api, "getSessionDiffSummary").mockResolvedValue({ diff: null });
  vi.spyOn(api, "listSkills").mockResolvedValue({ skills: [], skills_dir: "" });
  vi.spyOn(api, "getMemory").mockResolvedValue({ jobs: [], facts: [] });
  vi.spyOn(api, "listProjectWhiteboards").mockResolvedValue({ whiteboards: [] });
  const store = useAppStore.getState();
  render(<><MessageRow message={message} consultReplies={[]} onReply={vi.fn()} /><ChatPane /></>);
  const editor = () => screen.getByRole("textbox", { name: "Message group chat" });
  fireEvent.click(screen.getByRole("button", { name: "Edit in composer" }));
  expect(serializeMentionDom(editor())).toBe(message.content);
  expect(document.activeElement).toBe(editor());

  const emptyWorkspace = { sessions: [], chat: null };
  const originalWorkspace = { sessions: [testSession], chat: null };
  await act(() => store.selectProject("other-project", undefined, emptyWorkspace));
  expect(serializeMentionDom(editor())).toBe("");
  editor().textContent = "Independent project draft";
  fireEvent.input(editor());

  await act(() => store.selectProject(null, undefined, emptyWorkspace));
  expect(serializeMentionDom(editor())).toBe("");
  await act(() => store.selectProject("other-project", undefined, emptyWorkspace));
  expect(serializeMentionDom(editor())).toBe("Independent project draft");

  await act(() => store.selectProject(null, testSession.id, originalWorkspace));
  expect(serializeMentionDom(editor())).toBe(message.content);
  editor().textContent = "";
  fireEvent.input(editor());
  await act(() => store.selectProject(null, undefined, emptyWorkspace));
  await act(() => store.selectProject(null, testSession.id, originalWorkspace));
  expect(serializeMentionDom(editor())).toBe("");
});

it("keeps text typed during the first send in the newly created chat", async () => {
  const welcomeKey = composerDraftKey(undefined, null);
  const store = useAppStore.getState();
  store.startSessionDraft();
  store.updateComposerDraft(welcomeKey, () => ({ sending: true }));
  useAppStore.setState({ selectSession: vi.fn().mockResolvedValue(undefined) });
  vi.spyOn(api, "createStandaloneSession").mockResolvedValue({ session: testSession, members: [] });
  let finish!: () => void;
  const post = vi.spyOn(api, "postMessage").mockImplementation(() => new Promise((resolve) => {
    finish = () => resolve({ message: {
      id: "sent", seq: 1, session_id: testSession.id, chain_id: "chain", parent_msg_id: null,
      sender_kind: "user", sender_id: "user", recipients: [], kind: "text", content: "First message",
      turn_id: null, metadata: {}, created_at: 0,
    } });
  }));
  const sending = store.sendMessage("First message");
  await waitFor(() => expect(post).toHaveBeenCalledOnce());
  store.updateComposerDraft(welcomeKey, () => ({ text: "My follow-up" }));
  finish();
  await sending;
  const drafts = useAppStore.getState().composerDrafts;
  expect(drafts[testSession.id].text).toBe("My follow-up");
  expect(drafts[welcomeKey].text).toBe("");
});

it("shows a pending first message during workspace setup and restores a failed draft", async () => {
  useAppStore.setState({ probes: [{
    adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f", installed: true,
    resolved_command: "codex-acp", auth_detected: true, auth_hint: "Signed in", strengths: [],
  }] });
  let fail!: (error: Error) => void;
  vi.spyOn(api, "createStandaloneSession").mockImplementation(() => new Promise((_resolve, reject) => { fail = reject; }));
  const post = vi.spyOn(api, "postMessage");
  render(<ChatPane />);
  const editor = screen.getByRole("textbox", { name: "Message group chat" });
  editor.textContent = "First prompt";
  fireEvent.input(editor);
  const policy = screen.getByRole<HTMLButtonElement>("button", { name: "Approve for me, permission policy" });
  fireEvent.click(policy);
  const requireApproval = screen.getByRole<HTMLButtonElement>("button", { name: /^Require approval/ });
  expect(requireApproval.disabled).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  expect(screen.getByText("Preparing workspace…")).toBeTruthy();
  expect(screen.getByText("First prompt")).toBeTruthy();
  expect(policy.disabled).toBe(true);
  expect(requireApproval.disabled).toBe(true);
  expect(post).not.toHaveBeenCalled();
  await act(async () => fail(new Error("Workspace creation failed")));
  expect(screen.queryByText("Preparing workspace…")).toBeNull();
  expect(policy.disabled).toBe(false);
  expect(serializeMentionDom(editor)).toBe("First prompt");
});

it("reuses the message ID when retrying a draft after losing the response", async () => {
  useAppStore.setState({ probes: [{
    adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f", installed: true,
    resolved_command: "codex-acp", auth_detected: true, auth_hint: "Signed in", strengths: [],
  }] });
  const create = vi.spyOn(api, "createStandaloneSession").mockResolvedValue({ session: testSession, members: [] });
  const post = vi.spyOn(api, "postMessage").mockRejectedValue(new TypeError("Connection dropped"));
  render(<ChatPane />);
  const editor = screen.getByRole("textbox", { name: "Message group chat" });
  editor.textContent = "Retry this message";
  fireEvent.input(editor);
  const send = () => fireEvent.click(screen.getByRole("button", { name: "Send" }));
  send();
  await waitFor(() => {
    expect(post).toHaveBeenCalledOnce();
    expect(serializeMentionDom(editor)).toBe("Retry this message");
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Send" }).disabled).toBe(false);
  });
  send();
  await waitFor(() => expect(post).toHaveBeenCalledTimes(2));
  const id = post.mock.calls[0][2]?.client_message_id;
  expect(id).toBeTruthy();
  expect(post.mock.calls[1][2]?.client_message_id).toBe(id);
  expect(create).toHaveBeenCalledOnce();
});

describe("Chat approvals and image inputs", () => {
  it("only resolves approval shortcuts from the visible chat", () => {
    const resolvePermission = vi.fn().mockResolvedValue(undefined);
    useAppStore.setState({
      activeSession: testSession, activeTabId: `session:${testSession.id}`, resolvePermission,
      pendingPermissions: [{
        request_id: "pending", session_id: testSession.id, member_handle: "agent", turn_id: "turn",
        title: "Run command", detail: "", tool_kind: "terminal", suggested_pattern: null,
        options: [{ option_id: "once", label: "Allow once", kind: "allow_once" }], created_at: 0,
      }],
    });
    render(<WorkspaceTabs><ChatPane /></WorkspaceTabs>);
    act(() => useAppStore.getState().openFileTab(testSession.id, "readme.txt"));
    const approve = () => fireEvent.keyDown(window, { key: "a", code: "KeyA", altKey: true });
    approve();
    expect(resolvePermission).not.toHaveBeenCalled();
    act(() => { void useAppStore.getState().openSessionTab(testSession.id); });
    approve();
    expect(resolvePermission).toHaveBeenCalledExactlyOnceWith(testSession.id, "pending", "once");
  });

  it.each(["/compact", "/compact explain this screenshot"])("keeps the image with %s", async (command) => {
    vi.stubGlobal("URL", class extends URL {
      static createObjectURL() { return "blob:compact"; }
      static revokeObjectURL() {}
    });
    const sendMessage = vi.fn().mockRejectedValueOnce(new Error("Offline")).mockResolvedValue(undefined);
    useAppStore.setState({ activeSession: testSession, sendMessage });
    render(<Composer />);
    const editor = screen.getByRole("textbox", { name: "Message group chat" });
    editor.textContent = command;
    fireEvent.input(editor);
    const file = new File([new Uint8Array([137, 80, 78, 71])], "screen.png", { type: "image/png" });
    fireEvent.paste(editor, { clipboardData: { files: [file] } });
    const send = screen.getByRole("button", { name: "Send" });
    fireEvent.click(send);
    await waitFor(() => expect(sendMessage).toHaveBeenCalledExactlyOnceWith(command, {
      images: [{ data: "iVBORw==", mime_type: "image/png" }],
    }));
    expect(serializeMentionDom(editor)).toBe(command);
    expect(screen.getByRole("img", { name: file.name })).toBeTruthy();
    fireEvent.click(send);
    await waitFor(() => expect(screen.queryByRole("img", { name: file.name })).toBeNull());
  });

  it.each([
    { button: /Allow once/, optionId: "once", pattern: undefined },
    { button: /for session/, optionId: "always", pattern: '["git",["status"]]' },
  ])("submits $optionId approval and removes the resolved card", async ({ button, optionId, pattern }) => {
    const prompt: PendingPermissionView = {
      request_id: "permission", session_id: "session", member_handle: "codex", turn_id: "turn",
      title: "Approve command", detail: "Command details", tool_kind: "terminal", suggested_pattern: '["git",["status"]]',
      options: [
        { option_id: "once", label: "Allow once", kind: "allow_once" },
        { option_id: "always", label: "Allow for session", kind: "allow_always" },
      ], created_at: 0,
    };
    useAppStore.setState({
      activeSession: {
        id: "session", project_id: null, title: "Test", base_branch: null, base_commit_sha: null,
        integration_branch: null, integration_wt_path: null, isolation_mode: "shared_cwd", orchestrator_member: null,
        confirm_before_dispatch: false, max_hops: 6, permission_policy: "require_approval", working_summary: "",
        created_at: 0, updated_at: 0,
      },
      pendingPermissions: [prompt],
    });
    const resolve = vi.spyOn(api, "resolvePermission").mockResolvedValue({ resolved: true });
    const card: ChatMessage = {
      id: "card", seq: 1, session_id: "session", chain_id: "chain", parent_msg_id: null, sender_kind: "system",
      sender_id: "codex", recipients: [], kind: "permission_card", content: prompt.title, turn_id: "turn",
      metadata: { ...prompt }, created_at: 0,
    };
    render(<MessageRow message={card} consultReplies={[]} />);
    fireEvent.click(screen.getByRole("button", { name: button }));
    expect(resolve).toHaveBeenCalledWith("session", "permission", optionId, pattern);
    await waitFor(() => expect(screen.queryByText(/Permission Required/)).toBeNull());
  });

  it("pastes and sends an image from the composer without accompanying text", async () => {
    vi.stubGlobal("URL", class extends URL {
      static createObjectURL() { return "blob:clipboard-png"; }
      static revokeObjectURL() {}
    });
    const sendMessage = vi.fn().mockResolvedValue(undefined);
    useAppStore.setState({ sendMessage, probes: [{
      adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f", installed: true,
      resolved_command: "/usr/bin/codex", auth_detected: true, auth_hint: "Ready", strengths: [],
    }] });
    render(<Composer />);
    const file = new File([new Uint8Array([137, 80, 78, 71])], "clipboard.png", { type: "image/png" });
    fireEvent.paste(screen.getByRole("textbox", { name: "Message group chat" }), { clipboardData: { files: [file] } });
    expect(screen.getByRole("img", { name: "clipboard.png" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(sendMessage).toHaveBeenCalledWith("", {
      images: [{ mime_type: "image/png", data: "iVBORw==" }],
    }));
    await waitFor(() => expect(screen.queryByRole("img", { name: "clipboard.png" })).toBeNull());
  });
});

describe("Startup and file previews", () => {
  it("uses the authenticated workspace snapshot without serial list or chat requests", async () => {
    const session = { ...testSession, id: "bootstrap-chat" };
    const auth = vi.spyOn(api, "authStatus").mockResolvedValue({
      required: true, authenticated: true, workspace: {
        projects: [], project_id: null, sessions: [session], adapters: { adapters: {} }, probes: [],
        git_available: true, git_version: "2.55.0",
        chat: { session, members: [], messages: [], statuses: {}, permission_rules: [], pending_permissions: [] },
      },
    });
    const projects = vi.spyOn(api, "listProjects");
    const sessions = vi.spyOn(api, "listStandaloneSessions");
    const chat = vi.spyOn(api, "getSession");
    vi.spyOn(WsHubClient.prototype, "connect").mockImplementation(() => undefined);
    vi.spyOn(api, "listAdapters").mockResolvedValue({ adapters: {} });
    vi.spyOn(api, "listQuotas").mockResolvedValue({ quotas: [] });
    await useAppStore.getState().init();
    expect(auth).toHaveBeenCalledExactlyOnceWith(true);
    expect(useAppStore.getState().activeSession?.id).toBe(session.id);
    expect(useAppStore.getState().gitStatus).toEqual({ git_available: true, git_version: "2.55.0" });
    expect(projects).not.toHaveBeenCalled();
    expect(sessions).not.toHaveBeenCalled();
    expect(chat).not.toHaveBeenCalled();
  });

  it("exchanges a pairing fragment after removing credentials from the browser URL", async () => {
    const original = window.location.href;
    window.history.replaceState({}, "", "/?layout=wide#token=pairing-fixture");
    const exchange = vi.spyOn(api, "createAuthSession").mockImplementation(async () => {
      expect(window.location.search).toBe("?layout=wide");
      expect(window.location.hash).toBe("");
      return { authenticated: true };
    });
    vi.spyOn(api, "authStatus").mockResolvedValue({ required: true, authenticated: false });
    try {
      await useAppStore.getState().init();
      expect(exchange).toHaveBeenCalledExactlyOnceWith("pairing-fixture");
    } finally {
      window.history.replaceState({}, "", original);
    }
  });

  it("keeps the composer available while model and quota lookups finish", async () => {
    let connect!: () => void;
    let loadModels!: () => void;
    let loadQuota!: () => void;
    const connection = new Promise<void>((resolve) => { connect = resolve; });
    const models = new Promise<void>((resolve) => { loadModels = resolve; });
    const quota = new Promise<void>((resolve) => { loadQuota = resolve; });
    vi.spyOn(api, "authStatus").mockImplementation(async () => {
      await connection;
      return { required: false, authenticated: true };
    });
    vi.spyOn(api, "listAdapters").mockImplementation(async (_refresh, summary) => {
      if (summary) return { adapters: {} };
      await models;
      return { adapters: {}, probes: [{
        adapter_id: "antigravity", display_name: "Antigravity", accent_color: "#6366f1",
        installed: true, resolved_command: "agy",
        auth_detected: true, auth_hint: "Antigravity sign-in verified for this profile", strengths: [],
      }] };
    });
    vi.spyOn(api, "listQuotas").mockImplementation(async () => {
      await quota;
      return { quotas: [] };
    });
    vi.spyOn(api, "listProjects").mockResolvedValue({ projects: [] });
    vi.spyOn(api, "listStandaloneSessions").mockResolvedValue({ sessions: [] });
    vi.spyOn(api, "probeAdapters").mockResolvedValue({
      probes: [{
        adapter_id: "antigravity", display_name: "Antigravity", accent_color: "#6366f1",
        installed: true, resolved_command: "agy",
        auth_detected: false, auth_hint: "Separate profile sign-in is unverified.", strengths: [],
      }],
    });
    vi.spyOn(WsHubClient.prototype, "connect").mockImplementation(() => undefined);
    render(<App />);
    expect(screen.getByRole("status", { name: "Workspace startup" }).textContent).toContain("Connecting to the server");

    connect();
    await screen.findByRole("textbox", { name: "Message group chat" });
    expect(screen.getByRole("status", { name: "Workspace startup" }).textContent).toMatch(/Loading model choices.*Checking subscription usage/);

    loadModels();
    await waitFor(() => expect(screen.getByRole("status", { name: "Workspace startup" }).textContent).toBe("Checking subscription usage"));
    expect(useAppStore.getState().probes[0].auth_detected).toBe(true);
    loadQuota();
    await waitFor(() => expect(screen.queryByRole("status", { name: "Workspace startup" })).toBeNull());
  });

  it("renders HTML at the session file URL in an isolated frame", async () => {
    if (!HTMLDialogElement.prototype.showModal) {
      HTMLDialogElement.prototype.showModal = function () { this.open = true; };
    }
    const fetchFile = vi.fn().mockResolvedValue(new Response(null, {
      headers: { "content-type": "text/html; charset=utf-8", "x-meta-harness-preview": "fixture-grant" },
    }));
    vi.stubGlobal("fetch", fetchFile);
    render(<FilePreviewModal sessionId="fixture" path="site/index.html" onClose={vi.fn()} />);

    const frame = await screen.findByTitle("index.html webpage");
    const url = "/api/sessions/fixture/files/site/index.html?preview=true";
    expect(fetchFile).toHaveBeenCalledWith(url, expect.objectContaining({ method: "HEAD" }));
    expect(frame.getAttribute("src")).toBe("/preview/fixture/fixture-grant/site/index.html");
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
  });
});

describe("First-Run Doctor", () => {
  const installed = {
    adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f", installed: true,
    resolved_command: "/fixture/codex", auth_detected: false, auth_hint: "Sign in", strengths: [],
  };

  it("shows an explicit native sign-in requirement and an inconclusive Git check", () => {
    useAppStore.setState({ probes: [{ ...installed, auth_required: true }],
      gitStatus: { git_available: false, git_version: null, git_inconclusive: true } });
    render(<ChatPane />);
    const doctor = within(screen.getByRole("region", { name: "First-Run Doctor" }));
    expect(doctor.getByText(/Require sign-in/)).toBeTruthy();
    expect(doctor.getByText("Git status is unavailable. Re-check to try again.")).toBeTruthy();
    expect(doctor.queryByText(/Shared Working Directory/)).toBeNull();
  });

  it("keeps setup visible without a ready harness, with settings and workspace actions", async () => {
    localStorage.setItem(DOCTOR_DISMISSAL_KEY, "1");
    try {
      useAppStore.setState({
        sessions: [testSession], remoteAccess: true, probes: [installed],
        gitStatus: { git_available: false, git_version: null },
      });
      render(<ChatPane />);
      const doctor = within(screen.getByRole("region", { name: "First-Run Doctor" }));
      expect(doctor.getByText(/Git is unavailable.*Shared Working Directory/)).toBeTruthy();
      expect(doctor.getByText(/Sign in to use/)).toBeTruthy();
      expect(doctor.queryByRole("button", { name: "Dismiss" })).toBeNull();
      fireEvent.click(doctor.getByRole("button", { name: "Open Harnesses & models" }));
      expect(useAppStore.getState()).toMatchObject({ settingsOpen: true, settingsSection: "harnesses" });
      await act(async () => { fireEvent.click(doctor.getByRole("button", { name: "Open project" })); });
      expect(useAppStore.getState()).toMatchObject({ folderModalOpen: true, projectPickerMode: "open" });
      fireEvent.click(doctor.getByRole("button", { name: "Start Quick Session" }));
      expect(useAppStore.getState()).toMatchObject({ activeSession: null, activeTabId: "draft:quick" });
      expect(useAppStore.getState().workspaceTabs).toContainEqual(expect.objectContaining({ kind: "draft", projectId: null }));
    } finally {
      localStorage.removeItem(DOCTOR_DISMISSAL_KEY);
    }
  });

  it("re-checks Git and harness readiness and remembers a safe first-run dismissal", async () => {
    useAppStore.setState({ remoteAccess: true, probes: [] });
    const probe = vi.spyOn(api, "probeAdapters").mockResolvedValue({ probes: [{ ...installed, auth_detected: true }] });
    const git = vi.spyOn(api, "refreshGitStatus").mockResolvedValue({ git_available: true, git_version: "2.55.0" });
    const view = render(<ChatPane />);
    const doctor = within(screen.getByRole("region", { name: "First-Run Doctor" }));
    expect(doctor.getByText("No harness CLI detected.")).toBeTruthy();
    await act(async () => { fireEvent.click(doctor.getByRole("button", { name: "Re-check" })); });
    expect(probe).toHaveBeenCalledOnce();
    expect(git).toHaveBeenCalledOnce();
    expect(doctor.getByText("Git 2.55.0 detected")).toBeTruthy();
    expect(doctor.getByText(/Signed in/)).toBeTruthy();
    try {
      fireEvent.click(doctor.getByRole("button", { name: "Dismiss" }));
      expect(localStorage.getItem(DOCTOR_DISMISSAL_KEY)).toBe("1");
      expect(screen.queryByRole("region", { name: "First-Run Doctor" })).toBeNull();
      view.unmount();
      render(<ChatPane />);
      expect(screen.queryByRole("region", { name: "First-Run Doctor" })).toBeNull();
      act(() => useAppStore.setState({ probes: [] }));
      expect(screen.getByRole("region", { name: "First-Run Doctor" })).toBeTruthy();
    } finally {
      localStorage.removeItem(DOCTOR_DISMISSAL_KEY);
    }
  });
});

it("downloads the authenticated diagnostics response through Settings About", async () => {
  useAppStore.setState({ settingsSection: "about" });
  vi.spyOn(api, "buildInfo").mockResolvedValue({ version: "0.31.0", commit: null, release_build: false });
  vi.spyOn(api, "installedHarnessVersion").mockResolvedValue({ version: { installed: null } });
  const bundle = new Blob(["{}"], { type: "application/json" });
  const readBlob = vi.fn().mockResolvedValue(bundle);
  const fetch = vi.fn().mockResolvedValue({ ok: true, blob: readBlob });
  vi.stubGlobal("fetch", fetch);
  const createUrl = vi.fn().mockReturnValue("blob:diagnostics-fixture");
  vi.stubGlobal("URL", class extends URL {
    static createObjectURL = createUrl;
    static revokeObjectURL = vi.fn();
  });
  const download = vi.fn();
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
    download(this.download, this.href);
  });
  render(<SettingsDialog onClose={() => {}} />);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Export diagnostics" })); });
  expect(fetch).toHaveBeenCalledExactlyOnceWith("/api/diagnostics", expect.objectContaining({ credentials: "same-origin", cache: "no-store" }));
  expect(readBlob).toHaveBeenCalledOnce();
  expect(createUrl).toHaveBeenCalledExactlyOnceWith(bundle);
  expect(download).toHaveBeenCalledExactlyOnceWith("meta-harness-diagnostics.json", "blob:diagnostics-fixture");
});

describe("Session navigation", () => {
  it("retries the selected chat after a failed load without opening a new composer", async () => {
    vi.spyOn(api, "getSession").mockRejectedValueOnce(new Error("Disconnected")).mockResolvedValue({
      session: testSession, members: [], statuses: {}, permission_rules: [], pending_permissions: [],
    });
    vi.spyOn(api, "listMessages").mockResolvedValue({ messages: [] });
    vi.spyOn(api, "listTrajectories").mockResolvedValue({ trajectories: [] });
    vi.spyOn(api, "getSessionDiffSummary").mockResolvedValue({ diff: null });
    const store = useAppStore.getState();
    await store.selectSession(testSession.id);
    render(<ChatPane />);
    expect(screen.queryByRole("textbox", { name: "Message group chat" })).toBeNull();
    expect(screen.getByRole("alert").textContent).toContain("Could not open this session.");
    await expect(store.sendMessage("Hello")).rejects.toThrow("Open the session");
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await screen.findByRole("textbox", { name: "Message group chat" });
    expect(useAppStore.getState().activeSession?.id).toBe(testSession.id);
  });

  it("keeps a draft selected while its project finishes loading sessions", async () => {
    let finish!: (result: { sessions: Session[] }) => void;
    vi.spyOn(api, "listSessions").mockImplementation(() => new Promise((resolve) => { finish = resolve; }));
    vi.spyOn(api, "getMemory").mockRejectedValue(new Error("Memory unavailable"));
    vi.spyOn(api, "listSkills").mockResolvedValue({ skills: [], skills_dir: "" });
    const loadSession = vi.spyOn(api, "getSession");
    const store = useAppStore.getState();
    const project = store.selectProject("project");
    store.startSessionDraft();
    finish({ sessions: [testSession] });
    await project;
    expect(useAppStore.getState()).toMatchObject({ activeTabId: "draft:project", sessions: [testSession], activeSession: null });
    expect(loadSession).not.toHaveBeenCalled();
  });

  it("opens an archived transcript with a restore action and no composer", async () => {
    const session = { ...testSession, archived_at: 1 };
    const archiveSession = vi.fn().mockResolvedValue(undefined);
    const openSessionTab = vi.fn().mockResolvedValue(undefined);
    useAppStore.setState({ activeSession: session, sessions: [session], archiveSession, openSessionTab });
    render(<><Sidebar /><ChatPane /></>);
    fireEvent.click(screen.getByRole("button", { name: "Archived (1)" }));
    fireEvent.click(screen.getByRole("button", { name: session.title }));
    expect(openSessionTab).toHaveBeenCalledExactlyOnceWith(session.id);
    expect(screen.queryByRole("textbox", { name: "Message group chat" })).toBeNull();
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Restore session" })); });
    expect(archiveSession).toHaveBeenCalledExactlyOnceWith(session.id, false);
  });

  it("discards skill responses for projects that are no longer selected", async () => {
    type SkillListing = Awaited<ReturnType<typeof api.listSkills>>;
    let finishFirst: (result: SkillListing) => void = () => {};
    const first = new Promise<SkillListing>((resolve) => { finishFirst = resolve; });
    const firstSkill = {
      id: "first", name: "First", description: "First project skill", source: "project" as const,
      origin: null, enabled: true, builtin_modified: false, skill_dir: "/first/skills/first",
      skill_md_path: "/first/skills/first/SKILL.md", files: ["SKILL.md"], updated_at: 0,
    };
    vi.spyOn(api, "listSkills").mockImplementation((id) => id === "first"
      ? first
      : Promise.resolve({ skills: [{ ...firstSkill, id: "second" }], skills_dir: "/data/skills" }));
    vi.spyOn(api, "listSessions").mockResolvedValue({ sessions: [] });
    vi.spyOn(api, "getMemory").mockResolvedValue({ jobs: [], facts: [] });

    const store = useAppStore.getState();
    await store.selectProject("first");
    await store.selectProject("second");
    expect(useAppStore.getState().skills.map((skill) => skill.id)).toEqual(["second"]);
    finishFirst({ skills: [firstSkill], skills_dir: "/data/skills" });
    await first;
    expect(useAppStore.getState().skills.map((skill) => skill.id)).toEqual(["second"]);
    expect(useAppStore.getState().skillsLoading).toBe(false);
  });
  it("opens the message snapshot while context and trajectories are still pending", async () => {
    let finishHistory!: (v: { trajectories: TurnTrajectory[] }) => void;
    const history = new Promise<{ trajectories: TurnTrajectory[] }>(resolve => { finishHistory = resolve; });
    vi.spyOn(api, "getSession").mockImplementation(async (id) => ({
      session: { ...testSession, id }, members: [], statuses: {}, permission_rules: [], pending_permissions: [],
      messages: [{ id, session_id: id, seq: 1, chain_id: "chain", parent_msg_id: null, sender_kind: "user",
        sender_id: "user", recipients: [], kind: "text", content: "Ready", turn_id: null, metadata: {}, created_at: 1 }],
    }));
    const separateMessages = vi.spyOn(api, "listMessages");
    vi.spyOn(api, "listTrajectories").mockReturnValueOnce(history).mockResolvedValue({ trajectories: [] });
    vi.spyOn(api, "getSessionContext").mockReturnValue(new Promise(() => {}));
    vi.spyOn(api, "getSessionDiffSummary").mockResolvedValue({ diff: null });
    const select = useAppStore.getState().selectSession;
    await select("one");
    expect(useAppStore.getState().messages[0].content).toBe("Ready");
    expect(useAppStore.getState().sessionLoading).toBeNull();
    expect(separateMessages).not.toHaveBeenCalled();
    await select("two");
    finishHistory({ trajectories: [{ turn_id: "from-one" } as TurnTrajectory] });
    await Promise.resolve();
    expect(useAppStore.getState().trajectories).toEqual([]);
  });

  it("shows loading instead of welcome when switching sessions and ignores stale selections", async () => {
    let releaseFirst!: () => void;
    const first = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    vi.spyOn(api, "getSession").mockImplementation(async (id) => {
      if (id === "first") await first;
      return {
        session: {
          id,
          project_id: "project",
          title: id,
          isolation_mode: "shared_cwd",
          base_branch: null,
          base_commit_sha: null,
          integration_branch: null,
          integration_wt_path: null,
          orchestrator_member: null,
          confirm_before_dispatch: false,
          max_hops: 6,
          permission_policy: "require_approval",
          working_summary: "",
          created_at: 0,
          updated_at: 0,
        },
        members: [],
        statuses: {},
        permission_rules: [],
        pending_permissions: [],
      };
    });
    vi.spyOn(api, "listMessages").mockResolvedValue({ messages: [] });
    vi.spyOn(api, "listTrajectories").mockResolvedValue({ trajectories: [] });
    vi.spyOn(api, "getSessionDiffSummary").mockResolvedValue({ diff: null });

    const selectSession = useAppStore.getState().selectSession;
    await selectSession("previous");
    useAppStore.setState({ sessions: [{ ...useAppStore.getState().activeSession!, id: "first", title: "First session" }] });
    render(<WorkspaceTabs><ChatPane /></WorkspaceTabs>);
    expect(screen.getByRole("button", { name: "previous" })).toBeTruthy();
    let oldSelection!: Promise<void>;
    act(() => { oldSelection = selectSession("first"); });
    expect(screen.getByRole("status").textContent?.trim()).toBe("Loading session…");
    expect(screen.getByRole("heading", { name: "First session" })).toBeTruthy();
    expect(screen.queryByText("What would you like to build?")).toBeNull();
    await act(async () => { await selectSession("second"); });
    releaseFirst();
    await oldSelection;

    expect(useAppStore.getState().activeSession?.id).toBe("second");
    expect(screen.getByRole("button", { name: "second" })).toBeTruthy();
    expect(screen.queryByText("Loading session…")).toBeNull();
    expect(vi.mocked(api.getSessionDiffSummary).mock.calls).toEqual([["previous"], ["second"]]);
  });

  it("keeps a recent transcript visible while switching back under a slow connection", async () => {
    const snapshot = {
      session: { ...testSession, id: cachedChatMessage.session_id }, members: [], messages: [cachedChatMessage],
      statuses: {}, permission_rules: [], pending_permissions: [],
    };
    const getSession = vi.spyOn(api, "getSession").mockResolvedValueOnce(snapshot)
      .mockResolvedValueOnce({ ...snapshot, session: { ...testSession, id: "other-chat" }, messages: [] });
    vi.spyOn(api, "listTrajectories").mockResolvedValue({ trajectories: [] });
    vi.spyOn(api, "getSessionDiffSummary").mockResolvedValue({ diff: null });
    const select = useAppStore.getState().selectSession;
    await select(snapshot.session.id);
    await select("other-chat");
    let response!: (value: typeof snapshot) => void;
    getSession.mockImplementationOnce(() => new Promise((resolve) => { response = resolve; }));
    render(<ChatPane />);
    let switching!: Promise<void>;
    act(() => { switching = select(snapshot.session.id); });
    expect(useAppStore.getState().messages).toEqual([cachedChatMessage]);
    expect(screen.getByText("Refreshing chat…")).toBeTruthy();
    expect(screen.queryByText("Loading session…")).toBeNull();
    await act(async () => { response(snapshot); await switching; });
    expect(screen.queryByText("Refreshing chat…")).toBeNull();
    expect(getSession).toHaveBeenCalledTimes(3);
  });

  it("applies session and trajectory subscriptions queued during the socket handshake", () => {
    const send = vi.fn();
    const close = vi.fn();
    const socket = { readyState: 0, send, close, onopen: () => {} };
    vi.stubGlobal(
      "WebSocket",
      Object.assign(function () {
        return socket;
      }, { OPEN: 1 })
    );
    const connected = vi.fn();
    const client = new WsHubClient(vi.fn(), connected);
    client.connect(null);
    client.setSession("session");
    client.subscribeTrajectory("turn");
    socket.readyState = 1;
    socket.onopen();

    expect(send.mock.calls.map(([frame]) => JSON.parse(frame))).toEqual([
      { type: "set_session", session_id: "session" },
      { type: "subscribe_trajectory", turn_id: "turn" },
    ]);
    expect(connected).toHaveBeenCalledOnce();
    client.disconnect();
    expect(close).toHaveBeenCalledOnce();
  });

  it("returns to pairing when the server closes an expired browser session", () => {
    const socket = { readyState: 1, send: vi.fn(), close: vi.fn(), onclose: (_event: CloseEvent) => {} };
    const open = vi.fn(function () { return socket; });
    vi.stubGlobal("WebSocket", Object.assign(open, { OPEN: 1 }));
    const onExpired = vi.fn();
    const client = new WsHubClient(vi.fn(), undefined, onExpired);
    client.connect(null);
    socket.onclose(new CloseEvent("close", { code: 1008, reason: "Authentication expired" }));
    expect(onExpired).toHaveBeenCalledOnce();
    expect(open).toHaveBeenCalledOnce();
    client.disconnect();
  });

  it("reopens a stale socket after sleep and restores the session subscription", () => {
    vi.useFakeTimers();
    const socket = () => ({ readyState: 1, send: vi.fn(), close: vi.fn(), onopen: () => {} });
    const original = socket();
    const recovered = socket();
    const open = vi.fn(function () { return original; })
      .mockImplementationOnce(function () { return original; })
      .mockImplementationOnce(function () { return recovered; });
    vi.stubGlobal("WebSocket", Object.assign(open, { OPEN: 1 }));
    const connected = vi.fn();
    const client = new WsHubClient(vi.fn(), connected);
    try {
      client.connect("session");
      original.onopen();
      window.dispatchEvent(new Event("online"));
      expect(original.send).toHaveBeenCalledWith(JSON.stringify({ type: "ping" }));
      vi.setSystemTime(Date.now() + 60_000);
      window.dispatchEvent(new Event("online"));
      expect(original.close).toHaveBeenCalledOnce();
      expect(open).toHaveBeenCalledTimes(2);
      recovered.onopen();
      expect(connected).toHaveBeenCalledTimes(2);
      expect(recovered.send).toHaveBeenCalledWith(JSON.stringify({ type: "set_session", session_id: "session" }));
    } finally {
      client.disconnect();
    }
  });

  it("keeps a 500-event turn collapsed on session return and merges detail only after expansion", async () => {
    const turn: TurnTrajectory = {
      turn_id: "running", session_id: "first", member_handle: "codex", adapter_id: "codex",
      model: null, effort: null, worktree_branch: null, head_commit_sha: null, status: "running",
      summary: "", touched_files: [], diff_stat: { files_changed: 0, insertions: 0, deletions: 0 },
      started_at: 1, finished_at: null,
    };
    const firstStep: TrajectoryEvent = { id: 500, turn_id: turn.turn_id, event_kind: "thought", payload: { text: "Before switching" }, created_at: 1 };
    const liveStep: TrajectoryEvent = { ...firstStep, id: 501, payload: { text: "While loading history" } };
    vi.spyOn(api, "getSession").mockImplementation(async (id) => ({
      session: {
        id, project_id: null, title: id, isolation_mode: "shared_cwd", base_branch: null,
        base_commit_sha: null, integration_branch: null, integration_wt_path: null,
        orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
        permission_policy: "require_approval", working_summary: "", created_at: 0, updated_at: 0,
      },
      members: [], statuses: {}, permission_rules: [], pending_permissions: [],
    }));
    vi.spyOn(api, "listMessages").mockResolvedValue({ messages: [] });
    vi.spyOn(api, "listTrajectories").mockImplementation(async (id) => ({ trajectories: id === "first" ? [turn] : [] }));
    vi.spyOn(api, "getSessionDiffSummary").mockResolvedValue({ diff: null });
    let deliverSnapshot!: () => void;
    const load = vi.spyOn(api, "getTrajectory").mockImplementation(() => new Promise((resolve) => {
      deliverSnapshot = () => resolve({ trajectory: turn, events: [firstStep], oldest_id: 500, has_more: true, total_events: 500 });
    }));

    const store = useAppStore.getState();
    await store.selectSession("other");
    await store.selectSession("first");
    store.handleWsEvent({ type: "trajectory.event", session_id: "first", turn_id: "running", event: liveStep });
    expect(load).not.toHaveBeenCalled();
    expect(useAppStore.getState().turnEvents.running).toBeUndefined();
    store.setTurnStepsExpanded(turn.turn_id, true);
    expect(load).toHaveBeenCalledExactlyOnceWith(turn.turn_id, undefined, expect.any(AbortSignal));
    store.handleWsEvent({ type: "trajectory.event", session_id: "first", turn_id: "running", event: liveStep });
    deliverSnapshot();
    await waitFor(() => expect(useAppStore.getState().turnEvents.running).toEqual([firstStep, liveStep]));
    store.setTurnStepsExpanded(turn.turn_id, false);
    expect(useAppStore.getState().turnEvents.running).toBeUndefined();
  });

  it("repairs a reconnect gap and groups earlier tool updates without duplicating live events", async () => {
    const session = { ...testSession, id: "steps-catchup" };
    const turn: TurnTrajectory = {
      turn_id: "catchup", session_id: session.id, member_handle: "codex", adapter_id: "codex",
      model: null, effort: null, worktree_branch: null, head_commit_sha: null, status: "running",
      summary: "", touched_files: [], diff_stat: { files_changed: 0, insertions: 0, deletions: 0 },
      started_at: 1, finished_at: null,
    };
    const step = (id: number, payload: TrajectoryEvent["payload"]): TrajectoryEvent => ({
      id, payload, turn_id: turn.turn_id, event_kind: "tool_call", created_at: id,
    });
    const initial = step(6, { toolCallId: "read", status: "completed" });
    const missed = step(7, { toolCallId: "missed", title: "Missed tool" });
    const live = step(8, { toolCallId: "live", title: "New live tool" });
    const snapshot = { session, members: [], messages: [], statuses: {}, permission_rules: [], pending_permissions: [] };
    vi.spyOn(api, "authStatus").mockResolvedValue({ required: false, authenticated: true, workspace: {
      projects: [], project_id: null, sessions: [session], adapters: { adapters: {} }, probes: [], chat: snapshot,
    } });
    vi.spyOn(api, "listProjects").mockResolvedValue({ projects: [] });
    vi.spyOn(api, "listStandaloneSessions").mockResolvedValue({ sessions: [session] });
    vi.spyOn(api, "listAdapters").mockResolvedValue({ adapters: {} });
    vi.spyOn(api, "listQuotas").mockResolvedValue({ quotas: [] });
    vi.spyOn(api, "getSession").mockResolvedValue(snapshot);
    vi.spyOn(api, "listTrajectories").mockResolvedValue({ trajectories: [turn] });
    vi.spyOn(api, "getSessionDiffSummary").mockResolvedValue({ diff: null });
    const load = vi.spyOn(api, "getTrajectory").mockImplementation(async (_id, cursor) => {
      if (cursor?.before_id !== undefined) return { trajectory: turn, events: [step(5, { toolCallId: "read", title: "Read files once" })] };
      if (cursor?.after_id !== undefined) return { trajectory: turn, events: [missed, live] };
      return { trajectory: turn, events: [initial], has_more: true };
    });

    const fakeSocket = () => ({ readyState: 1, send: vi.fn(), close: vi.fn(), onopen: () => {}, onmessage: (_ev: MessageEvent) => {} });
    const first = fakeSocket();
    const second = fakeSocket();
    const sockets = [first, second];
    const open = vi.fn(function () { return sockets.shift(); });
    vi.stubGlobal("WebSocket", Object.assign(open, { OPEN: 1 }));
    const ack = (socket: typeof second) => {
      const subscribe = socket.send.mock.calls.map(([frame]) => JSON.parse(frame)).reverse().find((frame) => frame.type === "subscribe_trajectory");
      expect(subscribe.turn_ids).toEqual([turn.turn_id]);
      socket.onmessage(new MessageEvent("message", { data: JSON.stringify({ type: "trajectory.subscription", request_id: subscribe.request_id }) }));
    };

    const store = useAppStore.getState();
    await store.init();
    try {
      first.onopen();
      expect(load).not.toHaveBeenCalled();
      store.setTurnStepsExpanded(turn.turn_id, true);
      await waitFor(() => expect(useAppStore.getState().turnEvents.catchup).toEqual([initial]));
      vi.spyOn(Date, "now").mockReturnValue(Date.now() + 60_000);
      window.dispatchEvent(new Event("online"));
      expect(open).toHaveBeenCalledTimes(2);
      second.onopen();
      ack(second);
      second.onmessage(new MessageEvent("message", { data: JSON.stringify({
        type: "trajectory.event", session_id: session.id, turn_id: turn.turn_id, event: live,
      }) }));
      await waitFor(() => expect(useAppStore.getState().turnEvents.catchup).toEqual([initial, missed, live]));
      expect(load).toHaveBeenCalledWith(turn.turn_id, { after_id: 6, omit_total: true }, expect.any(AbortSignal));

      render(<TurnActivityTimeline turnId={turn.turn_id} sessionId={session.id} actor="@codex"
        streaming={false} waitingForApproval={false} intermediateNotes={[]} />);
      fireEvent.click(screen.getByRole("button", { name: "Load earlier steps" }));
      expect(await screen.findByText("Read files once")).toBeTruthy();
      expect(screen.getAllByText("Read files once")).toHaveLength(1);
      expect(screen.getByText(/^completed$/i)).toBeTruthy();
      expect(load).toHaveBeenLastCalledWith(turn.turn_id, { before_id: 6 }, expect.any(AbortSignal));
    } finally {
      useAppStore.getState().wsClient?.disconnect();
    }
  });

  it("discards detail requests from a collapsed window when the same turn reopens", async () => {
    const session = { ...testSession, id: "steps-reopen" };
    const turn: TurnTrajectory = {
      turn_id: "reopen", session_id: session.id, member_handle: "codex", adapter_id: "codex",
      model: null, effort: null, worktree_branch: null, head_commit_sha: null, status: "running",
      summary: "", touched_files: [], diff_stat: { files_changed: 0, insertions: 0, deletions: 0 },
      started_at: 1, finished_at: null,
    };
    const step = (id: number): TrajectoryEvent => ({
      id, turn_id: turn.turn_id, event_kind: "thought", payload: { text: `Step ${id}` }, created_at: id,
    });
    type Page = { trajectory: TurnTrajectory; events: TrajectoryEvent[] };
    let resolveOld!: (page: Page) => void;
    let resolveNext!: (page: Page) => void;
    const old = new Promise<Page>((resolve) => { resolveOld = resolve; });
    const next = new Promise<Page>((resolve) => { resolveNext = resolve; });
    const load = vi.spyOn(api, "getTrajectory").mockReturnValueOnce(old).mockReturnValueOnce(next);
    useAppStore.setState({ activeSession: session });
    const store = useAppStore.getState();
    store.setTurnStepsExpanded(turn.turn_id, true);
    store.setTurnStepsExpanded(turn.turn_id, false);
    expect(load.mock.calls[0][2]?.aborted).toBe(true);
    store.setTurnStepsExpanded(turn.turn_id, true);
    expect(load).toHaveBeenCalledTimes(2);
    await act(async () => {
      resolveNext({ trajectory: turn, events: [step(8)] });
      await next;
    });
    await act(async () => {
      resolveOld({ trajectory: turn, events: [step(3)] });
      await old;
    });
    expect(useAppStore.getState().turnEvents.reopen).toEqual([step(8)]);
    expect(useAppStore.getState().turnEventLoading.reopen).toBe(false);
  });

  it("explains how to open another turn when the live subscription limit is reached", () => {
    const load = vi.spyOn(api, "getTrajectory");
    useAppStore.setState({
      activeSession: testSession,
      expandedTurnSteps: Object.fromEntries(Array.from({ length: 128 }, (_, index) => [`open-${index}`, true])),
    });
    useAppStore.getState().setTurnStepsExpanded("another-turn", true);
    expect(useAppStore.getState().expandedTurnSteps["another-turn"]).toBeUndefined();
    expect(useInAppNotifications.getState().items).toEqual([expect.objectContaining({
      message: "Close another turn's steps before opening more.", severity: "warning",
    })]);
    expect(load).not.toHaveBeenCalled();
  });

  it("upserts a materialized recovery anchor in sequence and applies each delta once", () => {
    const session = { ...testSession, id: "anchor-chat" };
    const anchor: ChatMessage = {
      ...cachedChatMessage, id: "anchor", seq: 1, session_id: session.id, sender_kind: "member", sender_id: "codex",
      turn_id: "anchor-turn", content: "", metadata: { streaming: true, resume_private_git: { stage_id: "anchor-turn" } },
    };
    const later: ChatMessage = { ...cachedChatMessage, id: "later", seq: 2, session_id: session.id };
    const reply: ChatMessage = { ...anchor, seq: 3, content: "First reply", metadata: { ...anchor.metadata, resume_anchor_seq: 1 } };
    useAppStore.setState({ activeSession: session, messages: [anchor, later] });
    const store = useAppStore.getState();
    store.handleWsEvent({ type: "chat.message_created", message: reply });
    expect(useAppStore.getState().messages.map((message) => [message.id, message.seq])).toEqual([["later", 2], ["anchor", 3]]);

    const delta = {
      type: "chat.message_delta" as const, session_id: session.id, message_id: reply.id, turn_id: "anchor-turn",
      member_handle: "codex", delta: " plus one", revision: 1, replace: false,
    };
    store.handleWsEvent(delta);
    store.handleWsEvent({ type: "chat.message_created", message: anchor });
    store.handleWsEvent({ type: "chat.message_created", message: reply });
    store.handleWsEvent(delta);
    store.handleWsEvent({ ...delta, delta: " plus two", revision: 2 });

    const messages = useAppStore.getState().messages;
    expect(messages).toHaveLength(2);
    expect(messages.at(-1)).toMatchObject({
      id: "anchor", seq: 3, content: "First reply plus one plus two",
      metadata: { resume_private_git: { stage_id: "anchor-turn" }, resume_anchor_seq: 1, stream_revision: 2 },
    });
  });

  it("replaces streaming content when a new step starts after tool calls", () => {
    useAppStore.setState({
      activeSession: {
        id: "s_1",
        project_id: "p_1",
        title: "Test",
        base_branch: null,
        base_commit_sha: null,
        integration_branch: null,
        integration_wt_path: null,
        isolation_mode: "shared_cwd",
        orchestrator_member: null,
        confirm_before_dispatch: false,
        max_hops: 6,
        permission_policy: "require_approval",
        working_summary: "",
        created_at: 0,
        updated_at: 0,
      },
      messages: [
        {
          id: "m_1",
          seq: 1,
          session_id: "s_1",
          chain_id: "c_1",
          parent_msg_id: null,
          sender_kind: "member",
          sender_id: "codex",
          recipients: [],
          kind: "text",
          content: "Checking workspace...",
          turn_id: "t_1",
          metadata: { streaming: true },
          created_at: 0,
        },
      ],
    });

    const update = {
      type: "chat.message_delta" as const,
      session_id: "s_1",
      message_id: "m_1",
      turn_id: "t_1",
      member_handle: "codex",
      delta: "Final summary ready.",
      replace: true,
      revision: 3,
    };
    const store = useAppStore.getState();
    store.handleWsEvent(update);
    store.handleWsEvent({ ...update, delta: "Old snapshot", revision: 2 });
    store.handleWsEvent({ ...update, delta: "Duplicate fragment", replace: false });

    expect(useAppStore.getState().messages[0].content).toBe("Final summary ready.");
  });
});

describe("UI primitives", () => {
  it("quotes only the selected message text and keeps the existing draft", async () => {
    const sendMessage = vi.fn().mockRejectedValueOnce(new Error("Try again")).mockResolvedValue(undefined);
    useAppStore.setState({ sendMessage, probes: [{
      adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f", installed: true,
      resolved_command: "/usr/bin/codex", auth_detected: true, auth_hint: "Ready", strengths: [],
    }] });
    const message: ChatMessage = {
      id: "reply", seq: 1, session_id: "s_quoted", chain_id: "chain", parent_msg_id: null,
      sender_kind: "member", sender_id: "codex", recipients: [], kind: "text",
      content: "Before @claude after", turn_id: null, metadata: {}, created_at: 0,
    };
    const starter = { kind: "starter", text: "My existing draft" } as const;
    const onQuote = vi.fn();
    const { rerender } = render(<><MessageRow message={message} consultReplies={[]} onQuote={onQuote} /><Composer draftPreset={starter} /></>);
    const excerpt = screen.getByText("@claude");
    const selection = document.getSelection();
    const range = document.createRange();
    range.selectNodeContents(excerpt);
    selection?.removeAllRanges();
    selection?.addRange(range);
    fireEvent.contextMenu(excerpt);
    fireEvent.click(within(screen.getByRole("menu", { name: "Message actions" })).getByRole("menuitem", { name: "Quote in composer" }));
    expect(onQuote).toHaveBeenCalledWith("s_quoted", "@claude", "@codex");

    rerender(<><MessageRow message={message} consultReplies={[]} /><Composer draftPreset={{ kind: "quote", sessionId: "s_quoted", author: "@codex", text: "@claude\n/review" }} /></>);
    const editor = screen.getByRole("textbox", { name: "Message group chat" });
    const quotes = screen.getByRole("region", { name: "Quoted excerpts" });
    expect(within(quotes).getByText("Quoted from @codex")).toBeTruthy();
    expect(quotes.querySelector("blockquote")?.textContent).toBe("@claude\n/review");
    expect(quotes.querySelector("[data-mention], [data-slash]")).toBeNull();
    expect(serializeMentionDom(editor)).toBe("My existing draft");

    rerender(<><MessageRow message={message} consultReplies={[]} /><Composer draftPreset={{ kind: "quote", sessionId: "s_quoted", author: "You", text: "Extra excerpt" }} /></>);
    fireEvent.click(within(quotes).getByRole("button", { name: "Remove quote 2 from You" }));
    expect(within(quotes).queryByText("Extra excerpt")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(sendMessage).toHaveBeenCalledWith("My existing draft\n\n> @claude\n> /review", undefined));
    await waitFor(() => expect(serializeMentionDom(editor)).toBe("My existing draft"));
    expect(within(quotes).getByText("Quoted from @codex")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Quoted excerpts" })).toBeNull());
  });

  it("restores drafts across session switches and allows a quote-only send", async () => {
    const first: Session = {
      id: "first", title: "First", project_id: null, isolation_mode: "shared_cwd",
      base_branch: null, base_commit_sha: null, integration_branch: null, integration_wt_path: null,
      orchestrator_member: "codex", confirm_before_dispatch: false, max_hops: 6,
      permission_policy: "require_approval", working_summary: "", created_at: 0, updated_at: 0,
    };
    const second = { ...first, id: "second", title: "Second" };
    const sendMessage = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("URL", class extends URL {
      static createObjectURL() { return "blob:retained-image"; }
      static revokeObjectURL() {}
    });
    useAppStore.setState({
      activeSession: first,
      sessions: [first, second],
      sendMessage,
      members: [{
        session_id: first.id, handle: "codex", adapter_id: "codex", display_name: "Codex", role: "both",
        persona_prompt: "", worktree_branch: null, worktree_path: null, acp_session_id: null,
        active_model: null, active_effort: null, last_seen_msg_seq: 0,
      }],
      probes: [{
        adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f", installed: true,
        resolved_command: "/usr/bin/codex", auth_detected: true, auth_hint: "Ready", strengths: [],
      }],
    });
    const { rerender } = render(<Composer key="first" draftPreset={{ kind: "quote", sessionId: first.id, author: "@codex", text: "Blue" }} />);
    const messageEditor = () => screen.getByRole("textbox", { name: "Message group chat" });
    const editor = messageEditor();
    editor.textContent = "Unsent draft";
    fireEvent.input(editor);
    const file = new File([new Uint8Array([137, 80, 78, 71])], "draft.png", { type: "image/png" });
    fireEvent.paste(editor, { clipboardData: { files: [file] } });
    rerender(<Composer key="first" />);

    act(() => useAppStore.setState({ activeSession: second }));
    rerender(<Composer key="second" />);
    expect(serializeMentionDom(messageEditor())).toBe("");
    expect(screen.queryByRole("region", { name: "Quoted excerpts" })).toBeNull();
    expect(screen.queryByRole("img", { name: "draft.png" })).toBeNull();

    act(() => useAppStore.setState({ activeSession: first }));
    rerender(<Composer key="first" />);
    expect(serializeMentionDom(messageEditor())).toBe("Unsent draft");
    expect(screen.getByText("Quoted from @codex")).toBeTruthy();
    expect(screen.getByRole("img", { name: "draft.png" })).toBeTruthy();

    let finishEncoding!: () => void;
    vi.spyOn(FileReader.prototype, "readAsDataURL").mockImplementation(function (this: FileReader) {
      finishEncoding = () => {
        Object.defineProperty(this, "result", { value: "data:image/png;base64,iVBORw==" });
        this.dispatchEvent(new Event("load"));
      };
    });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    act(() => useAppStore.setState({ activeSession: second }));
    rerender(<Composer key="second" />);
    await act(async () => { finishEncoding(); });
    expect(sendMessage).not.toHaveBeenCalled();
    act(() => useAppStore.setState({ activeSession: first }));
    rerender(<Composer key="first" />);
    expect(serializeMentionDom(messageEditor())).toBe("Unsent draft");
    expect(screen.getByRole("img", { name: "draft.png" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Remove image 1" }));
    messageEditor().textContent = "";
    fireEvent.input(messageEditor());
    const send = screen.getByRole<HTMLButtonElement>("button", { name: "Send" });
    expect(send.disabled).toBe(false);
    fireEvent.click(send);
    await waitFor(() => expect(sendMessage).toHaveBeenCalledExactlyOnceWith("> Blue", undefined));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Quoted excerpts" })).toBeNull());
  });

  it("copies composer pills as plain text and pastes at the captured selection", async () => {
    const onChange = vi.fn();
    const readClipboard = vi.fn().mockResolvedValue({ type: "paste", text: "more\r\ntext" });
    const copyText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("metaHarnessDesktop", { readClipboard, copyText });
    render(<MentionEditor value="@codex check this" validHandles={new Set(["codex"])} onChange={onChange} onMentionQuery={() => {}} />);
    const editor = screen.getByRole("textbox", { name: "Message group chat" });
    const pill = editor.querySelector("[data-mention]")!;
    const range = document.createRange();
    range.selectNode(pill);
    const selection = document.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    fireEvent.contextMenu(editor);
    fireEvent.click(within(screen.getByRole("menu", { name: "Composer actions" })).getByRole("menuitem", { name: "Copy" }));
    expect(copyText).toHaveBeenCalledWith("@codex");
    selection?.removeAllRanges();
    selection?.addRange(range);
    fireEvent.contextMenu(editor);
    fireEvent.click(within(screen.getByRole("menu", { name: "Composer actions" })).getByRole("menuitem", { name: "Paste" }));
    await waitFor(() => expect(onChange).toHaveBeenCalledWith("more\ntext check this"));
    expect(readClipboard).toHaveBeenCalledWith(false);
  });

  it("uses the shared menu for plain text fields and restores focus on Escape", async () => {
    const readClipboard = vi.fn().mockResolvedValue({ type: "paste", text: "new" });
    vi.stubGlobal("metaHarnessDesktop", { readClipboard });
    const onChange = vi.fn();
    render(<><input aria-label="Path" defaultValue="old path" onChange={onChange} /><InputContextMenu /></>);
    const field = screen.getByRole<HTMLInputElement>("textbox", { name: "Path" });
    field.focus();
    field.setSelectionRange(0, 3);

    fireEvent.contextMenu(field);
    const cut = screen.getByRole("menuitem", { name: "Cut" });
    expect(document.activeElement).toBe(cut);
    fireEvent.keyDown(cut, { key: "ArrowDown" });
    const copy = screen.getByRole("menuitem", { name: "Copy" });
    expect(document.activeElement).toBe(copy);
    fireEvent.keyDown(copy, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(document.activeElement).toBe(field);

    fireEvent.contextMenu(field);
    fireEvent.click(screen.getByRole("menuitem", { name: "Paste" }));
    await waitFor(() => expect(field.value).toBe("new path"));
    expect(onChange).toHaveBeenCalledOnce();
  });

  it("installs only the desktop version returned by an explicit update check", async () => {
    const installUpdate = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("metaHarnessDesktop", { installUpdate });
    const check = vi.spyOn(api, "checkForUpdate").mockResolvedValue({
      status: "available", latest_version: "0.6.1", release_url: "https://github.com/pan2013e/meta-harness/releases/tag/v0.6.1",
    });
    render(<AboutUpdates />);
    expect(check).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Update and quit" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Check for updates" }));
    fireEvent.click(await screen.findByRole("button", { name: "Update and quit" }));
    expect(check).toHaveBeenCalledWith("desktop");
    expect(installUpdate).toHaveBeenCalledWith("0.6.1");
  });

  it("shows Microsoft Store update ownership for the packaged Windows app", () => {
    vi.stubGlobal("metaHarnessDesktop", { windowsStore: true });
    const check = vi.spyOn(api, "checkForUpdate");
    render(<AboutUpdates />);
    expect(screen.getByText("Microsoft Store manages updates for this build.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Check for updates" })).toBeNull();
    expect(check).not.toHaveBeenCalled();
  });

  it("checks the container image and offers the Docker host command", async () => {
    const check = vi.spyOn(api, "checkForUpdate").mockResolvedValue({
      status: "available", latest_version: "1.2.3", release_url: "https://example.test/release",
    });
    useAppStore.setState({ settingsSection: "about", remoteAccess: true });
    vi.spyOn(api, "buildInfo").mockResolvedValue({ version: "0.15.0", commit: null, release_build: true });
    render(<SettingsDialog onClose={() => {}} />);
    await screen.findByText("Version 0.15.0");
    expect(screen.getByRole("link", { name: "Update the container image" }).getAttribute("href"))
      .toMatch(/REMOTE\.md#update-a-deployment$/);
    fireEvent.click(screen.getByRole("button", { name: "Check for image update" }));
    await screen.findByText("node scripts/update-container.mjs 1.2.3");
    expect(check).toHaveBeenCalledWith("container");
    expect(screen.queryByRole("button", { name: "Update and quit" })).toBeNull();
  });

  it("opens third-party notices as read-only text within Settings", async () => {
    const previous = HTMLDialogElement.prototype.showModal;
    HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", ""); };
    try {
      vi.spyOn(api, "buildInfo").mockResolvedValue({ version: "0.9.0", commit: null, release_build: false });
      const read = vi.spyOn(api, "licensePage").mockResolvedValueOnce({ pages: 2, text: "Dependency notices" })
        .mockResolvedValueOnce({ pages: 2, text: "More notices" });
      render(<SettingsDialog onClose={() => {}} />);
      fireEvent.click(screen.getByRole("button", { name: "About" }));
      fireEvent.click(screen.getByRole("button", { name: "Third-party license notices" }));
      const dialog = screen.getByRole("dialog", { name: "Settings" });
      const notices = await within(dialog).findByText("Dependency notices");
      expect(notices.tagName).toBe("PRE");
      fireEvent.click(within(dialog).getByRole("button", { name: "Next license page" }));
      expect(await within(dialog).findByText("More notices")).toBeTruthy();
      expect(read).toHaveBeenLastCalledWith(2, expect.any(AbortSignal));
      fireEvent.click(within(dialog).getByRole("button", { name: "Back to About" }));
      expect(within(dialog).getByRole("heading", { name: "Meta-Harness" })).toBeTruthy();
    } finally {
      HTMLDialogElement.prototype.showModal = previous;
    }
  });

  it("shows a shared usage note with private-profile quota windows in compact views", () => {
    render(<QuotaSnapshotSummary compact quota={{
      adapter_id: "antigravity", plan_label: "Google Account",
      window_5h_remaining_pct: 83, window_5h_resets_at: null,
      weekly_remaining_pct: null, weekly_resets_at: null,
      local_5h_tokens_est: 0, rate_limited_until: null,
      exact_probe_opt_in: true, source: "live_probe",
      shared_profile_usage: true, updated_at: 0,
    }} />);
    expect(screen.getByText("Shared CLI usage may differ from this private profile.")).toBeTruthy();
    expect(screen.getByText("83% left")).toBeTruthy();
  });
  it("clears an incompatible persona effort when that persona changes model", () => {
    const save = vi.fn();
    const low = { value: "low", label: "Low" };
    const high = { value: "high", label: "High" };
    render(<PersonaModelFields label="@reviewer" model="first" effort="high" disabled={false} onChange={save}
      catalog={{ adapter_id: "codex", default_context_window: 200000, efforts: [low, high],
        models: [{ value: "first", label: "First" }, { value: "second", label: "Second" }],
        model_details: [
          { value: "first", label: "First", description: "", is_default: false, default_effort: null, supported_efforts: [high] },
          { value: "second", label: "Second", description: "", is_default: false, default_effort: null, supported_efforts: [low] },
        ],
      }} />);
    fireEvent.click(screen.getByRole("combobox", { name: "@reviewer model" }));
    fireEvent.click(screen.getByRole("option", { name: "Second" }));
    expect(save).toHaveBeenCalledWith({ active_model: "second", active_effort: null });
  });
  it("renders Markdown in trajectory narrative blocks", () => {
    render(<TrajectoryRow entry={{ type: "event", key: "1", event: {
      id: 1, turn_id: "turn", event_kind: "thought", created_at: 0,
      payload: { text: "\n\n**Testing key-event text entry**\n\nNext, run the check." },
    } }} />);
    expect(screen.getByText("Testing key-event text entry").tagName).toBe("STRONG");
    expect(screen.getByText("Next, run the check.")).toBeTruthy();
  });

  it("loads a Codex image from its recorded event only when the tool is expanded", async () => {
    const [entry] = groupTrajectoryEvents([{
      id: 7, turn_id: "turn", event_kind: "tool_call", created_at: 0,
      payload: {
        name: "view_image", title: "View Image C:\\Temp\\demo.png", status: "completed",
        rawInput: { path: "C:\\Temp\\demo.png" },
      },
    }]);
    render(<TrajectoryRow entry={entry} />);
    expect(screen.queryByAltText("demo.png")).toBeNull();
    fireEvent.click(screen.getByText("View Image C:\\Temp\\demo.png"));
    const image = await screen.findByAltText("demo.png");
    expect(image.getAttribute("src")).toBe("/api/trajectories/turn/events/7/image");
    fireEvent.error(image);
    expect(screen.getByText("Image unavailable at its original location.")).toBeTruthy();
  });

  it.each([
    "Run mcp_meta-harness-switch_chat_read_messages",
    "mcp.meta-harness-switch.chat_read_messages",
    "meta-harness-switch: chat_read_messages",
  ])("summarizes internal switch activity from %s", (title) => {
    const [entry] = groupTrajectoryEvents([{
      id: 1, turn_id: "turn", event_kind: "tool_call", created_at: 0,
      payload: { title, status: "completed", rawInput: { limit: 40 } },
    }]);
    render(<TrajectoryRow entry={entry} actor="Orchestrator" />);
    expect(screen.getByText("Orchestrator read group chat messages")).toBeTruthy();
    expect(screen.queryByText(title)).toBeNull();
    expect(screen.queryByText("Input")).toBeNull();
  });

  it("opens GitHub links in a browser tab from a session", () => {
    const url = "https://github.com/pan2013e/meta-harness/issues/12";
    render(<MarkdownBlock content={`[GitHub issue](${url})`} sessionId="s_1" />);
    const link = screen.getByRole("link", { name: "GitHub issue" });
    expect(link.getAttribute("href")).toBe(url);
    expect(link.getAttribute("target")).toBe("_blank");
    expect(fireEvent.click(link)).toBe(true);
    expect(useAppStore.getState().workspaceTabs).toEqual([]);
  });

  it("decodes per-terminal directory reports without interpreting other OSC notifications", () => {
    expect(terminalDirectory("9;C:\\Users\\Demo\\My Files", 9)).toBe("C:\\Users\\Demo\\My Files");
    expect(terminalDirectory("file:///C:/Users/Demo/My%20Files", 7)).toBe("C:\\Users\\Demo\\My Files");
    expect(terminalDirectory("file://localhost/tmp/My%20Files", 7)).toBe("/tmp/My Files");
    expect(terminalDirectory("This is a notification", 9)).toBeNull();
  });
  it("renders markdown code fences without highlighting internal @mentions, plus <details> & preview links", () => {
    const md =
      "## Summary\n\nPing @codex outside.\n[Open the page](C:/Users/demo/.meta-harness/worktrees/s_1/_integration/index.html)\n<details><summary>Prompt</summary>Body text</details>\n```python\n@decorator\ndef foo(): pass\n```";
    render(<MarkdownBlock content={md} sessionId="s_1" />);
    expect(screen.getByText("Summary")).toBeTruthy();
    expect(screen.getByText("@codex")).toBeTruthy();
    expect(screen.getByText(/@decorator/)).toBeTruthy();
    expect(screen.getByText("Prompt")).toBeTruthy();
    const link = screen.getByText("Open the page").closest("a");
    expect(link?.getAttribute("href")).toBe("/api/sessions/s_1/files/index.html");
  });

  it("renders consult questions and opens enabled demo links in sandboxed workspace tabs", async () => {
    const src = "/port-preview/9999/test-grant/demo?a=1#result";
    const commit = "123456789abcdef123456789abcdef123456789a";
    const request = vi.fn().mockResolvedValue(new Response(JSON.stringify({
      status: "ready", src, expires_at: Date.now() + 60_000,
      provenance: { owner: "managed", member: "codex", checkout: "/worktrees/codex", commit, dirty: true, differs_from_integration: true },
    })));
    vi.stubGlobal("fetch", request);
    useAppStore.setState({ workspaceTabs: [], activeTabId: null, previewPortRanges: [{ start: 9998, end: 10000 }] });
    const { container } = render(<WorkspaceTabs><MessageRow consultReplies={[]} message={{
      ...cachedChatMessage, kind: "consult_thread", sender_kind: "member", sender_id: "codex",
      metadata: { target: "claude" }, content: "**Round two**\n\n- Open `http://localhost:9999/demo?a=1#result`.\n- [Backend](http://localhost:4410/).\n- Try localhost:9999/x.",
    }} /></WorkspaceTabs>);
    expect(screen.getByText("Round two").tagName).toBe("STRONG");
    expect(screen.getByRole("link", { name: "http://localhost:9999/demo?a=1#result" }).getAttribute("href"))
      .toBe("/api/sessions/cached-chat/ports/9999/open?path=%2Fdemo%3Fa%3D1%23result");
    expect(screen.getByRole("link", { name: "localhost:9999/x" }).getAttribute("href"))
      .toBe("/api/sessions/cached-chat/ports/9999/open?path=%2Fx");
    expect(screen.getByRole("link", { name: "Backend" }).getAttribute("href")).toBe("http://localhost:4410/");
    fireEvent.click(screen.getByRole("link", { name: "http://localhost:9999/demo?a=1#result" }));
    expect(screen.getByRole("button", { name: "Port 9999 preview" }).getAttribute("aria-current")).toBe("page");
    await waitFor(() => {
      const frame = container.querySelector("iframe");
      expect(frame?.getAttribute("src")).toBe(src);
      expect(frame?.getAttribute("sandbox")).toBe("allow-scripts allow-forms");
    });
    expect(screen.getByText(/Running · @codex · \/worktrees\/codex/)).toBeTruthy();
    expect(screen.getByText("123456789abc").getAttribute("title")).toBe(commit);
    expect(screen.getByText(/Uncommitted changes/)).toBeTruthy();
    expect(screen.getByText("Differs from the integration checkout.")).toBeTruthy();
    expect(request).toHaveBeenCalledWith(
      "/api/sessions/cached-chat/ports/9999/open?path=%2Fdemo%3Fa%3D1%23result&embedded=true",
      expect.objectContaining({ credentials: "same-origin" }),
    );
  });

  it("retries stopped demos, rechecks on return, and preserves a loaded iframe until refresh", async () => {
    const first = "/port-preview/8000/first/";
    const second = "/port-preview/8000/second/";
    const ready = (src: string, expires_at = Date.now() + 60_000) => new Response(JSON.stringify({ status: "ready", src, expires_at }));
    const stopped = () => new Response(JSON.stringify({ status: "stopped" }));
    const request = vi.fn()
      .mockImplementationOnce(stopped)
      .mockImplementationOnce(() => ready(first, Date.now() + 180))
      .mockImplementationOnce(() => ready(second))
      .mockImplementationOnce(stopped)
      .mockImplementationOnce(() => ready(second));
    vi.stubGlobal("fetch", request);
    useAppStore.setState({
      workspaceTabs: [
        { id: "demo", kind: "port", sessionId: "cached-chat", port: 8000, path: "/", title: "Port 8000 preview" },
        { id: "other", kind: "session", sessionId: testSession.id, projectId: null, title: "Other tab" },
      ],
      activeTabId: "demo",
      activeSession: testSession,
    });
    const { container } = render(<WorkspaceTabs>Chat</WorkspaceTabs>);
    const demoFrame = () => container.querySelector<HTMLIFrameElement>('iframe[title="Port 8000 preview"]');
    expect(await screen.findByText("No demo is responding on port 8000. Start the server in this workspace, then try again.")).toBeTruthy();
    expect(demoFrame()).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(demoFrame()?.getAttribute("src")).toBe(first));
    const initialFrame = demoFrame();
    expect(await screen.findByText("This preview link expired. Refresh to reconnect.", {}, { timeout: 5000 })).toBeTruthy();
    expect(demoFrame()).toBe(initialFrame);

    fireEvent.click(screen.getByRole("button", { name: "Other tab" }));
    fireEvent.click(screen.getByRole("button", { name: "Port 8000 preview" }));
    await waitFor(() => expect(request).toHaveBeenCalledTimes(3));
    expect(demoFrame()).toBe(initialFrame);
    expect(initialFrame?.getAttribute("src")).toBe(first);

    fireEvent.click(screen.getByRole("button", { name: "Refresh preview" }));
    await screen.findByText(/^No demo is responding/);
    expect(demoFrame()).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(demoFrame()?.getAttribute("src")).toBe(second));
    expect(request).toHaveBeenCalledTimes(5);
  });

  it("refreshes only the active demo when multiple previews are open", async () => {
    const first = "/port-preview/8000/first/";
    const second = "/port-preview/8001/second/";
    const refreshed = "/port-preview/8001/refreshed/";
    const ready = (src: string) => new Response(JSON.stringify({ status: "ready", src, expires_at: Date.now() + 60_000 }));
    const request = vi.fn()
      .mockImplementationOnce(() => ready(first))
      .mockImplementationOnce(() => ready(second))
      .mockImplementationOnce(() => ready(refreshed));
    vi.stubGlobal("fetch", request);
    useAppStore.setState({
      workspaceTabs: [
        { id: "first", kind: "port", sessionId: "cached-chat", port: 8000, path: "/", title: "Port 8000 preview" },
        { id: "second", kind: "port", sessionId: "cached-chat", port: 8001, path: "/", title: "Port 8001 preview" },
      ],
      activeTabId: "first",
    });
    const { container } = render(<WorkspaceTabs>Chat</WorkspaceTabs>);
    const frame = (port: number) => container.querySelector<HTMLIFrameElement>(`iframe[title="Port ${port} preview"]`);
    await waitFor(() => expect(frame(8000)?.getAttribute("src")).toBe(first));
    const initialFrame = frame(8000);
    fireEvent.click(screen.getByRole("button", { name: "Port 8001 preview" }));
    await waitFor(() => expect(frame(8001)?.getAttribute("src")).toBe(second));
    fireEvent.click(screen.getByRole("button", { name: "Refresh preview" }));
    await waitFor(() => expect(frame(8001)?.getAttribute("src")).toBe(refreshed));
    expect(frame(8000)).toBe(initialFrame);
    expect(initialFrame?.getAttribute("src")).toBe(first);
    expect(request).toHaveBeenCalledTimes(3);
    expect(request).toHaveBeenLastCalledWith(
      "/api/sessions/cached-chat/ports/8001/open?path=%2F&embedded=true",
      expect.objectContaining({ credentials: "same-origin" }),
    );
  });

  it("preserves a demo after a failed background check and removes it when access expires", async () => {
    const src = "/port-preview/8000/current/";
    const ready = () => Response.json({ status: "ready", src, expires_at: Date.now() + 60_000 });
    const request = vi.fn().mockImplementationOnce(ready)
      .mockResolvedValueOnce(Response.json({ status: "stopped" }))
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce(new Response(null, { status: 401 }));
    vi.stubGlobal("fetch", request);
    useAppStore.setState({ workspaceTabs: [
      { id: "demo", kind: "port", sessionId: "cached-chat", port: 8000, path: "/", title: "Port 8000 preview" },
      { id: "other", kind: "session", sessionId: testSession.id, projectId: null, title: "Other tab" },
    ], activeTabId: "demo", activeSession: testSession });
    const { container } = render(<WorkspaceTabs>Chat</WorkspaceTabs>);
    const frame = () => container.querySelector('iframe[title="Port 8000 preview"]');
    await waitFor(() => expect(frame()).toBeTruthy());
    const initial = frame();
    fireEvent.click(screen.getByRole("button", { name: "Other tab" }));
    fireEvent.click(screen.getByRole("button", { name: "Port 8000 preview" }));
    expect(await screen.findByText(/No demo is responding/)).toBeTruthy();
    expect(frame()).toBe(initial);
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText(/Could not check the demo connection/)).toBeTruthy();
    expect(frame()).toBe(initial);
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText(/Sign in to Meta-Harness/)).toBeTruthy();
    expect(frame()).toBeNull();
  });

  it("preserves the nested lists, headings, and mixed inline markup in Antigravity replies", () => {
    const markdown = [
      "#### Merged Changes (`abc..def`)",
      "",
      "1. **Ownership split confirmed:**",
      "   - Keep `crates/*`.",
      "2. **#2 `decision` contract confirmed**:",
      "   - Update [router.rs](file:///C:/project/.meta-harness/worktrees/s_1/_integration/crates/router.rs#L42).",
      "3. **#3 trust boundary**",
      "",
      "#### Agents & Verification",
      "- **Backend (`@codex`, `abc`):**",
      "  - Preserve the active turn.",
    ].join("\n");
    const { container } = render(<MarkdownBlock content={markdown} sessionId="s_1" />);
    expect(screen.getByRole("heading", { level: 4, name: "Merged Changes (abc..def)" })).toBeTruthy();
    expect(screen.getByRole("heading", { level: 4, name: "Agents & Verification" })).toBeTruthy();
    expect(container.querySelectorAll("ol")).toHaveLength(1);
    expect(container.querySelectorAll("ol > li")).toHaveLength(3);
    expect(container.querySelectorAll("ol > li > ul > li")).toHaveLength(2);
    expect(container.querySelector("ol > li > strong > code")?.textContent).toBe("decision");
    expect(container.querySelector("ul > li > ul > li")?.textContent).toBe("Preserve the active turn.");
    expect(screen.getByRole("link", { name: "router.rs" }).getAttribute("href")).toBe("/api/sessions/s_1/files/crates/router.rs");
  });

  it("renders code inside a list and displays Markdown images as links", () => {
    const markdown = [
      "3. Keep the code literal.",
      "",
      "   ```html",
      "   <details><summary>Literal summary</summary>Example</details>",
      "   ```",
      "",
      "4. ![Example preview](https://example.com/file.png)",
    ].join("\n");
    const { container } = render(<MarkdownBlock content={markdown} sessionId="s_1" />);
    expect(container.querySelector("ol")?.getAttribute("start")).toBe("3");
    expect(container.querySelector("ol > li pre code")?.textContent).toContain("<details>");
    expect(container.querySelector("details")).toBeNull();
    expect(screen.getByRole("link", { name: "Example preview" }).getAttribute("href")).toBe("https://example.com/file.png");
    expect(screen.queryByRole("img")).toBeNull();
  });

  it("renders quota meter percentage, exhausted, n/a, and 429 cooldown states", () => {
    const { rerender } = render(<QuotaMeter label="5h" pct={72} />);
    expect(screen.getByText("72% left")).toBeTruthy();

    rerender(<QuotaMeter label="Weekly" pct={null} />);
    expect(screen.getByText("—")).toBeTruthy();

    rerender(<QuotaMeter label="5h" pct={0} rateLimited />);
    expect(screen.getAllByText("0% left").length).toBeGreaterThan(0);
  });

  it("renders unified diffs grouped by file and binary notices", () => {
    const diff = [
      "diff --git a/src/main.rs b/src/main.rs",
      "--- a/src/main.rs",
      "+++ b/src/main.rs",
      "@@ -1,2 +1,2 @@",
      "-let x = 1;",
      "+let x = 2;",
      "diff --git a/poster.webp b/poster.webp",
      "Binary files a/poster.webp and b/poster.webp differ",
    ].join("\n");
    render(<DiffViewer diffText={diff} />);
    expect(screen.getByText("src/main.rs")).toBeTruthy();
    expect(screen.getByText("poster.webp")).toBeTruthy();
    expect(screen.getByText("binary")).toBeTruthy();
  });

  it("shows hunk lines that start like file headers", () => {
    render(
      <DiffViewer
        diffText={[
          "diff --git a/notes.txt b/notes.txt",
          "--- a/notes.txt",
          "+++ b/notes.txt",
          "@@ -1 +1 @@",
          "--- deleted text",
          "+++ b/added text",
        ].join("\n")}
      />
    );
    expect(screen.getByText("notes.txt")).toBeTruthy();
    expect(screen.getByText("--- deleted text")).toBeTruthy();
    expect(screen.getByText("+++ b/added text")).toBeTruthy();
    expect(screen.getByText("+1")).toBeTruthy();
    expect(screen.getByText("-1")).toBeTruthy();
  });

  it("copies and re-runs the user's message and shows elapsed worked steps", async () => {
    const copyText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("metaHarnessDesktop", { copyText });
    render(
      <MessageRow
        consultReplies={[]}
        onReply={vi.fn()}
        message={{
          id: "message",
          seq: 1,
          session_id: "session",
          chain_id: "chain",
          parent_msg_id: null,
          sender_kind: "user",
          sender_id: "user",
          recipients: ["codex"],
          kind: "text",
          content: "Check the workspace",
          turn_id: null,
          metadata: {},
          created_at: 0,
        }}
      />
    );
    expect(
      screen.getByRole("article", { name: "Your message" }).classList.contains("justify-end")
    ).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "Copy your message" }));
    await screen.findByRole("button", { name: "Message copied" });
    expect(copyText).toHaveBeenCalledWith("Check the workspace");
    fireEvent.click(screen.getByRole("button", { name: "Edit in composer" }));
    expect(useAppStore.getState().composerDrafts.session?.text).toBe("Check the workspace");

    const complete: ChatMessage = {
      id: "agent_msg",
      seq: 2,
      session_id: "session",
      chain_id: "chain",
      parent_msg_id: null,
      sender_kind: "orchestrator",
      sender_id: "codex",
      recipients: [],
      kind: "text",
      content: "Final polished answer",
      turn_id: "t_99",
      metadata: {
        streaming: false,
        intermediate_notes: ["Checking repo structure..."],
      },
      created_at: 0,
    };
    const { rerender } = render(
      <MessageRow consultReplies={[]} message={{ ...complete, content: "", metadata: { streaming: true } }} />
    );
    expect(screen.getByRole("status").textContent?.trim()).toBe("Working…");
    expect(screen.queryByText(/Thinking/)).toBeNull();
    expect(screen.queryByRole("button", { name: /Working/ })).toBeNull();
    rerender(<MessageRow consultReplies={[]} message={complete} />);
    expect(screen.getByText("Final polished answer")).toBeTruthy();
    expect(screen.getByText(/Worked · 1 step/)).toBeTruthy();
    act(() => useAppStore.setState({ trajectories: [{
      turn_id: "t_99", session_id: "session", member_handle: "codex", adapter_id: "codex",
      model: null, effort: null, worktree_branch: null, head_commit_sha: null, status: "completed",
      summary: "", touched_files: [], diff_stat: { files_changed: 0, insertions: 0, deletions: 0 },
      started_at: 1_000, finished_at: 15_000,
    }] }));
    expect(screen.getByText(/Worked 14s · 1 step/)).toBeTruthy();
    rerender(<MessageRow consultReplies={[]} message={{ ...complete, metadata: { streaming: false } }} />);
    expect(screen.queryByText(/Worked 14s/)).toBeNull();
  });

  it("shows live steps before the first reply and keeps them open when the reply arrives", async () => {
    const turn: TurnTrajectory = {
      turn_id: "agy-turn", session_id: "session", member_handle: "antigravity", adapter_id: "antigravity",
      model: null, effort: null, worktree_branch: null, head_commit_sha: null, status: "running",
      summary: "", touched_files: [], diff_stat: { files_changed: 0, insertions: 0, deletions: 0 },
      started_at: 1, finished_at: null,
    };
    const reply: ChatMessage = {
      id: "reply", seq: 3, session_id: "session", chain_id: "chain", parent_msg_id: null,
      sender_kind: "orchestrator", sender_id: "antigravity", recipients: [],
      kind: "text", content: "I reviewed the workspace.", turn_id: turn.turn_id,
      metadata: { streaming: true }, created_at: 2,
    };
    const load = vi.spyOn(api, "getTrajectory").mockResolvedValue({ trajectory: turn, events: [] });
    useAppStore.setState({
      activeSession: {
        id: "session", project_id: null, title: "Review", isolation_mode: "shared_cwd",
        base_branch: null, base_commit_sha: null, integration_branch: null, integration_wt_path: null,
        orchestrator_member: "antigravity", confirm_before_dispatch: false, max_hops: 6,
        permission_policy: "require_approval", working_summary: "", created_at: 0, updated_at: 0,
      },
      messages: [
        {
          ...reply, id: "prompt", seq: 1, sender_kind: "user", sender_id: "user",
          content: "Review the workspace", turn_id: null, metadata: {},
        },
        { ...reply, seq: 2, content: "" },
      ],
      memberStatuses: {
        antigravity: { status: "thinking", turnId: turn.turn_id },
        codex: { status: "running_tool", turnId: "codex-turn" },
      },
    });

    const { rerender } = render(<ChatPane />);
    const activity = within(screen.getByRole("region", { name: "Live agent activity" }));
    const cancel = vi.spyOn(api, "cancelSession").mockResolvedValue({ cancelled: true });
    fireEvent.click(activity.getByRole("button", { name: "Stop @codex" }));
    expect(cancel).toHaveBeenCalledExactlyOnceWith("session", "codex");
    const agy = activity.getByRole("button", { name: /Working @antigravity/ });
    const codex = activity.getByRole("button", { name: /Working @codex/ });
    fireEvent.click(agy);
    expect(agy.getAttribute("aria-expanded")).toBe("true");
    expect(codex.getAttribute("aria-expanded")).toBe("false");
    await activity.findByText("Waiting for the first step…");
    expect(load).toHaveBeenCalledExactlyOnceWith(turn.turn_id, undefined, expect.any(AbortSignal));

    fireEvent.click(agy);
    const preview = (kind: TrajectoryEvent["event_kind"], label: string, text: string, thoughts: number) =>
      useAppStore.getState().handleWsEvent({
        type: "trajectory.counters", session_id: "session", turn_id: turn.turn_id,
        tool_calls: kind === "thought" && thoughts === 2 ? 0 : 1, file_edits: 0, thoughts,
        latest_activity: { kind, label, text },
      });
    act(() => preview("thought", "Thinking", "Checking the workspace layout", 2));
    expect(activity.getByText("Checking the workspace layout")).toBeTruthy();

    act(() => preview("tool_call", "Running", "Read workspace files", 2));
    expect(activity.getByText("Running")).toBeTruthy();
    expect(activity.getByText("Read workspace files")).toBeTruthy();
    expect(activity.queryByText("Checking the workspace layout")).toBeNull();
    act(() => preview("tool_call", "Running", "Read workspace files", 3));
    expect(activity.queryByText("Reviewing the results")).toBeNull();

    load.mockResolvedValue({ trajectory: turn, events: [{
      id: 3, turn_id: turn.turn_id, event_kind: "tool_call", created_at: 3,
      payload: { toolCallId: "read", kind: "read", title: "Read workspace files", status: "in_progress" },
    }] });
    fireEvent.click(agy);
    expect(await activity.findByText("Read workspace files")).toBeTruthy();

    act(() => useAppStore.getState().handleWsEvent({ type: "chat.message_created", message: reply }));
    expect(activity.queryByRole("button", { name: /@antigravity/ })).toBeNull();
    expect(activity.getByRole("button", { name: /Working @codex/ })).toBeTruthy();

    rerender(<MessageRow message={reply} consultReplies={[]} />);
    const replyTimeline = screen.getByRole("button", { name: /^Working/ });
    expect(replyTimeline.getAttribute("aria-expanded")).toBe("true");
    expect(screen.getByText("Read workspace files")).toBeTruthy();
    fireEvent.click(replyTimeline);
    expect(screen.getByText("Read workspace files")).toBeTruthy();
    act(() => preview("thought", "Thinking", "Reviewing the results", 3));
    expect(screen.getByText("Reviewing the results")).toBeTruthy();
  });

  it("groups stored Codex terminal chunks and strips internal worktree path prefixes", () => {
    expect(
      cleanWorktreePath(
        "C:\\Users\\panzh\\test\\.meta-harness\\worktrees\\s_1\\_integration\\index.html"
      )
    ).toBe("index.html");

    const entries = groupTrajectoryEvents([
      {
        id: 1,
        turn_id: "turn",
        created_at: 0,
        event_kind: "tool_call",
        payload: { toolCallId: "exec", kind: "execute", title: "git status" },
      },
      {
        id: 2,
        turn_id: "turn",
        created_at: 1,
        event_kind: "tool_call",
        payload: {
          toolCallId: "exec",
          _meta: { terminal_output_delta: { terminal_id: "exec", data: "On branch " } },
        },
      },
      {
        id: 3,
        turn_id: "turn",
        created_at: 2,
        event_kind: "terminal",
        payload: { tool_call_id: "exec", terminal_id: "exec", output_delta: "main" },
      },
      {
        id: 4,
        turn_id: "turn",
        created_at: 3,
        event_kind: "tool_call",
        payload: {
          toolCallId: "exec",
          status: "completed",
          _meta: { terminal_exit: { exit_code: 0 } },
        },
      },
    ]);
    expect(entries).toHaveLength(1);
    render(<TrajectoryRow entry={entries[0]} />);
    expect(screen.getByText("git status")).toBeTruthy();
    expect(screen.getByText("Exit 0")).toBeTruthy();
    expect(screen.getByText("On branch main")).toBeTruthy();
  });

  it("distinguishes an installed harness requiring sign-in from ready, unverified and missing harnesses", async () => {
    const probe = { accent_color: "#64748b", resolved_command: "/fixture/cli", auth_hint: "Probe detail", strengths: [] };
    const ready = { ...probe, adapter_id: "codex", display_name: "Codex", installed: true, auth_detected: true };
    const required = { ...probe, adapter_id: "claude", display_name: "Claude Code", installed: true, auth_detected: false, auth_required: true };
    const unverified = { ...probe, adapter_id: "antigravity", display_name: "Antigravity", installed: true, auth_detected: false };
    const missing = { ...probe, adapter_id: "fixture", display_name: "Fixture CLI", installed: false, auth_detected: false, resolved_command: null };
    useAppStore.setState({ probes: [ready, required, unverified, missing] });
    vi.spyOn(api, "harnessOperation").mockResolvedValue({ operation: null });
    await act(async () => { render(<SettingsDialog onClose={() => {}} />); });
    const harness = (name: string) => within(screen.getByRole("heading", { name }).closest("section")!);
    expect(harness("Claude Code").getByText("Sign-in required")).toBeTruthy();
    expect(harness("Claude Code").queryByText("Available")).toBeNull();
    expect(harness("Codex").getByText("Available")).toBeTruthy();
    expect(harness("Antigravity").getByText("Sign-in unverified")).toBeTruthy();
    expect(screen.getByText("Not installed (1)")).toBeTruthy();
    act(() => useAppStore.setState({ probes: [ready, { ...required, auth_detected: true, auth_required: false }, unverified, missing] }));
    expect(harness("Claude Code").getByText("Available")).toBeTruthy();
  });

  it("rounds quota credit decimals and hides plan dropdown / live checkbox in 2-col Settings", () => {
    expect(formatCreditsDisplay("Credits: 60002.0775370000")).toBe("Credits: 60002");

    if (!HTMLDialogElement.prototype.showModal) {
      HTMLDialogElement.prototype.showModal = function () {
        this.open = true;
      };
    }

    useAppStore.setState({
      probes: [
        {
          adapter_id: "codex",
          display_name: "Codex",
          accent_color: "#10a37f",
          installed: true,
          resolved_command: "/usr/bin/codex",
          auth_detected: true,
          auth_hint: "Ready",
          strengths: [],
        },
        {
          adapter_id: "claude",
          display_name: "Claude Code",
          accent_color: "#d97757",
          installed: false,
          resolved_command: null,
          auth_detected: false,
          auth_hint: "missing",
          strengths: [],
        },
      ],
      quotas: {
        codex: {
          adapter_id: "codex",
          plan_label: "ProLite",
          window_5h_remaining_pct: null,
          window_5h_resets_at: null,
          weekly_remaining_pct: 92,
          weekly_resets_at: null,
          local_5h_tokens_est: 0,
          rate_limited_until: null,
          exact_probe_opt_in: true,
          source: "live_probe",
          credits_label: "Credits: 60002.0775370000",
          updated_at: 1,
        },
      },
      adapterCatalogs: {
        codex: {
          adapter_id: "codex",
          models: [{ value: "gpt-5.4", label: "GPT-5.4" }],
          efforts: [{ value: "high", label: "High" }],
          default_context_window: 200000,
        },
      },
    });

    render(<SettingsDialog onClose={() => {}} />);
    expect(screen.queryByText(/Live provider quota/)).toBeNull();
    expect(screen.queryByLabelText("Codex plan")).toBeNull();
    expect(screen.getByText("Credits: 60002")).toBeTruthy();
    expect(screen.getByLabelText("Codex default model")).toBeTruthy();
    expect(screen.getByLabelText("Codex default effort")).toBeTruthy();
    expect(screen.getByText("Not installed (1)")).toBeTruthy();
    expect(screen.queryByText("Claude Code")).toBeNull();
    fireEvent.click(screen.getByText("Not installed (1)"));
    expect(screen.getByText("Claude Code")).toBeTruthy();
  });

  it("serializes atomic @mention pills and deletes an entire pill cleanly", () => {
    const onChange = vi.fn();
    render(
      <MentionEditor
        value="@codex check build"
        validHandles={new Set(["codex"])}
        onChange={onChange}
        onMentionQuery={() => {}}
      />
    );
    const textbox = screen.getByRole("textbox", { name: "Message group chat" });
    expect(serializeMentionDom(textbox)).toBe("@codex check build");
    const removeBtn = screen.getByRole("button", { name: "Remove @codex" });
    fireEvent.click(removeBtn);
    expect(onChange).toHaveBeenLastCalledWith(" check build");
  });

  it("supports session context menu rename and renders only one settings button when sidebar is open", async () => {
    vi.spyOn(api, "patchSession").mockResolvedValue({
      session: {
        id: "s_1",
        project_id: "p_1",
        title: "Renamed Chat",
        base_branch: null,
        base_commit_sha: null,
        integration_branch: null,
        integration_wt_path: null,
        isolation_mode: "shared_cwd",
        orchestrator_member: "codex",
        confirm_before_dispatch: false,
        max_hops: 6,
        permission_policy: "require_approval",
        working_summary: "",
        created_at: 0,
        updated_at: 0,
      },
    });

    useAppStore.setState({
      sidebarCollapsed: false,
      projects: [
        {
          id: "p_1",
          name: "demo",
          root_path: "/tmp/demo",
          is_git_repo: true,
          created_at: 0,
          last_opened_at: 0,
        },
      ],
      activeProjectId: "p_1",
      sessions: [
        {
          id: "s_1",
          project_id: "p_1",
          title: "New session",
          base_branch: null,
          base_commit_sha: null,
          integration_branch: null,
          integration_wt_path: null,
          isolation_mode: "shared_cwd",
          orchestrator_member: "codex",
          confirm_before_dispatch: false,
          max_hops: 6,
          permission_policy: "require_approval",
          working_summary: "",
          created_at: 0,
          updated_at: 0,
        },
      ],
      activeSession: null,
      probes: [
        {
          adapter_id: "codex",
          display_name: "Codex",
          accent_color: "#10a37f",
          installed: true,
          resolved_command: "/usr/bin/codex",
          auth_detected: true,
          auth_hint: "Ready",
          strengths: [],
        },
      ],
    });

    render(
      <div className="flex">
        <Sidebar />
        <ChatPane />
      </div>
    );

    // Only one Settings button exists in Sidebar footer while sidebar is visible
    expect(screen.getAllByRole("button", { name: /Settings/i })).toHaveLength(1);
    expect(screen.getByText("What would you like to build?")).toBeTruthy();

    fireEvent.contextMenu(screen.getByText("New session"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Rename" }));
    const titleInput = screen.getByLabelText("Session title");
    fireEvent.change(titleInput, { target: { value: "Renamed Chat" } });
    fireEvent.keyDown(titleInput, { key: "Enter" });
    await waitFor(() => {
      expect(api.patchSession).toHaveBeenCalledWith("s_1", { title: "Renamed Chat" });
      expect(screen.getByText("Renamed Chat")).toBeTruthy();
    });
  });

  it("serializes atomic colored /slash pills alongside @mention pills and deletes /slash cleanly", () => {
    const onChange = vi.fn();
    render(
      <MentionEditor
        value="/plan @codex /diff"
        validHandles={new Set(["codex"])}
        onChange={onChange}
        onMentionQuery={() => {}}
        onSlashQuery={() => {}}
      />
    );
    const textbox = screen.getByRole("textbox", { name: "Message group chat" });
    expect(serializeMentionDom(textbox)).toBe("/plan @codex /diff");
    const planPill = textbox.querySelector('[data-slash="plan"]') as HTMLElement | null;
    const diffPill = textbox.querySelector('[data-slash="diff"]') as HTMLElement | null;
    expect(planPill?.dataset.slashKind).toBe("workflow");
    expect(diffPill?.dataset.slashKind).toBe("action");

    fireEvent.click(screen.getByRole("button", { name: "Remove /plan" }));
    expect(onChange).toHaveBeenLastCalledWith(" @codex /diff");
  });

  it("opens project memory from a Quick Session without a harness or network request", () => {
    const getMemory = vi.spyOn(api, "getMemory");
    function QuickSessionComposer() {
      const open = useAppStore((state) => state.memoryModalOpen);
      return <><Composer />{open && <MemoryModal onClose={() => {}} />}</>;
    }
    render(<QuickSessionComposer />);
    const textbox = screen.getByRole("textbox", { name: "Message group chat" });
    textbox.textContent = "/memory";
    fireEvent.input(textbox);
    fireEvent.keyDown(textbox, { key: "Enter" });
    expect(screen.getByRole("dialog", { name: "Project memory" })).toBeTruthy();
    expect(screen.getByText("Open a project to view its saved jobs and pinned notes.")).toBeTruthy();
    expect(serializeMentionDom(textbox)).toBe("");
    expect(getMemory).not.toHaveBeenCalled();
  });

  it("displays the harness-reported context with its own usage and limit", async () => {
    useAppStore.setState({ sessionContext: {
      session_id: "s_quick",
      members: [{
        handle: "codex", adapter_id: "codex", model: "gpt-6.2-sol",
        used_tokens: 17_000, context_window: 475_000, is_exact: true,
        system_and_persona_tokens: 280, meta_harness_tokens: 500, memory_and_telemetry_tokens: 80,
        chat_history_tokens: 223, agent_and_tool_tokens: 10,
      }],
    } });
    render(<Composer />);
    fireEvent.click(screen.getByRole("button", { name: /Context usage for .*4% used · 17k \/ 475k/ }));
    expect(await screen.findByText(/Context usage · @/)).toBeTruthy();
    expect(screen.queryByText("Unattributed harness context")).toBeNull();
  });

  it("follows mentions in the model menu and keeps effort overrides scoped to the recipient", async () => {
    vi.spyOn(api, "getSessionDiff").mockResolvedValue({ diff: null });
    useAppStore.setState({
      activeProjectId: null,
      activeSession: {
        id: "s_standalone",
        project_id: null,
        title: "Standalone Task",
        base_branch: null,
        base_commit_sha: null,
        integration_branch: "mh/s_standalone/integration",
        integration_wt_path: "/home/user/.meta-harness/workspaces/s_standalone/.meta-harness/worktrees/s_standalone/_integration",
        isolation_mode: "worktree_per_member",
        orchestrator_member: "codex",
        confirm_before_dispatch: false,
        max_hops: 6,
        permission_policy: "require_approval",
        working_summary: "",
        archived_at: null,
        created_at: 0,
        updated_at: 0,
      },
      probes: [
        {
          adapter_id: "codex",
          display_name: "Codex",
          accent_color: "#10a37f",
          installed: true,
          resolved_command: "/usr/bin/codex",
          auth_detected: true,
          auth_hint: "Ready",
          strengths: [],
        },
      ],
      members: [
        {
          session_id: "s_standalone",
          handle: "codex",
          adapter_id: "codex",
          display_name: "Codex",
          role: "both",
          persona_prompt: "",
          worktree_branch: null,
          worktree_path: null,
          acp_session_id: null,
          active_model: null,
          active_effort: null,
          last_seen_msg_seq: 0,
        },
      ],
      adapterCatalogs: {
        codex: {
          adapter_id: "codex",
          models: [
            { value: "gpt-6-astra", label: "gpt-6-astra" },
            { value: "gpt-5.6-luna", label: "gpt-5.6-luna" },
          ],
          model_details: [
            {
              value: "gpt-6-astra",
              label: "gpt-6-astra",
              description: "Flagship reasoning",
              is_default: true,
              default_effort: "medium",
              supported_efforts: [
                { value: "low", label: "Low" },
                { value: "medium", label: "Medium" },
                { value: "xhigh", label: "Extra High" },
                { value: "ultra", label: "Ultra" },
              ],
            },
            {
              value: "gpt-5.6-luna",
              label: "gpt-5.6-luna",
              description: "Fast lightweight model",
              is_default: false,
              default_effort: "low",
              supported_efforts: [{ value: "low", label: "Low" }],
            },
          ],
          efforts: [{ value: "medium", label: "Medium" }],
          default_context_window: 200000,
        },
      },
    });

    const sendMessage = vi.fn().mockResolvedValue(undefined);
    const { probes, members, adapterCatalogs } = useAppStore.getState();
    const claude = { ...members[0], handle: "reviewer", adapter_id: "claude", display_name: "Reviewer" };
    useAppStore.setState({
      sendMessage,
      probes: [...probes, { ...probes[0], adapter_id: "claude", display_name: "Claude" }],
      members: [...members, claude],
      adapterCatalogs: {
        ...adapterCatalogs,
        claude: {
          adapter_id: "claude",
          models: [{ value: "sonnet", label: "Sonnet" }],
          model_details: [{
            value: "sonnet", label: "Sonnet", description: "",
            is_default: false, default_effort: null, supported_efforts: [],
          }],
          efforts: [{ value: "low", label: "Low" }, { value: "medium", label: "Medium" }],
          default_context_window: 200000,
        },
      },
    });
    render(<Composer />);

    const trigger = screen.getByRole("button", { name: /, model and reasoning effort$/ });
    expect(trigger.getAttribute("aria-label")).toBeNull();
    const permission = screen.getByRole("button", { name: /^(Approve for me|Require approval|Full access), permission policy$/ });
    fireEvent.click(permission);
    expect(screen.getByRole("button", { name: /^Require approval Ask/ }).querySelector(".lucide-lock-keyhole")).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Approve for me Use/ }).querySelector(".lucide-shield-check")).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Full access Allow/ }).querySelector(".lucide-lock-open")).toBeTruthy();
    fireEvent.click(permission);
    const editor = screen.getByRole("textbox", { name: "Message group chat" });
    const draft = (text: string) => {
      editor.textContent = text;
      fireEvent.input(editor);
    };
    const openMenu = (handle: string) => {
      fireEvent.click(trigger);
      return within(screen.getByRole("group", { name: `Model and effort for @${handle}` }));
    };
    const send = screen.getByRole("button", { name: /Send/i });

    draft("Ask @codex to greet @reviewer");
    expect((trigger as HTMLButtonElement).disabled).toBe(true);
    expect(trigger.textContent).toContain("Auto route");

    draft("@codex say hello to @reviewer");
    const codexMenu = openMenu("codex");
    fireEvent.click(codexMenu.getByRole("button", { name: "gpt-6-astra" }));
    const slider = codexMenu.getByRole("slider", { name: "Reasoning effort" });
    expect(slider.getAttribute("aria-valuetext")).toBe("Default · Medium");
    expect((slider as HTMLInputElement).value).toBe("0");
    fireEvent.change(slider, { target: { value: "1" } });
    expect(slider.getAttribute("aria-valuetext")).toBe("Low");
    fireEvent.change(slider, { target: { value: "0" } });
    expect(slider.getAttribute("aria-valuetext")).toBe("Default · Medium");
    fireEvent.change(slider, { target: { value: "4" } });
    expect(slider.getAttribute("aria-valuetext")).toBe("Ultra");
    fireEvent.click(codexMenu.getByRole("button", { name: "Done" }));

    draft("Please ask (@Reviewer) and @codex for help");
    const multiMenu = openMenu("codex");
    expect(multiMenu.getByRole("tab", { name: "@codex" }).getAttribute("aria-selected")).toBe("true");
    fireEvent.click(multiMenu.getByRole("tab", { name: "@reviewer" }));
    const claudeMenu = within(screen.getByRole("tabpanel", { name: "@reviewer" }));
    expect(claudeMenu.queryByRole("button", { name: "gpt-6-astra" })).toBeNull();
    fireEvent.click(claudeMenu.getByRole("button", { name: "Sonnet" }));
    fireEvent.change(claudeMenu.getByRole("slider"), { target: { value: "2" } });
    fireEvent.keyDown(multiMenu.getByRole("tab", { name: "@reviewer" }), { key: "ArrowLeft" });
    expect(multiMenu.getByRole("tab", { name: "@codex" }).getAttribute("aria-selected")).toBe("true");
    expect(multiMenu.getByRole("slider").getAttribute("aria-valuetext")).toBe("Ultra");
    fireEvent.click(multiMenu.getByRole("button", { name: "Done" }));

    fireEvent.click(send);
    expect(sendMessage).toHaveBeenLastCalledWith("Please ask (@Reviewer) and @codex for help", {
      recipient_overrides: {
        codex: { model: "gpt-6-astra", effort: "ultra" },
        reviewer: { model: "sonnet", effort: "medium" },
      },
    });

    await waitFor(() => expect((send as HTMLButtonElement).disabled).toBe(true));
    draft("Ask @codex to coordinate with @reviewer");
    fireEvent.click(send);
    expect(sendMessage).toHaveBeenLastCalledWith("Ask @codex to coordinate with @reviewer", {
      recipient_overrides: {
        codex: { model: "gpt-6-astra", effort: "ultra" },
        reviewer: { model: "sonnet", effort: "medium" },
      },
    });
    await waitFor(() => expect((send as HTMLButtonElement).disabled).toBe(true));
    draft("@orchestrator ask @reviewer to check this");
    const resetMenu = openMenu("codex");
    expect(resetMenu.getByRole("slider").getAttribute("aria-valuetext")).toBe("Ultra");
    fireEvent.click(resetMenu.getByRole("button", { name: "gpt-5.6-luna" }));
    expect(resetMenu.getByRole("slider").getAttribute("aria-valuetext")).toBe("Default · Low");
    fireEvent.click(resetMenu.getByRole("button", { name: "Done" }));
    fireEvent.click(send);
    expect(sendMessage).toHaveBeenLastCalledWith("@orchestrator ask @reviewer to check this", {
      recipient_overrides: { codex: { model: "gpt-5.6-luna", effort: null } },
    });

    await waitFor(() => expect((send as HTMLButtonElement).disabled).toBe(true));
    draft("/diff");
    fireEvent.click(send);
    expect(useAppStore.getState().workspaceTabs.some((tab) => tab.kind === "diff" &&
      tab.id === useAppStore.getState().activeTabId)).toBe(true);
  });

  it("removes clutter texts, unifies Open/New buttons, supports Archived section, and hides Promote in standalone mode", async () => {
    vi.spyOn(api, "patchSession").mockResolvedValue({
      session: {
        id: "s_active",
        project_id: null,
        title: "Quick Task",
        base_branch: null,
        base_commit_sha: null,
        integration_branch: "mh/s_active/integration",
        integration_wt_path: null,
        isolation_mode: "worktree_per_member",
        orchestrator_member: "codex",
        confirm_before_dispatch: false,
        max_hops: 6,
        permission_policy: "require_approval",
        working_summary: "",
        archived_at: 1700000,
        created_at: 0,
        updated_at: 0,
      },
    });
    vi.spyOn(api, "listStandaloneSessions").mockResolvedValue({
      sessions: [
        {
          id: "s_active",
          project_id: null,
          title: "Quick Task",
          base_branch: null,
          base_commit_sha: null,
          integration_branch: null,
          integration_wt_path: null,
          isolation_mode: "worktree_per_member",
          orchestrator_member: "codex",
          confirm_before_dispatch: false,
          max_hops: 6,
          permission_policy: "require_approval",
          working_summary: "",
          archived_at: 1700000,
          created_at: 0,
          updated_at: 0,
        },
      ],
    });

    useAppStore.setState({
      sidebarCollapsed: false,
      activeProjectId: null,
      projects: [],
      sessions: [
        {
          id: "s_active",
          project_id: null,
          title: "Quick Task",
          base_branch: null,
          base_commit_sha: null,
          integration_branch: "mh/s_active/integration",
          integration_wt_path: null,
          isolation_mode: "worktree_per_member",
          orchestrator_member: "codex",
          confirm_before_dispatch: false,
          max_hops: 6,
          permission_policy: "require_approval",
          working_summary: "",
          archived_at: null,
          created_at: 0,
          updated_at: 0,
        },
        {
          id: "s_old",
          project_id: null,
          title: "Old Archived Task",
          base_branch: null,
          base_commit_sha: null,
          integration_branch: null,
          integration_wt_path: null,
          isolation_mode: "shared_cwd",
          orchestrator_member: null,
          confirm_before_dispatch: false,
          max_hops: 6,
          permission_policy: "require_approval",
          working_summary: "",
          archived_at: 123456,
          created_at: 0,
          updated_at: 0,
        },
      ],
      activeSession: null,
      probes: [
        {
          adapter_id: "codex",
          display_name: "Codex",
          accent_color: "#10a37f",
          installed: true,
          resolved_command: "/usr/bin/codex",
          auth_detected: true,
          auth_hint: "Ready",
          strengths: [],
        },
      ],
    });

    render(
      <div className="flex">
        <Sidebar />
        <ChatPane />
      </div>
    );

    expect(screen.queryByText(/Obsidian/)).toBeNull();
    expect(screen.queryByText(/isolated worktrees · Auto-named/i)).toBeNull();
    const openBtn = screen.getByRole("button", { name: /^Open$/i });
    const newBtn = screen.getByRole("button", { name: /^New chat$/i });
    expect(openBtn.className).toBe(newBtn.className);

    fireEvent.click(screen.getByText("Archived (1)"));
    expect(screen.getByText("Old Archived Task")).toBeTruthy();

    fireEvent.contextMenu(screen.getByText("Quick Task"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Archive" }));
    await waitFor(() => {
      expect(api.patchSession).toHaveBeenCalledWith("s_active", { archived: true });
    });

    cleanup();
    useAppStore.setState({
      activeSession: {
        id: "s_standalone",
        project_id: null,
        title: "Standalone",
        base_branch: "main",
        base_commit_sha: null,
        integration_branch: "mh/s_standalone/integration",
        integration_wt_path: null,
        isolation_mode: "worktree_per_member",
        orchestrator_member: "codex",
        confirm_before_dispatch: false,
        max_hops: 6,
        permission_policy: "require_approval",
        working_summary: "",
        created_at: 0,
        updated_at: 0,
      },
      sessionDiff: {
        integration_branch: "mh/s_standalone/integration",
        base_commit_sha: "abc123",
        project_checkout: null,
        base_branch: "main",
        ahead_commits: 1,
        diff_stat: { files_changed: 1, insertions: 4, deletions: 1 },
        unified_diff: "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n",
        truncated: false,
      },
    });
    render(<DiffReviewModal onClose={() => {}} />);
    expect(screen.queryByRole("button", { name: /Promote to/i })).toBeNull();
  });


  it("withholds the cached diff and blocks promotion until the current diff has loaded", async () => {
    const stale = {
      integration_branch: "mh/s_review/integration",
      base_commit_sha: "abc123",
      project_checkout: { branch: "main", head_sha: "def456", blocked_reason: null },
      base_branch: "main",
      ahead_commits: 1,
      diff_stat: { files_changed: 1, insertions: 1, deletions: 1 },
      unified_diff: "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+cached version\n",
      truncated: false,
    };
    useAppStore.setState({
      activeSession: {
        id: "s_review", project_id: "project", title: "Review", base_branch: "main", base_commit_sha: null,
        integration_branch: stale.integration_branch, integration_wt_path: null, isolation_mode: "worktree_per_member",
        orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6, permission_policy: "require_approval",
        working_summary: "", created_at: 0, updated_at: 0,
      },
      sessionDiff: stale,
    });
    let resolveDiff!: (data: { diff: typeof stale }) => void;
    vi.spyOn(api, "getSessionDiff").mockImplementation(() => new Promise((resolve) => { resolveDiff = resolve; }));
    const promote = vi.spyOn(api, "promoteSession");
    const request = useAppStore.getState().refreshSessionDiff();
    render(<DiffReviewModal onClose={() => {}} />);
    expect(screen.getByRole("status").textContent).toContain("Loading session changes");
    expect(screen.queryByText(/cached version/)).toBeNull();
    const button = screen.getByRole<HTMLButtonElement>("button", { name: "Promote to main" });
    expect(button.disabled).toBe(true);
    fireEvent.click(button);
    expect(promote).not.toHaveBeenCalled();
    await act(async () => {
      resolveDiff({ diff: { ...stale, unified_diff: stale.unified_diff.replace("cached version", "fresh version") } });
      await request;
    });
    expect(screen.getByText(/fresh version/)).toBeTruthy();
    expect(button.disabled).toBe(false);
    expect(screen.getByText(/main has moved since this session started/)).toBeTruthy();
    promote.mockRejectedValueOnce(new Error("The project checkout changed. Review the latest changes."));
    const blocked = { ...stale, project_checkout: { branch: "main", head_sha: "fed123", blocked_reason: "Commit or stash your project changes first." } };
    vi.mocked(api.getSessionDiff).mockResolvedValueOnce({ diff: blocked });
    fireEvent.click(button);
    fireEvent.click(screen.getByRole("button", { name: /Squash Merge/ }));
    await screen.findByText(blocked.project_checkout.blocked_reason);
    expect(promote).toHaveBeenCalledExactlyOnceWith("s_review", "squash", "def456");
    expect(screen.getByRole("alert").textContent).toContain("project checkout changed");
    expect(button.disabled).toBe(true);
  });

  it("keeps the review open with a warning when the target moved but the session was not updated", async () => {
    const report = {
      integration_branch: "mh/s_review/integration",
      base_commit_sha: "abc123",
      project_checkout: { branch: "main", head_sha: "def456", blocked_reason: null },
      base_branch: "main",
      ahead_commits: 1,
      diff_stat: { files_changed: 1, insertions: 1, deletions: 1 },
      unified_diff: "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n",
      truncated: false,
    };
    useAppStore.setState({
      activeSession: {
        id: "s_review", project_id: "project", title: "Review", base_branch: "main", base_commit_sha: null,
        integration_branch: report.integration_branch, integration_wt_path: null, isolation_mode: "worktree_per_member",
        orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6, permission_policy: "require_approval",
        working_summary: "", created_at: 0, updated_at: 0,
      },
      sessionDiff: report,
      sessionDiffStatus: "ready",
    });
    const warning = "Promoted changes to main, but could not update the session worktree: locked. Promote again to retry the update.";
    const promote = vi.spyOn(api, "promoteSession").mockResolvedValueOnce({
      result: { mode: "merge", target_branch: "main", summary: "Merged mh/s_review/integration into main", new_head_sha: "abc123fe" },
      warning,
    });
    const push = vi.spyOn(api, "gitPushProject").mockResolvedValue({ message: "Pushed main to origin/main." });
    const refresh = vi.spyOn(api, "getSessionDiff").mockResolvedValue({ diff: report });
    const onClose = vi.fn();
    render(<DiffReviewModal onClose={onClose} />);
    fireEvent.click(screen.getByRole("button", { name: "Promote to main" }));
    fireEvent.click(screen.getByRole("button", { name: /Fast-Forward \/ Merge/ }));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("could not update the session worktree"));
    expect(promote).toHaveBeenCalledExactlyOnceWith("s_review", "merge", "def456");
    expect(refresh).toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(push).not.toHaveBeenCalled();
    const notice = useInAppNotifications.getState().items.find((item) => item.message === warning);
    expect(notice?.action?.label).toBe("Push main");
    await act(async () => { notice?.action?.run(); });
    expect(push).toHaveBeenCalledExactlyOnceWith("project", { expected_branch: "main", expected_head_sha: "abc123fe" });
  });

  it("uses branch event totals in the header and refreshes a full diff only for open reviews", async () => {
    const store = useAppStore.getState();
    useAppStore.setState({ activeSession: { ...testSession, isolation_mode: "worktree_per_member" } });
    const full = vi.spyOn(api, "getSessionDiff").mockResolvedValue({ diff: null });
    const summary = vi.spyOn(api, "getSessionDiffSummary");
    const event = { type: "git.branch_updated" as const, session_id: testSession.id, integration_branch: "integration",
      ahead_commits: 1, diff_stat: { files_changed: 2, insertions: 10, deletions: 3 } };
    store.handleWsEvent(event);
    expect(useAppStore.getState().sessionDiffSummary?.diff_stat).toEqual(event.diff_stat);
    expect(full).not.toHaveBeenCalled();
    expect(summary).not.toHaveBeenCalled();
    store.setDiffModalOpen(true);
    await waitFor(() => expect(full).toHaveBeenCalledTimes(1));
    store.handleWsEvent(event);
    await waitFor(() => expect(full).toHaveBeenCalledTimes(2));
    store.setDiffModalOpen(false);
    store.handleWsEvent(event);
    expect(full).toHaveBeenCalledTimes(2);
  });

  it("applies the labeled approval and turn controls to the current session", async () => {
    const close = vi.fn();
    useAppStore.setState({ activeSession: testSession, settingsSection: "session" });
    const patch = vi.spyOn(api, "patchSession").mockImplementation(async (_id, change) => ({
      session: { ...useAppStore.getState().activeSession!, ...change }, harness_warnings: [],
    }));
    render(<SettingsDialog onClose={close} />);
    const radio = screen.getByRole<HTMLInputElement>("radio", { name: "Require approval" });
    expect(radio.checked).toBe(true);
    fireEvent.click(screen.getByRole("radio", { name: "Approve for me" }));
    await waitFor(() => expect(radio.checked).toBe(false));
    fireEvent.click(screen.getByRole("button", { name: /^Advanced\b/ }));
    const guidance = screen.getByRole("combobox", { name: "Direct guidance" });
    fireEvent.click(guidance);
    fireEvent.click(screen.getByRole("option", { name: "Interrupt the addressed agent" }));
    await waitFor(() => expect(guidance.getAttribute("data-value")).toBe("interrupt"));
    expect(patch).toHaveBeenCalledWith(testSession.id, { guidance_mode: "interrupt" });
    const slider = screen.getByRole("slider", { name: "Agent hop limit" });
    fireEvent.change(slider, { target: { value: "9" } });
    expect(slider.getAttribute("aria-valuetext")).toBe("9 hops");
    fireEvent.click(screen.getByRole("button", { name: "Close settings" }));
    await waitFor(() => expect(patch).toHaveBeenLastCalledWith(testSession.id, { max_hops: 9 }));
    expect(close).toHaveBeenCalledOnce();
  });

  it("opens the persona editor from the Global Personas heading and saves the form", async () => {
    useAppStore.setState({
      adapters: { codex: {
        display_name: "Codex", accent_color: "#10a37f", enabled: true, command: "codex", args: [],
        quota_provider: "manual", exact_quota_probe_opt_in: false,
        characteristics: { strengths: [], latency_tier: "", context_window_tier: "" },
      } },
    });
    const save = vi.spyOn(api, "saveGlobalPersona").mockImplementation(async (persona) => ({ persona }));
    render(<SettingsDialog onClose={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: "Personas" }));
    const section = within(screen.getByRole("region", { name: "Personas" }));
    const header = section.getByRole("heading", { name: "Personas", level: 2 }).closest("header");
    expect(header).not.toBeNull();
    if (!header) throw new Error("Global Personas heading is outside its header");
    expect(within(header).getByRole("button", { name: "Help for Global personas" })).toBeTruthy();
    expect(section.getByRole("heading", { name: "No personas yet" })).toBeTruthy();
    expect(within(header).queryByRole("button", { name: "New persona" })).toBeNull();
    fireEvent.click(section.getByRole("button", { name: "New persona" }));
    fireEvent.change(section.getByRole("textbox", { name: "Handle" }), { target: { value: "@reviewer" } });
    fireEvent.change(section.getByRole("textbox", { name: "Display name" }), { target: { value: "Reviewer" } });
    fireEvent.click(section.getByRole("button", { name: "Save persona" }));
    expect(await section.findByRole("heading", { name: "Reviewer" })).toBeTruthy();
    expect(save).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ handle: "reviewer", adapter_id: "codex" }));
  });

  it("renders Storage & data tab in Settings and runs cleanup actions", async () => {
    if (!HTMLDialogElement.prototype.showModal) {
      HTMLDialogElement.prototype.showModal = function () {
        this.open = true;
      };
    }

    vi.spyOn(api, "getStorage").mockResolvedValue({
      storage: {
        total_bytes: 5 * 1024 * 1024 + 64 * 1024,
        database_bytes: 512 * 1024,
        active_worktrees_bytes: 2 * 1024 * 1024,
        active_worktrees_count: 1,
        standalone_workspaces_bytes: 1024 * 1024,
        standalone_count: 1,
        archived_sessions_count: 2,
        archived_bytes: 1024 * 1024,
        cache_and_orphans_bytes: 512 * 1024,
        blob_cache_bytes: 128 * 1024,
        recovered_workspace_bytes: 64 * 1024,
        accounting_incomplete: true,
        orphan_dirs_count: 1,
        data_dir: "/home/user/.local/share/meta-harness",
        workspaces_dir: "/home/user/.meta-harness/workspaces",
      },
    });
    vi.spyOn(api, "cleanupStorage").mockResolvedValue({
      result: {
        action: "delete_archived",
        removed_sessions: 2,
        removed_dirs: 2,
        freed_bytes: 1024 * 1024,
      },
      storage: {
        total_bytes: 4 * 1024 * 1024,
        database_bytes: 512 * 1024,
        active_worktrees_bytes: 2 * 1024 * 1024,
        active_worktrees_count: 1,
        standalone_workspaces_bytes: 1024 * 1024,
        standalone_count: 1,
        archived_sessions_count: 0,
        archived_bytes: 0,
        cache_and_orphans_bytes: 512 * 1024,
        orphan_dirs_count: 1,
        data_dir: "/home/user/.local/share/meta-harness",
        workspaces_dir: "/home/user/.meta-harness/workspaces",
      },
    });
    vi.spyOn(api, "listStandaloneSessions").mockResolvedValue({ sessions: [] });

    render(<><SettingsDialog onClose={() => {}} /><NotificationViewport /></>);
    fireEvent.click(screen.getByRole("button", { name: "Storage & data" }));
    fireEvent.click(await screen.findByRole("button", { name: /^Advanced\b/ }));

    await waitFor(() => {
      expect(screen.getByText("5.06 MB")).toBeTruthy();
      expect(screen.getByText("Archived sessions (2)")).toBeTruthy();
      expect(screen.getByText("Git Blob Cache")).toBeTruthy();
      expect(screen.getByText("128.0 KB")).toBeTruthy();
      expect(screen.getByText("Recovered workspaces")).toBeTruthy();
      expect(screen.getByText("64.0 KB")).toBeTruthy();
      expect(screen.getByText(/Storage totals may omit database backups or workspace recovery files/)).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: /Delete Archived Sessions/i }));
    expect(api.cleanupStorage).not.toHaveBeenCalledWith("delete_archived");
    fireEvent.click(screen.getByRole("button", { name: "Delete sessions" }));
    await waitFor(() => {
      expect(api.cleanupStorage).toHaveBeenCalledWith("delete_archived");
      expect(within(screen.getByRole("dialog", { name: "Settings" })).getByRole("status").textContent)
        .toMatch(/Deleted 2 archived sessions/);
    });
  });

  it("places skill refresh in the header and keeps the directory and install actions separate", async () => {
    const skillsDir = "/data/" + "long-workspace-folder-".repeat(5) + "skills";
    const refreshSkills = vi.fn().mockResolvedValue(undefined);
    vi.spyOn(api, "listSkills").mockResolvedValue({ skills: [], skills_dir: skillsDir });
    useAppStore.setState({ skillsDir, refreshSkills });
    render(<SettingsDialog onClose={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: "Skills" }));

    const section = screen.getByRole("region", { name: "Skills" });
    const header = within(section).getByRole("heading", { name: "Skills" }).closest("header")!;
    expect(within(header).getByRole("button", { name: "Help for Skills" })).toBeTruthy();
    const refresh = within(header).getByRole("button", { name: "Refresh" });
    const addSkill = within(header).getByRole("button", { name: "Add skill" });
    const directory = within(section).getByText(skillsDir);
    expect(header.contains(directory)).toBe(false);
    expect(directory.classList.contains("select-text")).toBe(true);
    expect(directory.classList.contains("[overflow-wrap:anywhere]")).toBe(true);
    const before = refreshSkills.mock.calls.length;
    await act(async () => { fireEvent.click(refresh); });
    expect(refreshSkills.mock.calls.length).toBe(before + 1);
    fireEvent.click(addSkill);
    const menu = screen.getByRole("menu", { name: "Add skill" });
    expect(within(menu).getAllByRole("menuitem").map((item) => item.textContent)).toEqual([
      "From folder…", "From Git…", "Create skill…",
    ]);
    fireEvent.click(within(menu).getByRole("menuitem", { name: "From Git…" }));
    const git = screen.getByRole("dialog", { name: "Install from Git" });
    expect(within(git).getByRole("textbox", { name: "Repository" }).getAttribute("spellcheck")).toBe("false");
    fireEvent.click(within(git).getByRole("button", { name: "Cancel" }));
    fireEvent.click(addSkill);
    fireEvent.click(screen.getByRole("menuitem", { name: "Create skill…" }));
    const create = screen.getByRole("dialog", { name: "Create skill" });
    fireEvent.change(within(create).getByRole("textbox", { name: "Name" }), { target: { value: "Review Go code" } });
    expect(within(create).getByRole<HTMLInputElement>("textbox", { name: "Command" }).value).toBe("/review-go-code");
  });

  it("exposes enabled skills in Composer / menu and manages skills in Settings", async () => {
    if (!HTMLDialogElement.prototype.showModal) {
      HTMLDialogElement.prototype.showModal = function () {
        this.open = true;
      };
    }

    const builtinSkill = {
      id: "meta-harness-docs",
      name: "Meta-Harness Docs",
      description: "Comprehensive Meta-Harness usage and development guide.",
      source: "builtin" as const,
      origin: "embedded",
      enabled: true,
      builtin_modified: false,
      skill_dir: "/data/skills/meta-harness-docs",
      skill_md_path: "/data/skills/meta-harness-docs/SKILL.md",
      files: ["SKILL.md", "references/usage-and-workflows.md"],
      updated_at: 100,
    };

    useAppStore.setState({
      skills: [builtinSkill],
      skillsDir: "/data/skills",
      probes: [
        {
          adapter_id: "codex",
          display_name: "Codex",
          accent_color: "#10a37f",
          installed: true,
          resolved_command: "/usr/bin/codex",
          auth_detected: true,
          auth_hint: "Ready",
          strengths: [],
        },
      ],
    });

    type SkillFile = Awaited<ReturnType<typeof api.getSkillDetail>>;
    let finishSkillFile: (file: SkillFile) => void = () => {};
    const slowFile = new Promise<SkillFile>((resolve) => { finishSkillFile = resolve; });
    vi.spyOn(api, "getSkillDetail").mockReturnValueOnce(slowFile).mockResolvedValue({
      detail: {
        skill: builtinSkill,
        file_path: "references/usage-and-workflows.md",
        content: "# Usage and workflows",
      },
    });
    vi.spyOn(api, "patchSkill").mockResolvedValue({
      skill: { ...builtinSkill, enabled: false },
    });
    vi.spyOn(api, "listSkills").mockResolvedValue({
      skills: [{ ...builtinSkill, enabled: false }], skills_dir: "/data/skills",
    });

    render(<SettingsDialog onClose={() => {}} />);
    fireEvent.click(screen.getByRole("button", { name: "Skills" }));

    expect(screen.getByText("Meta-Harness Docs")).toBeTruthy();
    expect(screen.getByText("/meta-harness-docs")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Inspect files" }));
    fireEvent.click(screen.getByRole("button", { name: "references/usage-and-workflows.md" }));
    expect((await screen.findByDisplayValue("# Usage and workflows") as HTMLTextAreaElement).readOnly).toBe(true);
    await act(async () => {
      finishSkillFile({ detail: { skill: builtinSkill, file_path: "SKILL.md", content: "# Meta-Harness Docs" } });
      await slowFile;
    });
    expect(screen.getByDisplayValue("# Usage and workflows")).toBeTruthy();

    fireEvent.click(screen.getByRole("switch", { name: "Enabled · Meta-Harness Docs" }));
    await waitFor(() => {
      expect(api.patchSkill).toHaveBeenCalledWith("meta-harness-docs", {
        enabled: false,
        project_id: null,
      });
      expect(screen.getByRole<HTMLInputElement>("switch", { name: "Enabled · Meta-Harness Docs" }).checked).toBe(false);
    });

    cleanup();
    const skillCommands = new Map([["meta-harness-docs", "skill" as const]]);
    const { container } = render(
      <MentionEditor
        value="/meta-harness-docs @codex explain"
        validHandles={new Set(["codex"])}
        slashCommands={skillCommands}
        onChange={() => {}}
        onMentionQuery={() => {}}
      />
    );
    const pill = container.querySelector('[data-slash="meta-harness-docs"]');
    expect(pill?.getAttribute("data-slash-kind")).toBe("skill");
    const textbox = screen.getByRole("textbox", { name: "Message group chat" });
    expect(serializeMentionDom(textbox)).toBe("/meta-harness-docs @codex explain");
  });
});

it("syncs remote session changes without switching the active chat or losing its draft", () => {
  const current = { ...testSession, id: "reading" };
  useAppStore.setState({ activeSession: current, sessions: [current], activeTabId: "session:reading",
    workspaceTabs: [{ kind: "session", id: "session:reading", sessionId: "reading", title: current.title, projectId: null }] });
  const state = useAppStore.getState();
  state.updateComposerDraft("reading", () => ({ text: "Local draft" }));
  state.handleWsEvent({ type: "session.updated", session: { ...testSession, id: "another" } });
  state.handleWsEvent({ type: "session.updated", session: { ...testSession, id: "another", title: "Renamed" } });
  expect(useAppStore.getState().sessions.map(s => s.id)).toHaveLength(2);
  expect(useAppStore.getState().sessions.find(s => s.id === "another")?.title).toBe("Renamed");
  state.handleWsEvent({ type: "session.deleted", session_id: "another" });
  expect(useAppStore.getState().activeTabId).toBe("session:reading");
  expect(useAppStore.getState().activeSession).toBe(current);
  expect(useAppStore.getState().composerDrafts.reading.text).toBe("Local draft");
  state.handleWsEvent({ type: "session.deleted", session_id: "reading" });
  expect(useAppStore.getState().sessions).toHaveLength(0);
  expect(useAppStore.getState().activeSession).toBeNull();
  expect(useAppStore.getState().workspaceTabs.some(t => t.id === "session:reading")).toBe(false);
});

it("removes a recent project without navigating out of its open chat", async () => {
  const project = { id: "demo", name: "Demo project", root_path: "/demo", is_git_repo: false, created_at: 0, last_opened_at: 0 };
  const chat = { ...testSession, project_id: project.id };
  useAppStore.setState({ activeProjectId: project.id, projects: [project], activeSession: chat, sessions: [chat] });
  const hide = vi.spyOn(api, "forgetRecentProject").mockResolvedValue({});
  render(<Sidebar />);
  fireEvent.click(screen.getByRole("button", { name: "Demo project" }));
  fireEvent.click(screen.getByRole("button", { name: "Remove Demo project from recent projects" }));
  await waitFor(() => expect(screen.queryByRole("button", { name: "Remove Demo project from recent projects" })).toBeNull());
  expect(hide).toHaveBeenCalledWith(project.id);
  expect(useAppStore.getState().activeSession?.id).toBe(chat.id);
  expect(useAppStore.getState().sessions).toEqual([chat]);
});

it("opens quota previews for signed-in harnesses and remote logout from the workspace menu", async () => {
  const codex = { adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f",
    installed: true, resolved_command: "codex-acp", auth_detected: true, auth_hint: "Signed in", strengths: [] };
  const claude = { ...codex, adapter_id: "claude", display_name: "Claude Code", auth_detected: false };
  const probes = [codex, claude];
  const probe = vi.spyOn(api, "probeAdapters").mockResolvedValue({ probes });
  const quota = {
    adapter_id: "codex", plan_label: "Test plan", window_5h_remaining_pct: 64, window_5h_resets_at: null,
    weekly_remaining_pct: null, weekly_resets_at: null, local_5h_tokens_est: 0, rate_limited_until: null,
    exact_probe_opt_in: true, source: "live_probe" as const, updated_at: 1,
  };
  useAppStore.setState({ remoteAccess: true, probes, quotas: { codex: quota, claude: { ...quota, adapter_id: "claude" } } });
  render(<Sidebar />);
  fireEvent.click(screen.getByRole("button", { name: "Usage and settings" }));
  expect(screen.getByRole("heading", { name: "Subscription usage" })).toBeTruthy();
  expect(screen.getByText("64% left")).toBeTruthy();
  expect(screen.queryByText("Claude Code")).toBeNull();
  expect(screen.getByRole("button", { name: "Log out" })).toBeTruthy();
  fireEvent.keyDown(screen.getByRole("button", { name: "Settings" }), { key: "Escape" });
  expect(screen.queryByRole("dialog", { name: "Usage and settings menu" })).toBeNull();
  await waitFor(() => expect(probe).toHaveBeenCalledOnce());
});

it("suppresses background browser menus and retains custom text-field actions", () => {
  render(<><InputContextMenu /><button>Toolbar</button><input aria-label="Text" /></>);
  expect(fireEvent.contextMenu(screen.getByRole("button", { name: "Toolbar" }))).toBe(false);
  fireEvent.contextMenu(screen.getByRole("textbox"));
  expect(screen.getByRole("menu", { name: "Text field actions" })).toBeTruthy();
});

it("lists login metadata and revokes the selected remote device", async () => {
  const phone = { id: "phone", os: "iOS", browser: "Safari", location: "Europe/Paris (time zone)",
    remembered: true, current: false, created_at: 100, last_seen_at: 200, expires_at: 300 };
  const laptop = { ...phone, id: "here", os: "Linux", browser: "Firefox", current: true };
  vi.spyOn(api, "devices").mockResolvedValueOnce({ devices: [laptop, phone] }).mockResolvedValue({ devices: [laptop] });
  const revoke = vi.spyOn(api, "revokeDevice").mockResolvedValue({});
  useAppStore.setState({ remoteAccess: true, settingsSection: "authentication" });
  render(<SettingsDialog onClose={() => {}} />);
  expect(await screen.findByText("This device")).toBeTruthy();
  expect(screen.getAllByText(phone.location)).toHaveLength(2);
  fireEvent.click(screen.getByRole("button", { name: "Revoke Safari on iOS" }));
  await waitFor(() => expect(screen.queryByText("Safari on iOS")).toBeNull());
  expect(revoke).toHaveBeenCalledExactlyOnceWith("phone");
  expect(screen.getByText("This device")).toBeTruthy();
});

it("verifies an older browser login before enrolling another passkey", async () => {
  const authClient = await import("./api/client");
  vi.spyOn(authClient, "passkeyOrigin").mockReturnValue(true);
  vi.spyOn(authClient, "supportsPasskeys").mockReturnValue(true);
  vi.spyOn(api, "passkeys").mockResolvedValue({ passkeys: [] });
  vi.spyOn(api, "devices").mockResolvedValue({ devices: [] });
  const register = vi.spyOn(api, "registerPasskey")
    .mockRejectedValueOnce(new authClient.ApiError("Verify your identity.", 428))
    .mockResolvedValueOnce(undefined);
  const verify = vi.spyOn(api, "verifyLogin").mockResolvedValue(undefined);
  useAppStore.setState({ remoteAccess: true, settingsSection: "authentication" });
  render(<SettingsDialog onClose={() => {}} />);
  fireEvent.click(screen.getByRole("button", { name: "Add passkey" }));
  fireEvent.click(await screen.findByRole("button", { name: "Use pairing token instead" }));
  fireEvent.change(await screen.findByLabelText("Pairing token for enrollment"), { target: { value: "fixture-proof" } });
  fireEvent.click(screen.getByRole("button", { name: "Verify with token" }));
  await waitFor(() => expect(verify).toHaveBeenCalledWith("fixture-proof"));
  fireEvent.click(await screen.findByRole("button", { name: "Add passkey" }));
  await waitFor(() => expect(register).toHaveBeenCalledTimes(2));
});

it("exposes keyboard shortcuts from CommandPalette and Settings About, and tucks manual quota when live quota is active", async () => {
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
  }
  const openShortcuts = vi.fn();
  useAppStore.setState({
    settingsSection: "about",
    probes: [{
      adapter_id: "codex",
      display_name: "Codex",
      accent_color: "#10a37f",
      installed: true,
      resolved_command: "/usr/bin/codex",
      auth_detected: true,
      auth_hint: "Ready",
      strengths: [],
    }],
    quotas: {
      codex: {
        adapter_id: "codex",
        plan_label: "Pro",
        window_5h_remaining_pct: 80,
        window_5h_resets_at: null,
        weekly_remaining_pct: 92,
        weekly_resets_at: null,
        local_5h_tokens_est: 0,
        rate_limited_until: null,
        exact_probe_opt_in: true,
        source: "live_probe",
        credits_label: null,
        updated_at: 1,
      },
    },
  });

  const { unmount } = render(<SettingsDialog onClose={() => {}} onOpenShortcuts={openShortcuts} />);
  fireEvent.click(screen.getByRole("button", { name: "View shortcuts" }));
  expect(openShortcuts).toHaveBeenCalledOnce();

  fireEvent.click(screen.getByRole("button", { name: "Harnesses & models" }));
  const harness = screen.getByRole("heading", { name: /^Codex$/ }).closest("section")!;
  const advanced = within(harness).getByRole("button", { name: /^Advanced\b/ });
  if (advanced.getAttribute("aria-expanded") !== "true") fireEvent.click(advanced);
  expect(screen.queryByRole("button", { name: "Save calibration" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Manual quota calibration" }));
  expect(screen.getByRole("button", { name: "Save calibration" })).toBeTruthy();
  unmount();

  vi.spyOn(api, "listStandaloneSessions").mockResolvedValue({ sessions: [] });
  render(<CommandPalette onClose={() => {}} onOpenShortcuts={openShortcuts} />);
  fireEvent.click(screen.getByRole("button", { name: /Keyboard shortcuts/i }));
  await waitFor(() => expect(openShortcuts).toHaveBeenCalledTimes(2));
});

it("formats full code block language labels and omits unknown or plain-text labels", () => {
  const content = [
    "```ts",
    "const x = 1;",
    "```",
    "",
    "```plaintext",
    "plain output",
    "```",
    "",
    "```mysterylang",
    "raw block",
    "```",
  ].join("\n");
  render(<MarkdownBlock content={content} sessionId={null} />);
  expect(screen.getByText("TypeScript")).toBeTruthy();
  expect(screen.queryByText(/^ts$/i)).toBeNull();
  expect(screen.queryByText(/plaintext/i)).toBeNull();
  expect(screen.queryByText(/mysterylang/i)).toBeNull();
  expect(screen.queryByText(/^code$/i)).toBeNull();
});

it("persists Monaco editor font size and auto-save in Appearance settings", () => {
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
  }
  useAppStore.setState({ settingsSection: "appearance", editorAutoSave: false });
  render(<SettingsDialog onClose={() => {}} />);
  expect(screen.getByText("13px")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Increase editor font size" }));
  expect(useAppStore.getState().editorFontSize).toBe(14);
  expect(window.localStorage.getItem("mh_editor_font_size")).toBe("14");
  expect(screen.getByText("14px")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Reset to 13px" }));
  expect(useAppStore.getState().editorFontSize).toBe(13);

  const autoSave = screen.getByRole("switch", { name: "Auto-save edited files" });
  expect((autoSave as HTMLInputElement).checked).toBe(false);
  fireEvent.click(autoSave);
  expect(useAppStore.getState().editorAutoSave).toBe(true);
  expect(window.localStorage.getItem("mh_editor_auto_save")).toBe("true");
  fireEvent.click(autoSave);
  expect(useAppStore.getState().editorAutoSave).toBe(false);
  expect(window.localStorage.getItem("mh_editor_auto_save")).toBe("false");
});

it("keeps project Files accessible when a local project has no active chats", async () => {
  const listDir = vi.spyOn(api, "projectDirectory").mockResolvedValue({
    entries: [{ name: "README.md", path: "README.md", kind: "file", size: 24, modified_ms: null }],
  });
  useAppStore.setState({
    activeProjectId: "proj-empty",
    activeSession: null,
    sessions: [],
    projects: [{
      id: "proj-empty",
      name: "Starter App",
      kind: "local",
      root_path: "/tmp/starter-app",
      ssh_target: null,
      ssh_remote_path: null,
      is_git_repo: true,
      check_command: null,
      workspace_backend: "native",
      cow_seed_dirs: [],
      in_recents: true,
      created_at: 0,
      last_opened_at: 0,
    }],
    workspaceTabs: [],
    activeTabId: null,
  });

  render(<Sidebar />);
  fireEvent.click(screen.getByRole("button", { name: "Files" }));
  await waitFor(() => expect(listDir).toHaveBeenCalledWith("proj-empty", "", expect.any(AbortSignal)));
  fireEvent.click(await screen.findByRole("button", { name: "README.md" }));
  expect(useAppStore.getState().workspaceTabs).toContainEqual(
    expect.objectContaining({ kind: "file", projectId: "proj-empty", sessionId: null, path: "README.md" })
  );
});

it("keeps subscription quota out of the composer even during cooldown", () => {
  const codex = {
    adapter_id: "codex",
    display_name: "Codex",
    accent_color: "#10a37f",
    installed: true,
    resolved_command: "codex-acp",
    auth_detected: true,
    auth_hint: "Signed in",
    strengths: [],
  };
  useAppStore.setState({
    probes: [codex],
    quotas: {
      codex: {
        adapter_id: "codex",
        plan_label: "Pro",
        window_5h_remaining_pct: 78,
        window_5h_resets_at: null,
        weekly_remaining_pct: 91,
        weekly_resets_at: null,
        local_5h_tokens_est: 0,
        rate_limited_until: null,
        exact_probe_opt_in: true,
        source: "live_probe",
        updated_at: 1,
      },
    },
  });
  const { rerender } = render(<Composer />);
  expect(screen.queryByRole("button", { name: /subscription usage/ })).toBeNull();
  useAppStore.setState({
    quotas: {
      codex: {
        adapter_id: "codex",
        plan_label: "Pro",
        window_5h_remaining_pct: 78,
        window_5h_resets_at: null,
        weekly_remaining_pct: 91,
        weekly_resets_at: null,
        local_5h_tokens_est: 0,
        rate_limited_until: Date.now() + 60_000,
        exact_probe_opt_in: true,
        source: "cooldown429",
        updated_at: 2,
      },
    },
  });
  rerender(<Composer />);
  expect(screen.queryByRole("button", { name: /subscription usage/ })).toBeNull();
});

it("lets users choose which dark theme Follow system resolves to", () => {
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
  }
  const preference = Object.assign(new EventTarget(), { matches: true });
  vi.stubGlobal("matchMedia", () => preference);
  useAppStore.setState({ settingsSection: "appearance", theme: "obsidian", systemDarkTheme: "obsidian" });

  render(<SettingsDialog onClose={() => {}} />);
  expect(screen.queryByRole("group", { name: "Follow system dark theme" })).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: /Follow system/ }));
  const darkPicker = screen.getByRole("group", { name: "Follow system dark theme" });
  expect(document.documentElement.dataset.theme).toBe("obsidian");

  fireEvent.click(within(darkPicker).getByRole("button", { name: "Tokyo Night" }));
  expect(useAppStore.getState().systemDarkTheme).toBe("tokyo-night");
  expect(window.localStorage.getItem("mh_system_dark_theme")).toBe("tokyo-night");
  expect(document.documentElement.dataset.theme).toBe("tokyo-night");

  preference.matches = false;
  useAppStore.getState().setTheme("system");
  expect(document.documentElement.dataset.theme).toBe("daylight");

  window.localStorage.removeItem("mh_theme");
  window.localStorage.removeItem("mh_system_dark_theme");
  useAppStore.setState({ theme: "obsidian", systemDarkTheme: "obsidian" });
  document.documentElement.setAttribute("data-theme", "obsidian");
});

it("clears a closed new-session draft while preserving it across open tabs", () => {
  const store = useAppStore.getState();
  useAppStore.setState({ activeProjectId: null, activeSession: null, workspaceTabs: [], composerDrafts: {} });
  store.startSessionDraft();
  const draft = useAppStore.getState().activeTabId!;
  const key = composerDraftKey(undefined, null);
  store.updateComposerDraft(key, () => ({ text: "an earlier draft", retry: undefined }));
  store.startSessionDraft();
  expect(useAppStore.getState().composerDrafts[key]?.text).toBe("an earlier draft");
  store.closeTab(draft);
  store.startSessionDraft();
  expect(useAppStore.getState().composerDrafts[key]).toBeUndefined();
});
