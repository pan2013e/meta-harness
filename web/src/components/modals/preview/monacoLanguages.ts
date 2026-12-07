import { languages } from "monaco-editor/editor/editor.api.js";
import "monaco-editor/basic-languages/monaco.contribution.js";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";
globalThis.MonacoEnvironment ??= { getWorker: () => new EditorWorker() };

languages.register({ id: "json", extensions: [".json"], aliases: ["JSON"] });
languages.setMonarchTokensProvider("json", {
  tokenizer: {
    root: [
      [/\s+/, "white"],
      [/\/\/.*$/, "comment"],
      [/\/\*/, "comment", "@comment"],
      [/"(?:\\.|[^"\\])*"(?=\s*:)/, "key"],
      [/"(?:\\.|[^"\\])*"/, "string"],
      [/-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/, "number"],
      [/\b(?:true|false|null)\b/, "keyword"],
      [/[{}\[\]:,]/, "delimiter"],
    ],
    comment: [
      [/[^*]+/, "comment"],
      [/\*\//, "comment", "@pop"],
      [/\*/, "comment"],
    ],
  },
});

const formats: Record<string, string> = {
  ".env": "ini", ".gitattributes": "shell", ".gitignore": "shell",
  ".gitmodules": "ini", ".toml": "ini", ".tfvars": "hcl",
  ".jsonc": "json", ".jsonl": "json", ".ndjson": "json",
  ".cts": "typescript", ".mts": "typescript", ".cjs": "javascript",
  ".bashrc": "shell", ".zshrc": "shell", ".sh": "shell",
  ".markdown": "markdown", ".mdown": "markdown",
};

export function fileLanguage(path: string): string {
  const name = (path.split(/[\\/]/).at(-1) ?? "").toLowerCase();
  if (/^(?:dockerfile|containerfile)(?:[.].*)?$/.test(name) || /[.]dockerfile$/.test(name)) {
    return "dockerfile";
  }
  if (name.startsWith(".env.")) return "ini";
  if (Object.hasOwn(formats, name)) return formats[name];
  const registered = languages.getLanguages();
  const named = registered.find(({ filenames }) => filenames?.some((filename) => filename.toLowerCase() === name));
  if (named) return named.id;
  const extension = name.slice(name.lastIndexOf("."));
  if (Object.hasOwn(formats, extension)) return formats[extension];
  return registered.find(({ extensions }) => extensions?.some((suffix) => name.endsWith(suffix.toLowerCase())))?.id ??
    "plaintext";
}
