// @vitest-environment jsdom

import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { api } from "../../../api/client";
import { FilePreview } from "../FilePreviewModal";
import { afterEach, expect, it, vi } from "vitest";
import { useAppStore } from "../../../store/useAppStore";
import CodePreview from "./CodePreview";

const monaco = vi.hoisted(() => {
  const models = new Set<unknown>();
  const selections = vi.fn();
  return {
    selections,
    createModel: vi.fn((initial: string, _language: string, uri?: unknown) => {
      const identity = uri ?? Symbol();
      if (models.has(identity)) throw new Error("Editor model already exists");
      models.add(identity);
      let value = initial;
      let changed = () => {};
      return {
        getValue: () => value,
        edit: (next: string) => { value = next; changed(); },
        validatePosition: (position: { lineNumber: number; column: number }) => position,
        getLineMaxColumn: () => 8,
        onDidChangeContent: (listener: () => void) => {
          changed = listener;
          return { dispose() { changed = () => {}; } };
        },
        dispose: () => models.delete(identity),
      };
    }),
    create: vi.fn((_parent, options) => ({
      getModel: () => options.model,
      dispose() {},
      updateOptions() {},
      setSelection: selections,
      revealRangeInCenter() {},
    })),
    setTheme: vi.fn(),
  };
});

vi.mock("monaco-editor/editor/editor.api.js", () => ({
  editor: monaco,
  Range: class {
    constructor(readonly startLineNumber: number, readonly startColumn: number,
      readonly endLineNumber: number, readonly endColumn: number) {}
  },
}));
vi.mock("monaco-editor/basic-languages/monaco.contribution.js", () => ({}));
vi.mock("monaco-editor/editor/editor.worker.js?worker", () => ({ default: class {} }));

afterEach(() => {
  cleanup();
  useAppStore.setState({ theme: "obsidian", activeSession: null });
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

it("gives files with the same basename separate models and preserves line references", () => {
  render(<>
    <CodePreview filename="index.ts" value="first" language="typescript" location={{ startLine: 2, column: 5 }} />
    <CodePreview filename="index.ts" value="second" language="typescript" location={{ startLine: 3, endLine: 4 }} />
  </>);
  expect(monaco.createModel.mock.calls).toEqual([
    ["first", "typescript"], ["second", "typescript"],
  ]);
  expect(monaco.selections.mock.calls[0][0]).toMatchObject({
    startLineNumber: 2, startColumn: 5, endLineNumber: 2, endColumn: 5,
  });
  expect(monaco.selections.mock.calls[1][0]).toMatchObject({
    startLineNumber: 3, startColumn: 1, endLineNumber: 4, endColumn: 8,
  });
});

it("updates an open preview when the system theme changes", () => {
  const preference = Object.assign(new EventTarget(), { matches: false });
  vi.stubGlobal("matchMedia", () => preference);
  useAppStore.setState({ theme: "system" });
  render(<CodePreview filename="index.ts" value="example" language="typescript" />);
  expect(monaco.setTheme).toHaveBeenLastCalledWith("vs");
  act(() => {
    preference.matches = true;
    preference.dispatchEvent(new Event("change"));
  });
  expect(monaco.setTheme).toHaveBeenLastCalledWith("vs-dark");
});


it("keeps Monaco and newer typing intact when a save resolves", async () => {
  const sessionId = "editor-chat";
  useAppStore.setState({ activeSession: {
    id: sessionId, title: "Editor", project_id: null, isolation_mode: "shared_cwd",
    base_branch: null, base_commit_sha: null, integration_branch: null, integration_wt_path: null,
    orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
    permission_policy: "require_approval", working_summary: "", created_at: 0, updated_at: 0,
  } });
  const preview = new Response("original", { headers: { "Content-Type": "text/plain" } });
  const blob = Object.assign(new Blob(["original"]), {
    arrayBuffer: async () => new TextEncoder().encode("original").buffer,
  });
  vi.spyOn(preview, "blob").mockResolvedValue(blob);
  vi.stubGlobal("fetch", vi.fn(async () => preview));
  vi.spyOn(api, "editableFile").mockResolvedValue({ content: "original", etag: "v1", writable: true });
  let resolveSave!: (result: { etag: string }) => void;
  const save = vi.spyOn(api, "saveWorkspaceFile").mockImplementationOnce(() => new Promise((resolve) => { resolveSave = resolve; }))
    .mockResolvedValue({ etag: "v3" });
  render(<FilePreview sessionId={sessionId} path="notes.txt" />);
  const edit = await screen.findByRole("button", { name: "Edit file" });
  await waitFor(() => expect(monaco.createModel.mock.results).toHaveLength(1));
  fireEvent.click(edit);
  await screen.findByRole("button", { name: "Save" });
  await waitFor(() => expect(monaco.createModel.mock.results).toHaveLength(2));
  const model = monaco.createModel.mock.results[1].value;
  act(() => model.edit("first draft"));
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(save).toHaveBeenLastCalledWith(sessionId, "notes.txt", "first draft", "v1");
  act(() => model.edit("newer draft"));
  await act(async () => resolveSave({ etag: "v2" }));
  expect(monaco.createModel.mock.results).toHaveLength(2);
  expect(model.getValue()).toBe("newer draft");
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(save).toHaveBeenLastCalledWith(sessionId, "notes.txt", "newer draft", "v2");
});
