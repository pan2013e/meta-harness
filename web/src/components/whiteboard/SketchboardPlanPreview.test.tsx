import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import { useAppStore } from "../../store/useAppStore";
import type { SketchboardPlanRun, WhiteboardDetail } from "../../types/api";
import { SketchboardPlanPreview } from "./SketchboardPlanPreview";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

it("renders plan completion from the session WebSocket update", async () => {
  vi.spyOn(api, "sketchboardPlan").mockResolvedValue(null);
  const board = { id: "board", revision: 2, document: { nodes: [], edges: [] } } as unknown as WhiteboardDetail;
  const run: SketchboardPlanRun = { id: "plan", board_id: "board", session_id: "plan-session", group_id: null,
    status: "completed", budget: 1, tasks: [] };
  render(<SketchboardPlanPreview sessionId="plan-session" board={board} members={[]} openRequest={0}
    onPreviewCards={vi.fn()} onPlanChange={vi.fn()} selectedCard={null} />);
  await act(async () => {});
  act(() => useAppStore.getState().handleWsEvent({ type: "sketchboard.plan_updated", session_id: "plan-session", run }));
  expect(await screen.findByText("Plan completed")).toBeTruthy();
});
