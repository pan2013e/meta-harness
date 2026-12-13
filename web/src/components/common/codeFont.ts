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
