// One source for every surface that cannot read the --font-mono CSS token:
// Monaco measures glyphs itself, and xterm renders to a canvas.
export const CODE_FONT_FAMILY =
  '"JetBrains Mono Variable", "Cascadia Mono", "Sarasa Mono SC", "Microsoft YaHei UI", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';

export function monacoFontOptions(fontSize: number, ligatures: boolean) {
  return { fontSize, fontFamily: CODE_FONT_FAMILY, fontLigatures: ligatures };
}

export function applyCodeLigaturesToDom(enabled: boolean) {
  document.documentElement.dataset.codeLigatures = enabled ? "on" : "off";
}

// Keep the model (and its undo history) intact on rotation.
export function watchMonacoGutter(update: (options: {
  glyphMargin: boolean; folding: boolean; lineNumbersMinChars: number; lineDecorationsWidth: number;
}) => void) {
  if (!window.matchMedia) return () => {};
  const query = window.matchMedia("(max-width: 639px)");
  const apply = () => update({
    glyphMargin: !query.matches, folding: !query.matches,
    lineNumbersMinChars: query.matches ? 2 : 3, lineDecorationsWidth: query.matches ? 4 : 10,
  });
  apply();
  query.addEventListener("change", apply);
  return () => query.removeEventListener("change", apply);
}
