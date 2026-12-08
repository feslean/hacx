// Monaco setup: local worker (no CDN, works offline in Tauri) and the hacx theme.
import * as monaco from "monaco-editor";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";

self.MonacoEnvironment = { getWorker: () => new EditorWorker() };

monaco.editor.defineTheme("hacx", {
  base: "vs-dark",
  inherit: true,
  rules: [
    { token: "comment", foreground: "5d6b7a", fontStyle: "italic" },
    { token: "keyword", foreground: "f472b6" },
    { token: "string", foreground: "a3e635" },
    { token: "number", foreground: "fbbf24" },
    { token: "type", foreground: "60a5fa" },
    { token: "type.identifier", foreground: "60a5fa" },
    { token: "identifier", foreground: "e8e8ee" },
    { token: "delimiter", foreground: "9a9aa8" },
    { token: "annotation", foreground: "4ade80" },
    { token: "keyword.directive", foreground: "4ade80" },
  ],
  colors: {
    "editor.background": "#0a0a0c",
    "editor.foreground": "#e8e8ee",
    "editorLineNumber.foreground": "#44444f",
    "editorLineNumber.activeForeground": "#e8e8ee",
    "editor.lineHighlightBackground": "#14141a",
    "editor.selectionBackground": "#22d3ee33",
    "editorGutter.background": "#0a0a0c",
    "editorIndentGuide.background1": "#1b1b22",
    "scrollbarSlider.background": "#24242e88",
    "editorWidget.background": "#111115",
  },
});

const LANGS: Record<string, string> = {
  ts: "typescript", tsx: "typescript", mts: "typescript", js: "javascript", jsx: "javascript", mjs: "javascript", cjs: "javascript",
  rs: "rust", py: "python", c: "c", h: "cpp", hh: "cpp", hpp: "cpp", cc: "cpp", cpp: "cpp", cxx: "cpp",
  go: "go", java: "java", cs: "csharp", kt: "kotlin", kts: "kotlin", rb: "ruby", php: "php", swift: "swift",
  scala: "scala", lua: "lua", sh: "shell", bash: "shell", md: "markdown", json: "json", yaml: "yaml", yml: "yaml",
  html: "html", css: "css", toml: "ini", ini: "ini", sql: "sql", xml: "xml",
};

export function languageFor(path: string): string {
  const ext = path.slice(path.lastIndexOf(".") + 1).toLowerCase();
  return LANGS[ext] ?? "plaintext";
}

export { monaco };
