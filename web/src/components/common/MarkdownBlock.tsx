import { Tooltip } from "./Tooltip";
import { lazy, Suspense, Children, useMemo, useState, type ReactNode } from "react";
import { Check, ChevronRight, Copy, ExternalLink, FileCode2, LayoutTemplate } from "lucide-react";
import Markdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { SessionFileLink } from "./SessionFileLink";
import { useAppStore } from "../../store/useAppStore";
import { copyPlainText } from "../../desktop";
import { SESSION_ID } from "../../sessionReferences";
import { SessionReference } from "./SessionReference";
import type { PreviewPortRange } from "../../types/api";
import { portPreviewOpenUrl, projectFileUrl, sessionFileUrl } from "../../api/client";
import { parseSketchboardHref } from "../../sketchboardLinks";
import { useLinkContextMenu } from "./LinkContextMenu";
import { InlineImage } from "./InlineImage";

const HighlightedCode = lazy(() => import("./HighlightedCode"));
const MermaidDiagram = lazy(() => import("../whiteboard/MermaidDiagram").then(({ MermaidDiagram }) => ({ default: MermaidDiagram })));

function extractWorktreeRelativePath(rawHref: string, projectRoot?: string | null) {
  const href = rawHref.trim();
  let clean = href.split(/[?#]/, 1)[0];
  if (/^file:\/\//i.test(clean)) {
    try {
      const file = new URL(clean);
      if (file.hostname && file.hostname !== "localhost") return null;
      clean = file.pathname.replace(/^\/(?=[a-z]:\/)/i, "");
    } catch {
      return null;
    }
  }
  try {
    clean = decodeURIComponent(clean);
  } catch {
    return null;
  }
  clean = clean.replace(/\\/g, "/");
  if (clean.startsWith("//") || (/^[a-z][a-z0-9+.-]*:/i.test(clean) && !/^[a-z]:\//i.test(clean))) return null;
  const position = clean.match(/:(\d+)(?::(\d+))?$/);
  const fragment = href.match(/#L(\d+)(?:-L?(\d+))?$/i);
  if (position) clean = clean.slice(0, position.index);
  const start = Number(fragment?.[1] ?? position?.[1]);
  const end = Number(fragment?.[2]);
  const column = fragment ? undefined : Number(position?.[2]) || undefined;
  const location = Number.isSafeInteger(start) && start > 0
    ? { startLine: start, endLine: Number.isSafeInteger(end) && end >= start ? end : undefined, column }
    : undefined;
  const path = worktreeRelativePath(clean, projectRoot);
  return path ? { path, location } : null;
}

function worktreeRelativePath(clean: string, projectRoot?: string | null): string | null {
  const wtMarker = ".meta-harness/worktrees/";
  const idx = clean.toLowerCase().indexOf(wtMarker);
  if (idx !== -1) {
    const rest = clean.slice(idx + wtMarker.length);
    const parts = rest.split("/");
    if (parts.length >= 3) {
      return parts.slice(2).join("/");
    }
  }

  if (projectRoot) {
    const normRoot = projectRoot.replace(/\\/g, "/").replace(/\/+$/, "");
    if (clean.toLowerCase().startsWith(`${normRoot.toLowerCase()}/`)) {
      return clean.slice(normRoot.length + 1);
    }
  }

  if (clean.startsWith("./")) return clean.slice(2);
  if (!/^[a-zA-Z]+:/.test(clean) && !clean.startsWith("/") && clean.length > 0) {
    return clean;
  }
  return null;
}

interface MarkdownFile {
  path: string;
  projectId?: string | null;
}

function relativeDocumentPath(href: string, document: string): string | undefined {
  if (href.startsWith("#") || href.startsWith("//") || /^[a-z][a-z\d+.-]*:/i.test(href)) return;
  let path: string;
  try { path = decodeURIComponent(href.split(/[?#]/, 1)[0]); } catch { return; }
  if (!path || path.includes("\\") || path.includes("\0")) return;
  const parts = path.startsWith("/") ? [] : document.split("/").slice(0, -1);
  for (const part of path.split("/")) {
    if (!part || part === ".") continue;
    if (part === "..") {
      if (!parts.length) return;
      parts.pop();
    } else {
      parts.push(part);
    }
  }
  return parts.length ? parts.join("/") : undefined;
}

export function MarkdownBlock({
  content,
  sessionId: explicitSessionId,
  file,
}: {
  content: string;
  sessionId?: string | null;
  file?: MarkdownFile;
}) {
  const storeSessionId = useAppStore((s) => s.activeSession?.id ?? null);
  const previewPorts = useAppStore((s) => s.previewPortRanges);
  const activeProjectRoot = useAppStore((s) => {
    const p = s.projects.find((item) => item.id === s.activeProjectId);
    return p?.root_path ?? null;
  });
  const skillSlugsKey = useAppStore((s) =>
    s.skills.map((sk) => sk.id.toLowerCase()).join(",")
  );
  const sid = explicitSessionId !== undefined ? explicitSessionId : storeSessionId;
  const components = useMemo(() => markdownComponents(
    sid, activeProjectRoot, new Set(skillSlugsKey.split(",")), previewPorts, file,
  ), [sid, activeProjectRoot, skillSlugsKey, previewPorts, file]);
  const sections = useMemo(() => splitDetails(content), [content]);
  const { handlers, contextMenu } = useLinkContextMenu();
  const renderMarkdown = (source: string) => (
    <Markdown remarkPlugins={markdownPlugins} components={components} urlTransform={linkDestination}>{source}</Markdown>
  );

  return (
    <div className="chat-prose space-y-2.5 text-sm leading-relaxed text-ink break-words" {...handlers}>
      {contextMenu}
      {sections.map((section, idx) =>
        section.kind === "details" ? (
          <details
            key={idx}
            className="rounded-lg border border-line bg-elevated/45 px-3 py-2 text-xs"
          >
            <summary className="cursor-pointer list-none flex items-center gap-1.5 font-medium text-ink-soft hover:text-ink [&::-webkit-details-marker]:hidden">
              <ChevronRight className="w-3.5 h-3.5 text-ink-muted shrink-0 details-chevron" />
              <span>{section.summary}</span>
            </summary>
            <div className="mt-2 space-y-2 border-t border-line pt-2 text-ink-soft">
              {renderMarkdown(section.body)}
            </div>
          </details>
        ) : (
          <div key={idx} className="space-y-2">{renderMarkdown(section.text)}</div>
        )
      )}
    </div>
  );
}

const CODE_LANGUAGE_NAMES: Readonly<Record<string, string>> = {
  asm: "Assembly",
  assembly: "Assembly",
  astro: "Astro",
  bash: "Bash",
  bat: "Batch",
  c: "C",
  "c++": "C++",
  "c#": "C#",
  cc: "C++",
  cfg: "INI",
  cjs: "JavaScript",
  clj: "Clojure",
  clojure: "Clojure",
  cmake: "CMake",
  cmd: "Batch",
  conf: "INI",
  cpp: "C++",
  cs: "C#",
  csharp: "C#",
  css: "CSS",
  csv: "CSV",
  cxx: "C++",
  dart: "Dart",
  diff: "Diff",
  docker: "Dockerfile",
  dockerfile: "Dockerfile",
  dos: "Batch",
  dotenv: "Env",
  elixir: "Elixir",
  env: "Env",
  erl: "Erlang",
  erlang: "Erlang",
  ex: "Elixir",
  go: "Go",
  golang: "Go",
  gql: "GraphQL",
  graphql: "GraphQL",
  groovy: "Groovy",
  h: "C/C++ Header",
  haskell: "Haskell",
  hcl: "Terraform",
  hpp: "C++",
  hs: "Haskell",
  htm: "HTML",
  html: "HTML",
  http: "HTTP",
  ini: "INI",
  java: "Java",
  javascript: "JavaScript",
  jl: "Julia",
  js: "JavaScript",
  json: "JSON",
  json5: "JSON5",
  jsonc: "JSONC",
  jsx: "JavaScript JSX",
  julia: "Julia",
  kotlin: "Kotlin",
  kt: "Kotlin",
  latex: "LaTeX",
  less: "Less",
  lua: "Lua",
  make: "Makefile",
  makefile: "Makefile",
  markdown: "Markdown",
  md: "Markdown",
  mermaid: "Mermaid",
  mjs: "JavaScript",
  mk: "Makefile",
  ml: "OCaml",
  mysql: "SQL",
  nim: "Nim",
  nix: "Nix",
  objc: "Objective-C",
  objectivec: "Objective-C",
  ocaml: "OCaml",
  patch: "Diff",
  perl: "Perl",
  php: "PHP",
  pl: "Perl",
  postgres: "SQL",
  postgresql: "SQL",
  powershell: "PowerShell",
  prisma: "Prisma",
  proto: "Protocol Buffers",
  protobuf: "Protocol Buffers",
  ps1: "PowerShell",
  pwsh: "PowerShell",
  py: "Python",
  python: "Python",
  r: "R",
  rb: "Ruby",
  regex: "RegExp",
  regexp: "RegExp",
  rs: "Rust",
  ruby: "Ruby",
  rust: "Rust",
  sass: "Sass",
  scala: "Scala",
  scss: "SCSS",
  sh: "Shell",
  shell: "Shell",
  sql: "SQL",
  sqlite: "SQL",
  svelte: "Svelte",
  svg: "SVG",
  swift: "Swift",
  terraform: "Terraform",
  tex: "LaTeX",
  tf: "Terraform",
  toml: "TOML",
  ts: "TypeScript",
  tsx: "TypeScript JSX",
  typescript: "TypeScript",
  v: "V",
  vue: "Vue",
  wasm: "WebAssembly",
  wat: "WebAssembly",
  xml: "XML",
  yaml: "YAML",
  yml: "YAML",
  zig: "Zig",
  zsh: "Zsh",
};

export function formatCodeLanguage(raw: string): string | null {
  const key = raw.trim().toLowerCase();
  if (!key || key === "text" || key === "plaintext" || key === "plain" || key === "txt" || key === "none" || key === "nohighlight" || key === "raw") {
    return null;
  }
  return CODE_LANGUAGE_NAMES[key] ?? null;
}

function CodeFence({ lang, code }: { lang: string; code: string }) {
  const [copied, setCopied] = useState(false);
  const [showSource, setShowSource] = useState(false);
  const isMermaid = lang.toLowerCase() === "mermaid";
  const isDiff = lang.toLowerCase() === "diff" || lang.toLowerCase() === "patch";
  const languageLabel = formatCodeLanguage(lang);
  const lines = code.split("\n");
  const lineCount = `${lines.length} ${lines.length === 1 ? "line" : "lines"}`;

  const handleCopy = async () => {
    try {
      await copyPlainText(code);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      useAppStore.getState().setError("Could not copy to the clipboard.");
    }
  };

  return (
    <div className="rounded-code border border-line bg-inset overflow-hidden my-1.5 shadow-sm">
      <div className="flex select-none items-center justify-between px-3 py-1.5 bg-elevated border-b border-line text-xs text-ink-muted">
        <div className="flex items-center gap-2">
          {languageLabel && <span className="font-medium text-ink-soft">{languageLabel}</span>}
          <span className="font-mono">{languageLabel ? `· ${lineCount}` : lineCount}</span>
        </div>
        {isMermaid && <button type="button" className="ml-auto mr-3 hover:text-ink"
          onClick={() => setShowSource((showing) => !showing)}>{showSource ? "Diagram" : "Source"}</button>}
        <button
          type="button"
          onClick={handleCopy}
          className="inline-flex items-center gap-1 hover:text-ink transition-colors"
        >
          {copied ? (
            <Check className="w-3 h-3 text-pos" />
          ) : (
            <Copy className="w-3 h-3" />
          )}
          <span>{copied ? "Copied" : "Copy"}</span>
        </button>
      </div>
      {isMermaid && !showSource ? <Suspense fallback={<p className="p-3">Rendering diagram…</p>}>
        <MermaidDiagram code={code} className="max-h-[28rem] min-h-20" />
      </Suspense> : <pre className="p-3 text-xs font-mono text-ink overflow-x-auto leading-5">
        {isDiff ? (
          <code>
            {lines.map((ln, idx) => {
              const cls = ln.startsWith("@@")
                ? "bg-brand-soft text-brand-ink"
                : ln.startsWith("+") && !ln.startsWith("+++")
                  ? "bg-pos-soft text-pos"
                  : ln.startsWith("-") && !ln.startsWith("---")
                    ? "bg-neg-soft text-neg"
                    : "";
              return (
                <div key={idx} className={`px-1 rounded-sm ${cls}`}>
                  {ln || " "}
                </div>
              );
            })}
          </code>
        ) : lang && !isMermaid ? (
          <Suspense fallback={<code>{code}</code>}><HighlightedCode language={lang} code={code} /></Suspense>
        ) : <code>{code}</code>}
      </pre>}
    </div>
  );
}

type MarkdownSection =
  | { kind: "text"; text: string }
  | { kind: "details"; summary: string; body: string };

const markdownPlugins = [remarkGfm];

// Preserve the destination for the app's link renderer, which validates it
// before producing a navigation target, including Windows worktree paths.
const linkDestination = (url: string) => url;

function splitDetails(text: string): MarkdownSection[] {
  if (!/<details/i.test(text)) return [{ kind: "text", text }];
  const codeRanges: Array<{ start: number; end: number }> = [];
  let fence: { marker: string; start: number } | undefined;
  for (const match of text.matchAll(/^[ \t]*(\x60{3,}|~{3,})([^\r\n]*)/gm)) {
    const [, marker, rest] = match;
    if (!fence) {
      fence = { marker, start: match.index };
    } else if (marker.startsWith(fence.marker) && !rest.trim()) {
      codeRanges.push({ start: fence.start, end: match.index + match[0].length });
      fence = undefined;
    }
  }
  if (fence) codeRanges.push({ start: fence.start, end: text.length });

  const sections: MarkdownSection[] = [];
  let start = 0;
  let rangeIndex = 0;
  const details = /^[ \t]*<details(?:[ \t]+open)?>\s*<summary>([\s\S]*?)<\/summary>([\s\S]*?)<\/details>/gim;
  for (const match of text.matchAll(details)) {
    while (codeRanges[rangeIndex]?.end <= match.index) rangeIndex++;
    const code = codeRanges[rangeIndex];
    if (code && code.start <= match.index) continue;
    if (start < match.index) sections.push({ kind: "text", text: text.slice(start, match.index) });
    sections.push({ kind: "details", summary: match[1].trim() || "Details", body: match[2].trim() });
    start = match.index + match[0].length;
  }
  if (start < text.length || !sections.length) sections.push({ kind: "text", text: text.slice(start) });
  return sections;
}

function markdownComponents(
  sessionId: string | null,
  projectRoot: string | null,
  skillSlugs: ReadonlySet<string>,
  previewPorts: readonly PreviewPortRange[],
  file?: MarkdownFile,
): Components {
  const forwarded = (value: string, children: ReactNode) => {
    if (!sessionId) return null;
    const preview = previewTarget(value, previewPorts);
    if (!preview) return null;
    return (
      <Tooltip asChild text="Open demo in a workspace tab"><a href={portPreviewOpenUrl(sessionId, preview.port, preview.path)} rel="noreferrer" data-link-kind="preview"
        className="text-brand-ink underline decoration-brand/40 hover:decoration-brand"
        onClick={(event) => {
          if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
          event.preventDefault();
          useAppStore.getState().openPortPreviewTab(sessionId, preview.port, preview.path);
        }}>
        {children}
      </a></Tooltip>
    );
  };
  const decorate = (children: ReactNode) =>
    Children.map(children, (child) => typeof child === "string" ? decorateText(child, skillSlugs, forwarded) : child);

  const fileUrl = (path: string) => sessionId ? sessionFileUrl(sessionId, path)
    : file?.projectId ? projectFileUrl(file.projectId, path) : undefined;
  const renderLink = (href: string | undefined, children: ReactNode) => {
    if (!href) return children;
    const relative = file && relativeDocumentPath(href, file.path);
    const url = relative && fileUrl(relative);
    if (relative && url) {
      return <a href={url} className="text-brand-ink underline" data-link-kind="file" data-link-path={relative} onClick={(event) => {
        if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
        event.preventDefault();
        const store = useAppStore.getState();
        if (sessionId) store.openFileTab(sessionId, relative);
        else if (file?.projectId) store.openProjectFileTab(file.projectId, relative);
      }}>{children}</a>;
    }
    const sketchboard = parseSketchboardHref(href);
    if (sketchboard) {
      return <a href={href} data-link-kind="sketchboard" className="inline-flex items-center gap-1 rounded-md bg-brand-soft px-1.5 text-brand-ink hover:underline"
        onClick={(event) => {
          event.preventDefault();
          void useAppStore.getState().openWhiteboard(sketchboard);
        }}><LayoutTemplate aria-hidden="true" className="h-3 w-3" />{children}</a>;
    }
    const preview = forwarded(href, children);
    if (preview) return preview;
    if (/^https?:\/\//i.test(href)) {
      return (
        <a href={href} target="_blank" rel="noreferrer" className="text-brand-ink underline decoration-brand/40 hover:decoration-brand">
          {children}
        </a>
      );
    }
    const path = extractWorktreeRelativePath(href, projectRoot);
    if (path && sessionId) {
      return (
        <SessionFileLink
          sessionId={sessionId}
          path={path.path}
          location={path.location}
          tooltip={href}
          className="inline-flex items-center gap-1 rounded-md bg-brand-soft px-1.5 py-0.2 text-sm font-medium text-brand-ink hover:underline"
        >
          <FileCode2 className="h-3 w-3 shrink-0" />
          <span>{children}</span>
          <ExternalLink className="h-2.5 w-2.5 shrink-0 opacity-75" />
        </SessionFileLink>
      );
    }
    return <Tooltip asChild text={href}><span >{children}</span></Tooltip>;
  };

  return {
    p: ({ children }) => <p className="whitespace-pre-wrap">{decorate(children)}</p>,
    h1: ({ children }) => <h1 className="mt-2 text-base font-bold">{decorate(children)}</h1>,
    h2: ({ children }) => <h2 className="mt-1.5 text-base font-semibold">{decorate(children)}</h2>,
    h3: ({ children }) => <h3 className="mt-1 text-sm font-semibold text-ink-soft">{decorate(children)}</h3>,
    h4: ({ children }) => <h4 className="mt-1 font-semibold text-ink-soft">{decorate(children)}</h4>,
    h5: ({ children }) => <h5 className="mt-1 text-sm font-semibold text-ink-soft">{decorate(children)}</h5>,
    h6: ({ children }) => <h6 className="mt-1 text-xs font-semibold text-ink-soft">{decorate(children)}</h6>,
    strong: ({ children }) => <strong className="font-semibold">{decorate(children)}</strong>,
    em: ({ children }) => <em>{decorate(children)}</em>,
    del: ({ children }) => <del>{decorate(children)}</del>,
    blockquote: ({ children }) => <blockquote className="space-y-1 border-l-2 border-brand py-0.5 pl-3 italic text-ink-soft">{children}</blockquote>,
    ol: ({ start, children }) => <ol start={start} className="list-decimal space-y-1 pl-5">{children}</ol>,
    ul: ({ children }) => <ul className="list-disc space-y-1 pl-5">{children}</ul>,
    li: ({ children }) => <li className="space-y-1 [&>ul]:list-[circle]">{decorate(children)}</li>,
    hr: () => <hr className="my-2 border-line" />,
    a: ({ href, children }) => renderLink(href, children),
    img: ({ src, alt }) => {
      const path = src && (file ? relativeDocumentPath(src, file.path) : extractWorktreeRelativePath(src, projectRoot)?.path);
      const url = path && fileUrl(path);
      return url
        ? <InlineImage images={[{ src: url, preview: url + "?preview=true", name: alt || path }]} loading="lazy"
          className="max-h-72 max-w-full rounded-md object-contain" />
        : renderLink(src, alt || "Image");
    },
    code: ({ children }) => {
      if (typeof children === "string" && SESSION_ID.test(children)) return <SessionReference id={children} />;
      const linked = typeof children === "string" ? forwarded(children, children) : null;
      return <code className="rounded-md border border-line bg-elevated px-1.5 py-0.5 font-mono text-xs text-brand-ink">{linked ?? children}</code>;
    },
    pre: ({ node, children }) => {
      const code = node?.children[0];
      if (code?.type !== "element" || code.tagName !== "code") return <pre>{children}</pre>;
      const classes = code.properties.className;
      const language = Array.isArray(classes) ? classes.find((name) => typeof name === "string" && name.startsWith("language-")) : undefined;
      const text = code.children.map((child) => child.type === "text" ? child.value : "").join("").replace(/\n$/, "");
      return <CodeFence lang={typeof language === "string" ? language.slice("language-".length) : ""} code={text} />;
    },
    table: ({ children }) => (
      <div className="my-1 overflow-x-auto rounded-lg border border-line">
        <table className="w-full border-collapse text-left text-xs">{children}</table>
      </div>
    ),
    thead: ({ children }) => <thead className="border-b border-line bg-elevated">{children}</thead>,
    tbody: ({ children }) => <tbody className="divide-y divide-line">{children}</tbody>,
    th: ({ children, style }) => <th style={style} className="px-2.5 py-1.5 font-semibold">{decorate(children)}</th>,
    td: ({ children, style }) => <td style={style} className="px-2.5 py-1.5 text-ink-soft">{decorate(children)}</td>,
  };
}

function previewTarget(value: string, allowedPorts: readonly PreviewPortRange[]): { port: number; path: string } | null {
  if (allowedPorts.length === 0) return null;
  const match = /^(https?:\/\/)?(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\]):(\d+)(?:[/?#]|$)/i.exec(value);
  if (!match) return null;
  const port = Number(match[2]);
  if (!allowedPorts.some(({ start, end }) => start <= port && port <= end)) return null;
  try {
    const target = new URL(match[1] ? value : `http://${value}`);
    return { port, path: target.pathname + target.search + target.hash };
  } catch { return null; }
}

function decorateText(text: string, skillSlugs: ReadonlySet<string>, forwarded: (url: string, children: ReactNode) => ReactNode): ReactNode[] {
  return text.split(/((?<![\w./@-])(?:https?:\/\/)?(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\]):\d+(?:[/?#][^\s<>"'`]*[^\s<>"'`.,;!?)\]]|[/?#])?(?![\w-])|\B@[a-zA-Z0-9_-]+(?:\[[a-zA-Z0-9._:-]+\])?|\B\/[a-zA-Z0-9_-]+(?=$|[\s.,!?;:])|(?<![a-zA-Z0-9_-])s_[0-9a-f]{10}(?![a-zA-Z0-9_-]))/gi)
    .map((part, index) => {
      if (index % 2 === 0) return part;
      const preview = forwarded(part, part);
      if (preview) return <span key={index}>{preview}</span>;
      if (SESSION_ID.test(part)) return <SessionReference key={index} id={part} />;
      if (part.startsWith("@")) {
        return <span key={index} className="inline-block rounded-md bg-brand-soft px-1.5 py-0.2 font-mono text-sm font-medium text-brand-ink">{part}</span>;
      }
      if (skillSlugs.has(part.slice(1).toLowerCase())) {
        return <span key={index} className="inline-block rounded-md border border-skill/35 bg-skill-soft px-1.5 py-0.2 font-mono text-sm font-medium text-skill">{part}</span>;
      }
      return part;
    });
}
