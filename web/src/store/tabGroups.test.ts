import { afterEach, expect, it, vi } from "vitest";
import { api } from "../api/client";
import { testSession } from "../appTestFixtures";
import { createAppStore } from "./useAppStore";
import { groupTabs } from "./tabGroups";

afterEach(() => vi.restoreAllMocks());

function setup() {
  const store = createAppStore();
  vi.spyOn(api, "getSession").mockImplementation(async id => ({
    session: { ...testSession, id, title: id, project_id: "project" },
    members: [], messages: [], statuses: {}, permission_rules: [], pending_permissions: [],
  }));
  vi.spyOn(api, "listTrajectories").mockResolvedValue({ trajectories: [] });
  store.setState({ activeProjectId: "project", refreshSessionContext: vi.fn(), refreshSessionDiff: vi.fn() });
  return store;
}

it("restores the last child and split per chat while explicit references open the root", async () => {
  const store = setup();
  const actions = store.getState();
  await actions.openSessionTab("a");
  actions.openShellTab();
  actions.setWorkspaceSplit("shell:a");
  actions.openFileTab("a", "README.md");
  actions.setFileDirty("a", "README.md", true);
  await actions.openSessionTab("b");
  expect(store.getState().splitWorkspaceTabId).toBeNull();
  actions.openFileTab("b", "README.md");
  actions.openPortPreviewTab("b", 9000, "/");
  expect(groupTabs(store.getState()).map(t => t.id)).toEqual(["session:b", "file:b:README.md", "port:b:9000:/"]);
  await actions.openSessionTab("a");
  expect(store.getState().activeTabId).toBe("file:a:README.md");
  expect(groupTabs(store.getState()).at(-1)).toMatchObject({ dirty: true });
  await actions.openSessionTab("a");
  expect(store.getState()).toMatchObject({ activeTabId: "session:a", splitWorkspaceTabId: "shell:a" });
  await actions.openReferencedChat("project", "b");
  expect(store.getState()).toMatchObject({ activeTabId: "session:b", splitWorkspaceTabId: null });
  await actions.activateTab("port:b:9000:/");
  actions.closeTab("port:b:9000:/");
  expect(store.getState().activeTabId).toBe("file:b:README.md");
  actions.closeTab("file:b:README.md");
  expect(store.getState().activeTabId).toBe("session:b");
  expect(store.getState().workspaceTabs.some(t => t.id === "shell:a")).toBe(true);
});

it("syncs a curated side title while its parent group is hidden", async () => {
  const store = setup();
  const actions = store.getState();
  await actions.openSessionTab("a");
  actions.openSideChatTab("a", "side", "Side chat with @codex");
  await actions.openSessionTab("b");
  actions.handleWsEvent({ type: "session.updated", session: {
    ...testSession, project_id: "project", id: "side", side_chat_parent_id: "a", title: "Audit the build",
    orchestrator_member: "codex", updated_at: 50,
  } });
  expect(groupTabs(store.getState()).map(tab => tab.id)).toEqual(["session:b"]);
  await actions.openSessionTab("a");
  expect(store.getState().activeTabId).toBe("side:side");
  expect(groupTabs(store.getState()).at(-1)?.title).toBe("Audit the build");
  actions.closeTab("side:side");
  expect(store.getState().activeTabId).toBe("session:a");
});
