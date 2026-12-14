import { applyMonacoTheme } from "./monacoTheme";
import { useEffect, useRef } from "react";
import { editor } from "monaco-editor/editor/editor.api.js";
import "monaco-editor/editor/browser/widget/diffEditor/diffEditor.contribution.js";
import "monaco-editor/features/codicon/register.js";
import { fileLanguage } from "./monacoLanguages";
import { useEffectiveTheme } from "../../common/useEffectiveTheme";
import { useAppStore } from "../../../store/useAppStore";
import { monacoFontOptions, watchMonacoGutter } from "../../common/codeFont";
import { modelText } from "./modelText";

export default function MonacoDiffPreview({ original, modified, filename, sideBySide, ignoreWhitespace, direction, onChange }: {
  original: string; modified: string; filename: string; sideBySide: boolean; ignoreWhitespace: boolean;
  onChange?: (text: string) => void;
  direction: { value: "next" | "previous" } | null;
}) {
  const language = fileLanguage(filename);
  const host = useRef<HTMLDivElement>(null);
  const diff = useRef<editor.IStandaloneDiffEditor>(null);
  const latest = useRef({ original, modified });
  latest.current = { original, modified };
  // The text last exchanged with the parent. See CodePreview.
  const shared = useRef({ original, modified });
  const change = useRef(onChange);
  change.current = onChange;
  const applying = useRef(false);
  const theme = useEffectiveTheme();
  const editorFontSize = useAppStore((s) => s.editorFontSize);
  const codeLigatures = useAppStore((s) => s.codeLigatures);
  const fontRef = useRef(monacoFontOptions(editorFontSize, codeLigatures));
  fontRef.current = monacoFontOptions(editorFontSize, codeLigatures);
  useEffect(() => {
    if (!host.current) return;
    const instance = editor.createDiffEditor(host.current, {
      automaticLayout: true, readOnly: !change.current, originalEditable: false,
      modifiedAriaLabel: `Modified ${filename}`, originalAriaLabel: `Original ${filename}`,
      minimap: { enabled: false }, scrollBeyondLastLine: false,
      diffWordWrap: "on", lineNumbersMinChars: 3, renderOverviewRuler: false,
      ...fontRef.current,
    });
    shared.current = { ...latest.current };
    const model = { original: editor.createModel(latest.current.original, language), modified: editor.createModel(latest.current.modified, language) };
    instance.setModel(model);
    const unwatch = watchMonacoGutter(options => instance.updateOptions(options));
    const subscription = model.modified.onDidChangeContent(() => {
      if (applying.current) return;
      shared.current.modified = modelText(model.modified);
      change.current?.(shared.current.modified);
    });
    diff.current = instance;
    return () => {
      diff.current = null;
      unwatch();
      subscription.dispose(); instance.dispose(); model.original.dispose(); model.modified.dispose();
    };
  }, [filename, language]);
  useEffect(() => {
    const models = diff.current?.getModel();
    if (!models) return;
    applying.current = true;
    try {
      if (shared.current.original !== original) models.original.setValue(original);
      if (shared.current.modified !== modified) models.modified.setValue(modified);
    } finally { applying.current = false; }
    shared.current = { original, modified };
  }, [original, modified]);
  const locked = !onChange;
  useEffect(() => {
    diff.current?.updateOptions({ readOnly: locked, originalEditable: false });
  }, [locked]);
  useEffect(() => {
    diff.current?.updateOptions({ renderSideBySide: sideBySide, ignoreTrimWhitespace: ignoreWhitespace });
  }, [filename, language, sideBySide, ignoreWhitespace]);
  useEffect(() => {
    diff.current?.updateOptions(monacoFontOptions(editorFontSize, codeLigatures));
  }, [editorFontSize, codeLigatures]);
  useEffect(() => { if (direction) diff.current?.goToDiff(direction.value); }, [direction]);
  useEffect(() => { applyMonacoTheme(theme); }, [theme]);
  return <div ref={host} className="min-h-0 min-w-0 flex-1" />;
}
