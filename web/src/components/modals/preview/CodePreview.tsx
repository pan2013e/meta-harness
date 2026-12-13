import { useEffect, useRef } from "react";
import { editor, Range } from "monaco-editor/editor/editor.api.js";
import { fileLanguage } from "./monacoLanguages";
import type { FileLocation } from "../../../store/useAppStore";
import { useAppStore } from "../../../store/useAppStore";
import { useEffectiveTheme } from "../../common/useEffectiveTheme";
import { monacoFontOptions } from "../../common/codeFont";

export default function CodePreview({ value, language: explicitLanguage, filename, location, onChange, readOnly }: {
  value: string;
  language?: string;
  filename: string;
  location?: FileLocation;
  onChange?: (text: string) => void;
  readOnly?: boolean;
}) {
  const language = explicitLanguage ?? fileLanguage(filename);
  const host = useRef<HTMLDivElement>(null);
  const change = useRef(onChange);
  useEffect(() => { change.current = onChange; }, [onChange]);
  const locked = readOnly ?? onChange === undefined;
  const code = useRef<editor.IStandaloneCodeEditor | null>(null);
  const theme = useEffectiveTheme();
  const editorFontSize = useAppStore((s) => s.editorFontSize);
  const codeLigatures = useAppStore((s) => s.codeLigatures);
  const fontRef = useRef(monacoFontOptions(editorFontSize, codeLigatures));
  fontRef.current = monacoFontOptions(editorFontSize, codeLigatures);
  useEffect(() => {
    if (!host.current) return;
    const model = editor.createModel(value, language);
    const instance = editor.create(host.current, {
      model,
      ariaLabel: filename,
      automaticLayout: true,
      readOnly: true,
      domReadOnly: true,
      minimap: { enabled: false },
      scrollBeyondLastLine: false,
      wordWrap: "on",
      ...fontRef.current,
    });
    const subscription = model.onDidChangeContent(() => change.current?.(model.getValue()));
    code.current = instance;
    return () => {
      code.current = null;
      subscription.dispose();
      instance.dispose();
      model.dispose();
    };
  }, [filename, language, value]);
  useEffect(() => {
    code.current?.updateOptions({ readOnly: locked, domReadOnly: locked });
  }, [filename, language, locked, value]);
  useEffect(() => {
    const instance = code.current;
    const model = instance?.getModel();
    if (!instance || !model || !location) return;
    const start = model.validatePosition({ lineNumber: location.startLine, column: location.column ?? 1 });
    const endLine = model.validatePosition({ lineNumber: location.endLine ?? start.lineNumber, column: 1 }).lineNumber;
    const selection = new Range(start.lineNumber, start.column, location.endLine ? endLine : start.lineNumber,
      location.endLine ? model.getLineMaxColumn(endLine) : start.column);
    instance.setSelection(selection);
    instance.revealRangeInCenter(selection);
  }, [filename, language, location, value]);
  useEffect(() => {
    code.current?.updateOptions(monacoFontOptions(editorFontSize, codeLigatures));
  }, [editorFontSize, codeLigatures]);
  useEffect(() => {
    editor.setTheme(theme === "daylight" ? "vs" : "vs-dark");
  }, [theme]);
  return <div ref={host} className="h-full w-full" />;
}
