import { common, createLowlight } from "lowlight";
import type { RootContent } from "hast";
import type { ReactNode } from "react";

const highlighter = createLowlight(common);
const styles: Record<string, string> = {
  "hljs-comment": "text-ink-muted italic",
  "hljs-keyword": "text-brand-ink font-medium",
  "hljs-literal": "text-brand-ink",
  "hljs-string": "text-pos",
  "hljs-number": "text-warn",
  "hljs-title": "text-brand-ink",
  "hljs-type": "text-brand-ink",
  "hljs-attr": "text-warn",
  "hljs-symbol": "text-warn",
};

function renderTokens(tokens: RootContent[]): ReactNode {
  return tokens.map((token, index) => {
    if (token.type === "text") return token.value;
    if (token.type !== "element") return null;
    const names = token.properties.className;
    const classes = Array.isArray(names) ? names.map((name) => styles[String(name)]).filter(Boolean).join(" ") : undefined;
    return <span key={index} className={classes}>{renderTokens(token.children)}</span>;
  });
}

export default function HighlightedCode({ language, code }: { language: string; code: string }) {
  const id = language.toLowerCase();
  if (!highlighter.registered(id) || code.length > 64 * 1024) return <code>{code}</code>;
  const tokens = highlighter.highlight(id, code);
  return <code>{renderTokens(tokens.children)}</code>;
}
