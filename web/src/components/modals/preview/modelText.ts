import type { editor } from "monaco-editor/editor/editor.api.js";

/** Read the document as it should be saved. Monaco drops a UTF-8 BOM by default. */
export function modelText(model: editor.ITextModel) {
  return model.getValue(undefined, true);
}
