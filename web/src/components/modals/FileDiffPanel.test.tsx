import { render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { useAppStore } from "../../store/useAppStore";
import { FileDiffPanel } from "./FileDiffPanel";

const loaded = vi.hoisted(() => vi.fn());
vi.mock("./preview/MonacoDiffPreview", () => {
  loaded();
  return { default: () => <div>Editor mounted</div> };
});

it("loads editor code while the selected text revision is pending without mounting it", async () => {
  const file = { path: "notes.txt", status: "M", old_path: null, additions: 1, deletions: 0, binary: false };
  const previous = useAppStore.getState().sessionDiffStatus;
  useAppStore.setState({ sessionDiffStatus: "loading" });
  const panel = (binary: boolean) => <FileDiffPanel sessionId="diff-test"
    files={[{ ...file, binary }]} actions={null} notice={null} />;
  const view = render(panel(true));
  try {
    expect(loaded).not.toHaveBeenCalled();
    view.rerender(panel(false));
    await waitFor(() => expect(loaded).toHaveBeenCalledOnce());
    expect(screen.queryByText("Editor mounted")).toBeNull();
    expect(screen.getByText("Loading changes…")).toBeTruthy();
  } finally {
    view.unmount();
    useAppStore.setState({ sessionDiffStatus: previous });
  }
});
