import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { canChooseWorkspace } from "./store/draftSlice";
import { api } from "./api/client";
import { cachedChatMessage, setupAppTest, testSession } from "./appTestFixtures";
import { ChatPane } from "./components/chat/ChatPane";
import { Composer } from "./components/chat/Composer";
import { serializeMentionDom } from "./components/chat/MentionEditor";
import { MessageRow } from "./components/chat/MessageRow";
import { DraftWorkspaceMode } from "./components/common/DraftWorkspaceMode";
import { OrchestratorPicker } from "./components/common/OrchestratorPicker";
import { WorkspaceTabs } from "./components/common/WorkspaceTabs";
import { Sidebar } from "./components/sidebar/Sidebar";
import { composerDraftKey, createAppStore, useAppStore } from "./store/useAppStore";
import type { AdapterProbeStatus, ChatMessage, Session, SessionMember } from "./types/api";

setupAppTest();

const codexProbe: AdapterProbeStatus = {
  adapter_id: "codex", display_name: "Codex", accent_color: "#10a37f", installed: true,
  resolved_command: "codex-acp", auth_detected: true, auth_hint: "Signed in", strengths: [],
};

function draftMember(probe: AdapterProbeStatus, sessionId: string): SessionMember {
  return {
    session_id: sessionId, handle: probe.adapter_id, adapter_id: probe.adapter_id, display_name: probe.display_name,
    role: "both", persona_prompt: "", worktree_branch: null, worktree_path: null, acp_session_id: null,
    active_model: null, active_effort: null, last_seen_msg_seq: 0,
  };
}

it("retries a failed welcome-screen send in the same session", async () => {
  const session = {
    id: "s_0123456789", project_id: null, title: "New session", base_branch: null, base_commit_sha: null,
    integration_branch: null, integration_wt_path: null, isolation_mode: "shared_cwd" as const,
    orchestrator_member: "claude", confirm_before_dispatch: false, max_hops: 6,
    permission_policy: "require_approval" as const, working_summary: "", created_at: 0, updated_at: 0,
  };
  const claude = { ...codexProbe, adapter_id: "claude", display_name: "Claude" };
  const selectSession = vi.fn().mockResolvedValue(undefined);
  useAppStore.setState({ selectSession, probes: [claude], gitStatus: { git_available: true, git_version: "2.47" } });
  const create = vi.spyOn(api, "createStandaloneSession").mockResolvedValue({ session, members: [draftMember(claude, session.id)] });
  const post = vi.spyOn(api, "postMessage")
    .mockRejectedValueOnce(new Error("Connection lost"))
    .mockResolvedValueOnce({ message: {
      id: "message", seq: 1, session_id: session.id, chain_id: "chain", parent_msg_id: null,
      sender_kind: "user", sender_id: "user", recipients: [], kind: "text", content: "Hello",
      turn_id: null, metadata: {}, created_at: 0,
    } });
  const { sendMessage, updateComposerDraft } = useAppStore.getState();
  const settings = { isolation_mode: "shared_cwd" as const, orchestrator_member: "claude", confirm_before_dispatch: true, permission_policy: "require_approval" as const };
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
  expect(patch).toHaveBeenCalledExactlyOnceWith(session.id, { confirm_before_dispatch: true, permission_policy: "require_approval" });
  expect(useAppStore.getState().composerDrafts["welcome:"]?.settings).toBeUndefined();
  expect(post.mock.calls.map(([id]) => id)).toEqual([session.id, session.id]);
  expect(selectSession).toHaveBeenCalledExactlyOnceWith(session.id);
});

it("uses the same available draft orchestrator in the picker, composer, and both send attempts", async () => {
  const claude = { ...codexProbe, adapter_id: "claude", display_name: "Claude" };
  const gemini = { ...codexProbe, adapter_id: "gemini", display_name: "Gemini" };
  const antigravity = { ...codexProbe, adapter_id: "antigravity", display_name: "Antigravity" };
  const session = { ...testSession, id: "draft-orchestrator", orchestrator_member: "codex" };
  useAppStore.setState({
    remoteAccess: true,
    probes: [claude, codexProbe, gemini],
    globalPersonas: [{ handle: "reviewer", adapter_id: "claude", display_name: "Reviewer", persona_prompt: "Review changes",
      active_model: null, active_effort: null }],
    selectSession: vi.fn().mockResolvedValue(undefined),
  });
  useAppStore.getState().updateComposerDraft(composerDraftKey(undefined, null), () => ({
    text: "Review this change", settings: { orchestrator_member: "reviewer" },
  }));
  const create = vi.spyOn(api, "createStandaloneSession").mockResolvedValue({
    session, members: [draftMember(codexProbe, session.id), draftMember(gemini, session.id)],
  });
  const patch = vi.spyOn(api, "patchSession").mockResolvedValue({ session: { ...session, orchestrator_member: "gemini" } });
  const post = vi.spyOn(api, "postMessage")
    .mockRejectedValueOnce(new Error("Connection lost"))
    .mockResolvedValueOnce({ message: { ...cachedChatMessage, session_id: session.id } });

  render(<><OrchestratorPicker /><Composer /></>);
  const picker = (handle: string) => screen.getByRole("button", { name: `Orchestrator @${handle}` });
  expect(picker("reviewer")).toBeTruthy();
  act(() => useAppStore.setState({ probes: [{ ...claude, auth_detected: false }, codexProbe, gemini] }));
  expect(picker("codex")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /model and reasoning effort$/ }));
  const model = screen.getByRole("group", { name: "Model and effort for @codex" });
  fireEvent.keyDown(model, { key: "Escape" });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await waitFor(() => {
    expect(post).toHaveBeenCalledOnce();
    expect(serializeMentionDom(screen.getByRole("textbox", { name: "Message group chat" }))).toBe("Review this change");
  });
  expect(create).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ orchestrator_member: "codex" }));

  act(() => useAppStore.setState({ probes: [antigravity, claude, { ...codexProbe, auth_detected: false }, gemini] }));
  expect(picker("gemini")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await waitFor(() => expect(post).toHaveBeenCalledTimes(2));
  expect(patch).toHaveBeenCalledExactlyOnceWith(session.id, { orchestrator_member: "gemini" });
  expect(create).toHaveBeenCalledOnce();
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
  expect(tabs.queryByText("Existing chat")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Existing chat" }));
  fireEvent.click(screen.getByRole("button", { name: "New chat" }));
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
  const session = { ...testSession, orchestrator_member: "codex" };
  useAppStore.setState({ probes: [codexProbe] });
  const create = vi.spyOn(api, "createStandaloneSession").mockResolvedValue({ session, members: [draftMember(codexProbe, session.id)] });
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

it.each([null, "project"])("uses the configured workspace mode until explicitly changed (%s)", async project => {
  useAppStore.setState({
    activeProjectId: project, activeSession: null, probes: [codexProbe],
    projects: [{ id: "project", name: "Local", root_path: "/project", is_git_repo: true, created_at: 0, last_opened_at: 0 }],
    gitStatus: { git_available: true, git_version: "2.47" }, defaultIsolationMode: "shared_cwd",
  });
  const quick = vi.spyOn(api, "createStandaloneSession").mockRejectedValue(new Error("Offline"));
  const local = vi.spyOn(api, "createSession").mockRejectedValue(new Error("Offline"));
  const { unmount } = render(<DraftWorkspaceMode />);
  const mode = screen.getByRole("combobox", { name: "Workspace mode" });
  expect(mode.textContent).toContain("Shared folder");
  expect(screen.getByText(/review or discard changes per chat/).textContent)
    .toContain(project ? "current branch" : "Quick Session");
  unmount();
  const { sendMessage, updateComposerDraft } = useAppStore.getState();
  const request = () => project ? local.mock.calls.at(-1)?.[1] : quick.mock.calls.at(-1)?.[0];
  await expect(sendMessage("Hello")).rejects.toThrow("Offline");
  expect(request()).toBeDefined();
  expect(request()).not.toHaveProperty("isolation_mode");
  updateComposerDraft(composerDraftKey(undefined, project), () => ({ settings: { isolation_mode: "worktree_per_member" } }));
  await expect(sendMessage("Hello")).rejects.toThrow("Offline");
  expect(request()).toHaveProperty("isolation_mode", "worktree_per_member");
});

it("offers a workspace choice for Git-backed local drafts only", () => {
  const state = createAppStore().getState();
  const gitStatus = { git_available: true, git_version: "2.47" };
  const project = { id: "project", name: "Local", root_path: "/project", is_git_repo: true, created_at: 0, last_opened_at: 0 };
  expect(canChooseWorkspace({ ...state, gitStatus })).toBe(true);
  expect(canChooseWorkspace({ ...state, gitStatus: { ...gitStatus, git_available: false } })).toBe(false);
  const local = { ...state, projects: [project], activeProjectId: project.id };
  expect(canChooseWorkspace(local)).toBe(true);
  expect(canChooseWorkspace({ ...local, projects: [{ ...project, kind: "ssh" }] })).toBe(false);
  expect(canChooseWorkspace({ ...local, projects: [{ ...project, is_git_repo: false }] })).toBe(false);
});
