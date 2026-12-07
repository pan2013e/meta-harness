import { useEffect, useRef } from "react";
import { editor } from "monaco-editor/editor/editor.api.js";
import "monaco-editor/basic-languages/monaco.contribution.js";
import "monaco-editor/editor/browser/widget/diffEditor/diffEditor.contribution.js";
import "monaco-editor/features/codicon/register.js";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";
import { useEffectiveTheme } from "../../common/useEffectiveTheme";
import { useAppStore } from "../../../store/useAppStore";

globalThis.MonacoEnvironment ??= { getWorker: () => new EditorWorker() };

export default function MonacoDiffPreview({ original, modified, language, sideBySide, ignoreWhitespace, direction }: {
  original: string; modified: string; language: string; sideBySide: boolean; ignoreWhitespace: boolean;
  direction: { value: "next" | "previous" } | null;
}) {
  const host = useRef<HTMLDivElement>(null);
  const diff = useRef<editor.IStandaloneDiffEditor>(null);
  const theme = useEffectiveTheme();
  const editorFontSize = useAppStore((s) => s.editorFontSize);
  const fontSizeRef = useRef(editorFontSize);
  fontSizeRef.current = editorFontSize;
  useEffect(() => {
    if (!host.current) return;
    const instance = editor.createDiffEditor(host.current, {
      automaticLayout: true, readOnly: true, originalEditable: false,
      minimap: { enabled: false }, scrollBeyondLastLine: false,
      fontSize: fontSizeRef.current,
    });
    const model = { original: editor.createModel(original, language), modified: editor.createModel(modified, language) };
    instance.setModel(model);
    diff.current = instance;
    return () => { diff.current = null; instance.dispose(); model.original.dispose(); model.modified.dispose(); };
  }, [original, modified, language]);
  useEffect(() => {
    diff.current?.updateOptions({ renderSideBySide: sideBySide, ignoreTrimWhitespace: ignoreWhitespace });
  }, [original, modified, language, sideBySide, ignoreWhitespace]);
  useEffect(() => {
    diff.current?.updateOptions({ fontSize: editorFontSize });
  }, [editorFontSize]);
  useEffect(() => { if (direction) diff.current?.goToDiff(direction.value); }, [direction]);
  useEffect(() => { editor.setTheme(theme === "daylight" ? "vs" : "vs-dark"); }, [theme]);
  return <div ref={host} className="min-h-0 min-w-0 flex-1" />;
}
