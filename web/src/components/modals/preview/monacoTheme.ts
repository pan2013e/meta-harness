import { editor } from "monaco-editor/editor/editor.api.js";
import type { ThemeId } from "../../../types/api";

// Register each theme on first use, while its CSS tokens are active.
type EditorTheme = Exclude<ThemeId, "system">;
const registered = new Set<EditorTheme>();

export function applyMonacoTheme(theme: EditorTheme) {
  const name = `mh-${theme}`;
  if (!registered.has(theme)) {
    const style = getComputedStyle(document.documentElement);
    const color = (token: string) => style.getPropertyValue(`--mh-${token}`).trim();
    const foreground = (token: string) => color(token).replace(/^#/, "");
    editor.defineTheme(name, {
      base: theme === "daylight" ? "vs" : "vs-dark",
      inherit: true,
      rules: [
        { token: "comment", foreground: foreground("ink-muted") },
        { token: "keyword", foreground: foreground("brand-ink") },
        { token: "string", foreground: foreground("pos") },
        { token: "number", foreground: foreground("skill") },
      ],
      colors: {
        "editor.background": color("inset"),
        "editor.foreground": color("ink"),
        "editorCursor.foreground": color("brand-ink"),
        "editorLineNumber.foreground": color("ink-muted"),
        "editorLineNumber.activeForeground": color("ink"),
        "editor.lineHighlightBackground": color("panel"),
        "editor.selectionBackground": color("brand") + "42",
        "editorWidget.background": color("elevated"),
        "diffEditor.insertedLineBackground": color("pos") + "18",
        "diffEditor.removedLineBackground": color("neg") + "18",
      },
    });
    if (document.documentElement.getAttribute("data-theme") === theme) registered.add(theme);
  }
  editor.setTheme(name);
}
