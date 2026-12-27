// @vitest-environment jsdom

import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { api, ApiError } from "../../../api/client";
import { FilePreview } from "../FilePreviewModal";
import { afterEach, expect, it, vi } from "vitest";
import { useAppStore } from "../../../store/useAppStore";
import CodePreview from "./CodePreview";
import "../../common/MarkdownBlock";

const monaco = vi.hoisted(() => {
  const models = new Set<unknown>();
  const selections = vi.fn();
  return {
    selections,
    createModel: vi.fn((initial: string, _language: string, uri?: unknown) => {
      const identity = uri ?? Symbol();
      if (models.has(identity)) throw new Error("Editor model already exists");
      models.add(identity);
      // Monaco normalizes mixed line endings when it creates a model.
      const normalize = (text: string) => text.replace(/\r\n/g, "\n");
      let value = normalize(initial);
      let changed = () => {};
      return {
        getValue: () => value,
        setValue: (next: string) => { value = normalize(next); changed(); },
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
    defineTheme: vi.fn(),
    setTheme: vi.fn(),
  };
});

vi.mock("monaco-editor/editor/editor.api.js", () => ({
  editor: monaco,
  languages: { register: vi.fn(), setMonarchTokensProvider: vi.fn(), getLanguages: () => [
    { id: "markdown", extensions: [".md"] },
    { id: "typescript", extensions: [".ts", ".tsx"] },
    { id: "html", extensions: [".html"] },
    { id: "lua", extensions: [".lua"] },
  ] },
  Range: class {
    constructor(readonly startLineNumber: number, readonly startColumn: number,
      readonly endLineNumber: number, readonly endColumn: number) {}
  },
}));
vi.mock("monaco-editor/basic-languages/monaco.contribution.js", () => ({}));
vi.mock("monaco-editor/editor/editor.worker.js?worker", () => ({ default: class {} }));

afterEach(() => {
  cleanup();
  window.localStorage.removeItem("mh_editor_auto_save");
  useAppStore.setState({ theme: "obsidian", activeSession: null, editorAutoSave: false });
  vi.useRealTimers();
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

it("keeps a single model when receiving editor changes and external reloads", () => {
  const view = render(<CodePreview filename="notes.txt" value="first" />);
  const model = monaco.createModel.mock.results[0].value;
  act(() => model.edit("second"));
  view.rerender(<CodePreview filename="notes.txt" value="second" />);
  view.rerender(<CodePreview filename="notes.txt" value="external" />);
  expect(model.getValue()).toBe("external");
  expect(monaco.create).toHaveBeenCalledTimes(1);
  expect(monaco.createModel).toHaveBeenCalledTimes(1);
});

it("reports edits without treating Monaco's line-ending changes as one", () => {
  const onChange = vi.fn();
  const view = render(<CodePreview filename="mixed.txt" value={"a\r\nb\n"} onChange={onChange} />);
  view.rerender(<CodePreview filename="mixed.txt" value={"c\r\nd\n"} onChange={onChange} />);
  expect(onChange).not.toHaveBeenCalled();
  act(() => monaco.createModel.mock.results[0].value.edit("typed"));
  expect(onChange.mock.calls).toEqual([["typed"]]);
});

it("updates an open preview when the system theme changes", () => {
  const preference = Object.assign(new EventTarget(), { matches: false });
  vi.stubGlobal("matchMedia", () => preference);
  useAppStore.setState({ theme: "system" });
  render(<CodePreview filename="index.ts" value="example" language="typescript" />);
  expect(monaco.setTheme).toHaveBeenLastCalledWith("mh-daylight");
  act(() => {
    preference.matches = true;
    preference.dispatchEvent(new Event("change"));
  });
  expect(monaco.setTheme).toHaveBeenLastCalledWith("mh-obsidian");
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
  await screen.findByRole("button", { name: "Save" });
  await waitFor(() => expect(monaco.createModel.mock.results).toHaveLength(1));
  const model = monaco.createModel.mock.results[0].value;
  act(() => model.edit("first draft"));
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(save).toHaveBeenLastCalledWith(sessionId, "notes.txt", "first draft", "v1");
  act(() => model.edit("newer draft"));
  await act(async () => resolveSave({ etag: "v2" }));
  expect(monaco.createModel.mock.results).toHaveLength(1);
  expect(model.getValue()).toBe("newer draft");
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(save).toHaveBeenLastCalledWith(sessionId, "notes.txt", "newer draft", "v2");
});

it("auto-saves edited files after a pause when enabled and pauses on ETag conflicts", async () => {
  const sessionId = "editor-autosave";
  useAppStore.setState({
    editorAutoSave: true,
    activeSession: {
      id: sessionId, title: "Auto Editor", project_id: null, isolation_mode: "shared_cwd",
      base_branch: null, base_commit_sha: null, integration_branch: null, integration_wt_path: null,
      orchestrator_member: null, confirm_before_dispatch: false, max_hops: 6,
      permission_policy: "require_approval", working_summary: "", created_at: 0, updated_at: 0,
    },
  });
  const preview = new Response("original", { headers: { "Content-Type": "text/plain" } });
  const blob = Object.assign(new Blob(["original"]), {
    arrayBuffer: async () => new TextEncoder().encode("original").buffer,
  });
  vi.spyOn(preview, "blob").mockResolvedValue(blob);
  vi.stubGlobal("fetch", vi.fn(async () => preview));
  vi.spyOn(api, "editableFile").mockResolvedValue({ content: "original", etag: "v1", writable: true });
  const save = vi.spyOn(api, "saveWorkspaceFile")
    .mockResolvedValueOnce({ etag: "v2" })
    .mockRejectedValueOnce(new ApiError("File changed on disk", 409, 0, "v-disk"));

  render(<FilePreview sessionId={sessionId} path="notes.txt" />);
  await screen.findByRole("button", { name: "Save" });
  await waitFor(() => expect(monaco.createModel.mock.results).toHaveLength(1));

  vi.useFakeTimers();
  const model = monaco.createModel.mock.results[0].value;
  act(() => model.edit("auto-saved draft"));
  expect(save).not.toHaveBeenCalled();

  await act(async () => {
    await vi.advanceTimersByTimeAsync(1200);
  });
  expect(save).toHaveBeenCalledTimes(1);
  expect(save).toHaveBeenLastCalledWith(sessionId, "notes.txt", "auto-saved draft", "v1");
  expect(screen.getByText("Auto-saved")).toBeTruthy();

  act(() => model.edit("conflicting edit"));
  await act(async () => {
    await vi.advanceTimersByTimeAsync(1200);
  });
  expect(save).toHaveBeenCalledTimes(2);
  expect(screen.getByRole("button", { name: "Overwrite" })).toBeTruthy();

  // Subsequent edits pause auto-save until the conflict is explicitly resolved
  act(() => model.edit("further edit"));
  await act(async () => {
    await vi.advanceTimersByTimeAsync(1500);
  });
  expect(save).toHaveBeenCalledTimes(2);
});

it("renders Markdown and lets HTML previews switch to source", async () => {
  const page = "# Project guide";
  const html = "<h1>Home</h1>";
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    const isHtml = url.includes(".html");
    const text = isHtml ? html : page;
    const type = isHtml ? "text/html" : "text/markdown";
    const response = new Response(init?.method === "HEAD" ? null : text, {
      headers: { "content-type": type, "x-meta-harness-preview": "fixture-grant" },
    });
    vi.spyOn(response, "blob").mockResolvedValue(Object.assign(new Blob([text]), {
      arrayBuffer: async () => new TextEncoder().encode(text).buffer,
    }));
    return response;
  }));
  const view = render(<FilePreview projectId="demo" path="README.md" />);
  expect(await screen.findByRole("heading", { name: "Project guide" }, { timeout: 5000 })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "View source" }));
  await waitFor(() => expect(monaco.createModel).toHaveBeenLastCalledWith(page, "markdown"));
  view.unmount();
  render(<FilePreview sessionId="demo" path="index.html" />);
  expect((await screen.findByTitle("index.html webpage")).getAttribute("sandbox")).toBe("allow-scripts");
  fireEvent.click(screen.getByRole("button", { name: "View source" }));
  await waitFor(() => expect(monaco.createModel).toHaveBeenLastCalledWith(html, "html"));
}, 15_000);

it("selects Monaco grammars for supported extensions and configuration filenames", () => {
  render(<>
    <CodePreview filename="a.lua" value="local x = 1" />
    <CodePreview filename="Dockerfile.dev" value="FROM scratch" />
    <CodePreview filename="settings.jsonc" value="{}" />
  </>);
  expect(monaco.createModel.mock.calls).toEqual([
    ["local x = 1", "lua"], ["FROM scratch", "dockerfile"], ["{}", "json"],
  ]);
});
