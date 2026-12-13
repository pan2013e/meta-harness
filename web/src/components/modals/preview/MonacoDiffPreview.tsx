import { useEffect, useRef } from "react";
import { editor } from "monaco-editor/editor/editor.api.js";
import "monaco-editor/editor/browser/widget/diffEditor/diffEditor.contribution.js";
import "monaco-editor/features/codicon/register.js";
import { fileLanguage } from "./monacoLanguages";
import { useEffectiveTheme } from "../../common/useEffectiveTheme";
import { useAppStore } from "../../../store/useAppStore";
import { monacoFontOptions } from "../../common/codeFont";

export default function MonacoDiffPreview({ original, modified, filename, sideBySide, ignoreWhitespace, direction }: {
  original: string; modified: string; filename: string; sideBySide: boolean; ignoreWhitespace: boolean;
  direction: { value: "next" | "previous" } | null;
}) {
  const language = fileLanguage(filename);
  const host = useRef<HTMLDivElement>(null);
  const diff = useRef<editor.IStandaloneDiffEditor>(null);
  const theme = useEffectiveTheme();
  const editorFontSize = useAppStore((s) => s.editorFontSize);
  const codeLigatures = useAppStore((s) => s.codeLigatures);
  const fontRef = useRef(monacoFontOptions(editorFontSize, codeLigatures));
  fontRef.current = monacoFontOptions(editorFontSize, codeLigatures);
  useEffect(() => {
    if (!host.current) return;
    const instance = editor.createDiffEditor(host.current, {
      automaticLayout: true, readOnly: true, originalEditable: false,
      minimap: { enabled: false }, scrollBeyondLastLine: false,
      ...fontRef.current,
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
    diff.current?.updateOptions(monacoFontOptions(editorFontSize, codeLigatures));
  }, [editorFontSize, codeLigatures]);
  useEffect(() => { if (direction) diff.current?.goToDiff(direction.value); }, [direction]);
  useEffect(() => { editor.setTheme(theme === "daylight" ? "vs" : "vs-dark"); }, [theme]);
  return <div ref={host} className="min-h-0 min-w-0 flex-1" />;
}
