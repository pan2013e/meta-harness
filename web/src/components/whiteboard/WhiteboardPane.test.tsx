import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { ChatMessage, WhiteboardDetail } from "../../types/api";
import { MessageRow } from "../chat/MessageRow";
import { switchToolLabel } from "../drawer/trajectory";
import { WhiteboardPane } from "./WhiteboardPane";
import { HistoryPopover } from "./HistoryPopover";

function makeBoard(overrides?: Partial<WhiteboardDetail>): WhiteboardDetail {
  return {
    id: "wb_1",
    project_id: "proj_1",
    session_id: null,
    title: "Auth Design",
    description: "",
    is_default: true,
    revision: 2,
    node_count: 3,
    group_count: 0,
    edge_count: 1,
    archived_at: null,
    created_by: "user",
    updated_by: "codex",
    created_at: 1000,
    updated_at: 2000,
    document: {
      nodes: [
        {
          id: "n_note",
          kind: "note",
          title: "Token Policy",
          body: "Rotate keys weekly",
          status: "agreed",
          color: "brand",
          group_id: null,
          checklist: [],
          code_ref: null,
          annotations: [],
          x: 64,
          y: 64,
          w: 280,
          h: 170,
          author_kind: "user",
          author_id: "user",
          locked: true,
          created_at: 1000,
          updated_at: 1000,
        },
        {
          id: "n_check",
          kind: "checklist",
          title: "Rollout Steps",
          body: "",
          status: "draft",
          color: null,
          group_id: null,
          checklist: [
            { id: "ci_1", text: "Add verifier", done: false, assignee: "codex" },
            { id: "ci_2", text: "Write tests", done: true, assignee: null },
          ],
          code_ref: null,
          annotations: [],
          x: 380,
          y: 64,
          w: 280,
          h: 210,
          author_kind: "agent",
          author_id: "codex",
          locked: false,
          created_at: 1500,
          updated_at: 1500,
        },
        {
          id: "n_ref",
          kind: "code_ref",
          title: "JWT Module",
          body: "Entrypoint",
          status: null,
          color: null,
          group_id: null,
          checklist: [],
          code_ref: { path: "src/auth.rs", start_line: 10, end_line: 40, symbol: "verify" },
          annotations: [],
          x: 64,
          y: 280,
          w: 300,
          h: 150,
          author_kind: "agent",
          author_id: "codex",
          locked: false,
          created_at: 1600,
          updated_at: 1600,
        },
      ],
      edges: [
        {
          id: "e_1",
          from_node_id: "n_note",
          to_node_id: "n_ref",
          label: "specifies",
          direction: "directed",
          author_kind: "agent",
          author_id: "codex",
          created_at: 1700,
          updated_at: 1700,
        },
      ],
    },
    ...overrides,
  };
}

describe("WhiteboardPane and integrations", () => {
  beforeEach(() => {
    const board = makeBoard();
    useAppStore.setState({
      activeProjectId: "proj_1",
      activeSession: {
        id: "s_1",
        project_id: "proj_1",
        title: "Auth work",
        base_branch: "main",
        base_commit_sha: "abc",
        integration_branch: "mh/s_1/integration",
        integration_wt_path: "/tmp/wt",
        isolation_mode: "worktree_per_member",
        orchestrator_member: "codex",
        confirm_before_dispatch: false,
        max_hops: 6,
        permission_policy: "require_approval",
        working_summary: "",
        active_whiteboard_id: "wb_1",
        created_at: 1000,
        updated_at: 1000,
      },
      members: [],
      whiteboards: [board],
      activeWhiteboard: board,
      whiteboardRevisions: [],
      whiteboardLoading: false,
      whiteboardIncludeArchived: false,
      whiteboardSplitOpen: false,
      whiteboardHighlightedNodeIds: [],
      whiteboardFocusRequest: null,
      composerInsertRequest: null,
      activeTabId: null,
      workspaceTabs: [],
    });
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("opens the selected board in its own workspace tab", async () => {
    const state = useAppStore.getState();
    const other = makeBoard({ id: "wb_2", title: "Rollout Design" });
    useAppStore.setState({ whiteboards: [...state.whiteboards, other] });
    await state.openWhiteboardTab("wb_1");
    const getBoard = vi.spyOn(api, "getWhiteboard").mockResolvedValue({ whiteboard: other });

    render(<WhiteboardPane boardId="wb_1" />);
    fireEvent.click(screen.getByRole("button", { name: /^Auth Design/ }));
    fireEvent.click(screen.getByRole("button", { name: /^Rollout Design/ }));

    await waitFor(() => expect(useAppStore.getState().activeTabId).toBe("whiteboard:wb_2"));
    expect(useAppStore.getState().activeWhiteboard?.id).toBe(other.id);
    expect(getBoard).toHaveBeenCalledExactlyOnceWith(other.id);
  });

  it("keeps a newer live revision when a pending board read returns", async () => {
    const state = useAppStore.getState();
    let finishRead!: (value: { whiteboard: WhiteboardDetail }) => void;
    const pending = new Promise<{ whiteboard: WhiteboardDetail }>((resolve) => { finishRead = resolve; });
    vi.spyOn(api, "getWhiteboard").mockReturnValue(pending);
    const selection = state.selectWhiteboard("wb_1");
    const latest = makeBoard({ revision: 3 });
    state.handleWsEvent({
      type: "whiteboard.updated",
      project_id: "proj_1",
      session_id: null,
      board: latest,
      actor_kind: "user",
      actor_id: "user",
      changed_node_ids: [],
      summary: "updated card",
    });
    finishRead({ whiteboard: makeBoard() });
    await selection;

    expect(useAppStore.getState().activeWhiteboard).toEqual(latest);
  });

  it("renders cards, toggles checklist items, adds cards, discusses in chat, and promotes facts", async () => {
    const updatedBoard = makeBoard({ revision: 3 });
    const mutateSpy = vi.spyOn(api, "mutateWhiteboard").mockResolvedValue({
      whiteboard: updatedBoard,
      revision_entry: {
        id: 1,
        board_id: "wb_1",
        revision: 3,
        actor_kind: "user",
        actor_id: "user",
        summary: "~1 card",
        changed_node_ids: ["n_check"],
        created_at: 3000,
      },
      added_node_ids: [],
      added_edge_ids: [],
    });
    const promoteSpy = vi.spyOn(api, "promoteWhiteboardNodeToFact").mockResolvedValue({
      fact: {
        id: "fact_1",
        project_id: "proj_1",
        category: "architecture",
        summary: "Token Policy: Rotate keys weekly",
        author_id: "user",
        created_at: 3000,
        updated_at: 3000,
      },
    });

    render(<WhiteboardPane mode="tab" />);

    expect(screen.getByText("Token Policy")).toBeTruthy();
    expect(screen.getByText("Rollout Steps")).toBeTruthy();
    expect(screen.getByText("src/auth.rs:10-40")).toBeTruthy();

    // Toggle first checklist checkbox
    const checkboxes = screen.getAllByRole("checkbox");
    fireEvent.click(checkboxes[0]);
    await waitFor(() => expect(mutateSpy).toHaveBeenCalledTimes(1));
    expect(mutateSpy.mock.calls[0][1][0]).toMatchObject({
      op: "update_node",
      id: "n_check",
    });

    // Add Note via creation dock
    fireEvent.click(screen.getByTitle("Add Markdown Note"));
    await waitFor(() => expect(mutateSpy).toHaveBeenCalledTimes(2));
    expect(mutateSpy.mock.calls[1][1][0]).toMatchObject({
      op: "add_node",
      kind: "note",
      locked: true,
    });

    // Quoting adds a linked pill to the current composer draft.
    const discussButtons = screen.getAllByTitle("Quote card in chat");
    fireEvent.click(discussButtons[0]);
    expect(useAppStore.getState().composerDrafts.s_1?.quotes[0]).toMatchObject({
      text: "Token Policy", href: "#sketchboard/wb_1/n_note",
    });

    // Promote to Project Memory fact
    const promoteButtons = screen.getAllByTitle("Promote to Project Memory fact");
    fireEvent.click(promoteButtons[0]);
    await waitFor(() => expect(promoteSpy).toHaveBeenCalledWith("wb_1", "n_note", {}));
  });

  it("opens whiteboard and focuses changed cards when clicking a whiteboard activity pill", async () => {
    const openSpy = vi.spyOn(useAppStore.getState(), "openWhiteboard").mockResolvedValue();
    const pillMessage: ChatMessage = {
      seq: 10,
      id: "m_pill",
      session_id: "s_1",
      chain_id: "c_1",
      parent_msg_id: null,
      sender_kind: "system",
      sender_id: "codex",
      recipients: [],
      kind: "activity_pill",
      content: '@codex updated whiteboard "Auth Design" (+1 card)',
      turn_id: "t_1",
      metadata: {
        kind: "whiteboard_update",
        board_id: "wb_1",
        changed_node_ids: ["n_check"],
      },
      created_at: 2000,
    };

    render(<MessageRow message={pillMessage} consultReplies={[]} />);
    const btn = screen.getByRole("button", { name: /updated Sketchboard/i });
    fireEvent.click(btn);

    expect(openSpy).toHaveBeenCalledWith({
      boardId: "wb_1",
      focusNodeIds: ["n_check"],
    });
  });

  it("renders plain-language trajectory labels for whiteboard MCP calls", () => {
    expect(switchToolLabel({ name: "meta-harness-switch/whiteboard_mutate", status: "completed" }, "Codex")).toBe(
      "Codex updated the Sketchboard"
    );
    expect(switchToolLabel({ name: "mcp__meta-harness-switch__whiteboard_read", status: "completed" }, "Claude")).toBe(
      "Claude read the Sketchboard"
    );
    expect(switchToolLabel({ name: "mcp.meta-harness-switch.whiteboard_create_board", status: "in_progress" })).toBe(
      "Create a Sketchboard"
    );
  });

  it("normalizes wheel deltas and keeps one event from jumping across the zoom range", () => {
    render(<WhiteboardPane mode="tab" />);
    const canvas = screen.getByRole("region", { name: "Auth Design canvas" });
    const indicator = screen.getByTitle("Reset zoom to 100%");
    fireEvent.wheel(canvas, { deltaY: 1, clientX: 40, clientY: 50 });
    expect(indicator.textContent).toBe("100%");
    fireEvent.wheel(canvas, { deltaY: 8000, clientX: 40, clientY: 50 });
    expect(Number.parseInt(indicator.textContent ?? "", 10)).toBeGreaterThan(85);
    expect(Number.parseInt(indicator.textContent ?? "", 10)).toBeLessThan(100);
  });

  it("shows named history actions and ignores transient duplicate revisions", () => {
    const entry = {
      id: 2, board_id: "wb_1", revision: 2, actor_kind: "user" as const, actor_id: "user",
      summary: "Moved “Token Policy”", changed_node_ids: ["n_note"], created_at: 2000,
    };
    render(<HistoryPopover revisions={[{ ...entry, id: 0, summary: "no changes" }, entry, entry]}
      currentRevision={2} onRestore={vi.fn()} onClose={vi.fn()} />);
    expect(screen.getAllByText("Moved “Token Policy”")).toHaveLength(1);
    expect(screen.getAllByText("Current")).toHaveLength(1);
    expect(screen.queryByText("no changes")).toBeNull();
  });
});
