// Code intelligence for the editor: which definition a name refers to, what a
// function can return, and the hover card. Names resolve from the code graph
// at once; a language server (via hxd) answers when names are ambiguous.
import { monaco, languageFor } from "./monaco";
import type { Nav } from "./App";
import { authorName, fmtDate, type Client, type FileNode, type Graph, type Symbol } from "./api";

export type ExitKind = "return" | "tail" | "try" | "throw" | "panic" | "bail" | "yield" | "macro";

export interface Exit {
  kind: ExitKind;
  line: number;
  value: string;
  /** The returning macro, for kind "macro". */
  via?: string;
}

export interface Exits {
  path: string;
  symbol: string;
  signature: string;
  returns?: string;
  exits: Exit[];
  falls_through: boolean;
}

/** A place in the working copy, with its line's text and enclosing definition. */
export interface Place {
  path: string;
  line: number;
  col: number;
  text?: string | null;
  in?: string | null;
}

export interface LspStatus {
  running: { language: string; server: string; ready: boolean; documents: number; idle_secs: number }[];
  available: { language: string; server: string | null }[];
}

/** A definition: a symbol in a file. */
export interface Target {
  path: string;
  symbol: string;
  line?: number;
}

export const EXIT_LABEL: Record<ExitKind, string> = {
  return: "return",
  tail: "value",
  try: "? early",
  throw: "throws",
  panic: "panics",
  bail: "error",
  yield: "yields",
  macro: "macro",
};

/** An exit's tag: the macro's name for a returning macro (`SH_CHECK`). */
export const exitLabel = (e: Exit): string => (e.kind === "macro" && e.via ? e.via : EXIT_LABEL[e.kind]);

const FN_KINDS = new Set(["function", "method", "macro", "constructor"]);
export const isFunction = (s: Symbol) => FN_KINDS.has(s.kind);

/** Definitions containing `line`, outermost first (prototypes left out). */
export function chainAt(file: FileNode | null, line: number): Symbol[] {
  return (file?.symbols ?? [])
    .filter((s) => s.kind !== "prototype" && s.start_line <= line && line <= s.end_line)
    .sort((a, b) => b.end_line - b.start_line - (a.end_line - a.start_line));
}

/** The innermost function around `line`, else the innermost definition. */
export function focusAt(file: FileNode | null, line: number): Symbol | undefined {
  const chain = chainAt(file, line);
  return [...chain].reverse().find(isFunction) ?? chain[chain.length - 1];
}

const lastSeg = (p: string) => p.split(/::|\.|#/).pop() ?? p;

/**
 * What `word` at `line` of `file` most likely refers to, by name:
 * a call edge from that line, then this file, then files it imports, then anywhere.
 */
export function resolveByName(graph: Graph | null, file: FileNode | null, word: string, line: number): Target[] {
  if (!graph || !file) return [];
  const fromLine = graph.edges.filter((e) => e.kind === "call" && e.from === file.path && e.line === line && e.to_symbol && lastSeg(e.to_symbol) === word);
  if (fromLine.length) return uniq(fromLine.map((e) => ({ path: e.to, symbol: e.to_symbol! })), graph);
  const named = (f: FileNode) => f.symbols.filter((s) => s.name === word && s.kind !== "prototype").map((s) => ({ path: f.path, symbol: s.path, line: s.start_line }));
  const here = named(file);
  if (here.length) return here;
  const imported = new Set(graph.edges.filter((e) => e.kind === "import" && e.from === file.path).map((e) => e.to));
  const near = graph.files.filter((f) => imported.has(f.path)).flatMap(named);
  if (near.length) return near;
  return graph.files.flatMap(named);
}

function uniq(ts: Target[], graph: Graph): Target[] {
  const seen = new Set<string>();
  return ts
    .filter((t) => !seen.has(`${t.path}::${t.symbol}`) && !!seen.add(`${t.path}::${t.symbol}`))
    .map((t) => ({ ...t, line: graph.files.find((f) => f.path === t.path)?.symbols.find((s) => s.path === t.symbol)?.start_line }));
}

export function symbolOf(graph: Graph | null, t: { path: string; symbol?: string }): Symbol | undefined {
  if (!t.symbol) return undefined;
  return graph?.files.find((f) => f.path === t.path)?.symbols.find((s) => s.path === t.symbol);
}

// ---- caches (cleared when the working copy changes) ----------------------

let cacheRev = -1;
const returnsCache = new Map<string, Promise<Exits | null>>();
const whyCache = new Map<string, Promise<string | null>>();
const textCache = new Map<string, Promise<string | null>>();

/** Forget cached answers after an edit (`revision` from the live feed). */
export function syncCaches(revision: number) {
  if (revision !== cacheRev) {
    cacheRev = revision;
    returnsCache.clear();
    whyCache.clear();
    textCache.clear();
    for (const p of fileModels.keys()) staleModels.add(p);
  }
}

export function returnsOf(client: Client, path: string, symbol: string): Promise<Exits | null> {
  const k = `${path}::${symbol}`;
  let p = returnsCache.get(k);
  if (!p) {
    p = client.returns(path, symbol).catch(() => null);
    returnsCache.set(k, p);
  }
  return p;
}

/** A file's text in the working copy (null when unreadable or binary). */
export function textOf(client: Client, path: string): Promise<string | null> {
  let p = textCache.get(path);
  if (!p) {
    p = client
      .file(path)
      .then((r) => (r.binary ? null : (r.text ?? null)))
      .catch(() => null);
    textCache.set(path, p);
  }
  return p;
}

/** A definition a function's body names. */
export interface Use {
  sym: Symbol;
  path: string;
  /** Not in this file nor one it imports: matched by name anywhere, may be ambiguous. */
  guess: boolean;
}

/** Comments and string/char literals blanked out (C-like and #-comment languages), keeping line breaks. */
function codeOnly(src: string): string {
  return src.replace(/\/\*[\s\S]*?\*\/|\/\/[^\n]*|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`/g, (m) => m.replace(/[^\n]/g, " "));
}

/**
 * Every repository definition the function's body names (macros, types,
 * constants, globals, functions), each found in this file first, then in
 * files it imports, then anywhere (when only one definition has the name).
 */
export function usesOf(graph: Graph, path: string, fn: Symbol, text: string): Use[] {
  const lines = codeOnly(text).split("\n").slice(fn.start_line - 1, fn.end_line);
  const words = new Set(lines.join("\n").match(/[A-Za-z_][A-Za-z0-9_]*/g) ?? []);
  words.delete(fn.name);
  const imported = new Set(graph.edges.filter((e) => e.kind === "import" && e.from === path).map((e) => e.to));
  const inside = (d: { sym: Symbol; path: string }) => d.path === path && d.sym.start_line >= fn.start_line && d.sym.end_line <= fn.end_line;
  const byName = new Map<string, { sym: Symbol; path: string }[]>();
  for (const f of graph.files)
    for (const s of f.symbols) {
      if (!words.has(s.name) || s.kind === "field" || s.kind === "parameter") continue;
      const d = { sym: s, path: f.path };
      if (!inside(d)) byName.set(s.name, [...(byName.get(s.name) ?? []), d]);
    }
  // A definition beats its prototype or forward declaration.
  const best = (ds: { sym: Symbol; path: string }[]) => ds.find((d) => d.sym.kind !== "prototype") ?? ds[0];
  const out: Use[] = [];
  for (const defs of byName.values()) {
    const own = defs.filter((d) => d.path === path);
    const imp = defs.filter((d) => imported.has(d.path));
    let pick = best(own.length ? own : imp.length ? imp : defs);
    const real = defs.filter((d) => d.sym.kind !== "prototype");
    // A header's prototype: go to the one body it declares.
    if (pick?.sym.kind === "prototype" && real.length === 1) pick = real[0];
    if (pick) out.push({ ...pick, guess: !own.length && !imp.length && real.length > 1 });
  }
  // Types and constants, then macros, then functions.
  const order = (u: Use) => (u.sym.kind === "macro" ? 1 : isFunction(u.sym) ? 2 : 0);
  return out.sort((a, b) => order(a) - order(b) || a.sym.kind.localeCompare(b.sym.kind) || a.sym.name.localeCompare(b.sym.name));
}

/** Put text on the clipboard (with a fallback for webviews without the async API). */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const t = document.createElement("textarea");
    t.value = text;
    t.style.position = "fixed";
    t.style.opacity = "0";
    document.body.appendChild(t);
    t.select();
    const ok = document.execCommand("copy");
    t.remove();
    return ok;
  }
}

/** Ctrl/Cmd+click (with or without Shift) or a middle click: open in a new tab. */
export const wantsNewTab = (e: { ctrlKey: boolean; metaKey: boolean; button?: number }) => e.ctrlKey || e.metaKey || e.button === 1;

/** Plain-text list of exits, for the clipboard. */
export function exitsText(x: Exits, name: string): string {
  const head = `${name}${x.signature ? `\n${x.signature}` : ""}\nreturns${x.returns ? ` ${x.returns}` : ""}:`;
  const w = Math.max(6, ...x.exits.map((e) => exitLabel(e).length));
  const rows = x.exits.map((e) => `  L${String(e.line).padEnd(5)} ${exitLabel(e).padEnd(w)}  ${e.value || "(nothing)"}`);
  if (x.falls_through) rows.push("  …or runs to the end without a value");
  return [head, ...(rows.length ? rows : ["  (no exits found)"])].join("\n");
}

/** Plain-text list of used definitions, for the clipboard. */
export function usesText(uses: Use[], name: string, path: string): string {
  const w = Math.max(4, ...uses.map((u) => u.sym.kind.length));
  const n = Math.max(4, ...uses.map((u) => u.sym.name.length));
  return [`Used by ${name} (${path}):`, ...uses.map((u) => `  ${u.sym.kind.padEnd(w)}  ${u.sym.name.padEnd(n)}  ${u.path}:${u.sym.start_line}${u.guess ? "  (by name)" : ""}`)].join("\n");
}

function lastChangeOf(client: Client, path: string, symbol: string): Promise<string | null> {
  const k = `${path}::${symbol}`;
  let p = whyCache.get(k);
  if (!p) {
    p = client
      .why(symbol, path, 1)
      .then((r) => {
        const e = r.events[0];
        return e ? `${e.status} in “${e.summary}” · ${authorName(e.author)} · ${fmtDate(e.timestamp)}` : null;
      })
      .catch(() => null);
    whyCache.set(k, p);
  }
  return p;
}

let lspAvail: Promise<Set<string>> | null = null;
/** Languages (as hxd names them) that have a language server installed. */
export function lspLanguages(client: Client): Promise<Set<string>> {
  if (!lspAvail) lspAvail = client.lsp().then((s) => new Set(s.available.filter((a) => a.server).map((a) => a.language)), () => new Set<string>());
  return lspAvail;
}

/** One line per exit, for a hover card. */
export function exitsMarkdown(x: Exits, max = 8): string {
  const head = x.returns ? `**Returns** \`${x.returns}\`` : "**Returns**";
  if (!x.exits.length) return `${head}: ${x.falls_through ? "nothing (runs to the end)" : "—"}`;
  const lines = x.exits.slice(0, max).map((e) => `- L${e.line} · ${exitLabel(e)}${e.value ? ` \`${e.value.replace(/`/g, "ˋ")}\`` : ""}`);
  if (x.exits.length > max) lines.push(`- … ${x.exits.length - max} more`);
  if (x.falls_through) lines.push("- or runs to the end without a value");
  return `${head}:\n${lines.join("\n")}`;
}

// ---- hover cards ----------------------------------------------------------

/** What a hover needs to know about the pane showing a model. */
export interface PaneCtx {
  path: string;
  client: Client;
  graph: () => Graph | null;
  file: () => FileNode | null;
  navigate: (n: Nav) => void;
}

const panes = new Map<string, PaneCtx>();
const registered = new Set<string>();

/** Attach a pane to its model so hovers know the file; returns the detach. */
export function attachPane(model: monaco.editor.ITextModel, ctx: PaneCtx): () => void {
  const k = model.uri.toString();
  panes.set(k, ctx);
  const lang = model.getLanguageId();
  if (!registered.has(lang)) {
    registered.add(lang);
    monaco.languages.registerHoverProvider(lang, { provideHover });
    monaco.languages.registerDefinitionProvider(lang, { provideDefinition });
    monaco.languages.registerReferenceProvider(lang, { provideReferences });
  }
  registerOpener();
  return () => {
    if (panes.get(k) === ctx) panes.delete(k);
  };
}

async function provideHover(model: monaco.editor.ITextModel, pos: monaco.Position): Promise<monaco.languages.Hover | null> {
  const ctx = panes.get(model.uri.toString());
  const w = model.getWordAtPosition(pos);
  if (!ctx || !w) return null;
  const graph = ctx.graph();
  const file = ctx.file();
  const cands = resolveByName(graph, file, w.word, pos.lineNumber);
  if (!cands.length) return null;
  const t = cands[0];
  const sym = symbolOf(graph, t);
  if (!sym) return null;
  const [ex, last] = await Promise.all([isFunction(sym) ? returnsOf(ctx.client, t.path, t.symbol) : Promise.resolve(null), lastChangeOf(ctx.client, t.path, t.symbol)]);
  const lang = model.getLanguageId();
  const parts: monaco.IMarkdownString[] = [
    { value: `**${sym.path}** · ${sym.kind} · ${t.path}:${sym.start_line}${cands.length > 1 ? ` · _${cands.length - 1} other match(es) by name_` : ""}` },
    { value: "```" + lang + "\n" + sym.signature + "\n```" },
  ];
  if (sym.doc) parts.push({ value: sym.doc.length > 600 ? sym.doc.slice(0, 600) + "…" : sym.doc });
  if (ex) parts.push({ value: exitsMarkdown(ex) });
  if (last) parts.push({ value: `_Last ${last}_` });
  parts.push({ value: "_Ctrl+click or F12: open · Alt+F12: peek · Shift+F12: references_" });
  return { range: new monaco.Range(pos.lineNumber, w.startColumn, pos.lineNumber, w.endColumn), contents: parts };
}

// ---- definition, references, and opening other files ---------------------

/** Read-only copies of other files, so peek views can show them. */
const fileModels = new Map<string, monaco.editor.ITextModel>();
const staleModels = new Set<string>();
const fileUri = (path: string) => monaco.Uri.from({ scheme: "hx", authority: "files", path: "/" + path });
const pathOfUri = (u: monaco.Uri) => (u.scheme === "hx" && u.authority === "files" ? u.path.replace(/^\//, "") : null);

async function ensureModel(client: Client, path: string): Promise<monaco.Uri | null> {
  const have = fileModels.get(path);
  if (have && !have.isDisposed() && !staleModels.has(path)) return have.uri;
  try {
    const r = await client.file(path);
    if (r.binary || r.text == null) return null;
    staleModels.delete(path);
    if (have && !have.isDisposed()) {
      if (have.getValue() !== r.text) have.setValue(r.text);
      return have.uri;
    }
    const m = monaco.editor.getModel(fileUri(path)) ?? monaco.editor.createModel(r.text, languageFor(path), fileUri(path));
    fileModels.set(path, m);
    return m.uri;
  } catch {
    return null;
  }
}

async function locationsFor(client: Client, places: { path: string; line: number; col?: number; endCol?: number }[]): Promise<monaco.languages.Location[]> {
  const files = [...new Set(places.map((p) => p.path))].slice(0, 40);
  const uris = new Map<string, monaco.Uri | null>(await Promise.all(files.map(async (f) => [f, await ensureModel(client, f)] as const)));
  return places.flatMap((p) => {
    const uri = uris.get(p.path);
    if (!uri) return [];
    const col = p.col ?? 1;
    return [{ uri, range: new monaco.Range(p.line, col, p.line, p.endCol ?? col) }];
  });
}

/** hxd's language name for a path's extension, as /api/lsp lists them. */
function serverLang(path: string): string | null {
  const ext = path.slice(path.lastIndexOf(".") + 1).toLowerCase();
  const m: Record<string, string> = { rs: "rust", c: "c", h: "cpp", cc: "cpp", cpp: "cpp", cxx: "cpp", hpp: "cpp", go: "go", py: "python", ts: "typescript", tsx: "typescript", js: "javascript", jsx: "javascript", mjs: "javascript", java: "java", cs: "csharp" };
  return m[ext] ?? null;
}
async function provideDefinition(model: monaco.editor.ITextModel, pos: monaco.Position): Promise<monaco.languages.Location[] | null> {
  const ctx = panes.get(model.uri.toString());
  const w = model.getWordAtPosition(pos);
  if (!ctx || !w) return null;
  const graph = ctx.graph();
  const file = ctx.file();
  const cands = resolveByName(graph, file, w.word, pos.lineNumber);
  const place = (t: Target) => {
    const s = symbolOf(graph, t);
    return { path: t.path, line: s?.start_line ?? t.line ?? 1, col: 1 };
  };
  // One match by name: go there at once.
  if (cands.length === 1) return locationsFor(ctx.client, cands.map(place));
  // Ambiguous or unknown: the language server decides, when there is one.
  const lang = serverLang(ctx.path);
  if (lang && (await lspLanguages(ctx.client)).has(lang)) {
    const r = await ctx.client.definition(ctx.path, pos.lineNumber, w.startColumn, 20).catch(() => null);
    if (r?.locations.length) return locationsFor(ctx.client, r.locations.map((l) => ({ path: l.path, line: l.line, col: l.col })));
  }
  return cands.length ? locationsFor(ctx.client, cands.map(place)) : null;
}

async function provideReferences(model: monaco.editor.ITextModel, pos: monaco.Position): Promise<monaco.languages.Location[] | null> {
  const ctx = panes.get(model.uri.toString());
  const w = model.getWordAtPosition(pos);
  if (!ctx || !w) return null;
  const graph = ctx.graph();
  // The definition under the cursor, or the one the name refers to.
  const here = focusAt(ctx.file(), pos.lineNumber);
  const t: Target | undefined = here && here.name === w.word && here.start_line === pos.lineNumber ? { path: ctx.path, symbol: here.path } : resolveByName(graph, ctx.file(), w.word, pos.lineNumber)[0];
  if (!t) return null;
  const r = await ctx.client.refs(t.path, t.symbol).catch(() => null);
  if (!r) return null;
  const len = w.word.length;
  return locationsFor(ctx.client, r.refs.map((p) => ({ path: p.path, line: p.line, col: p.col, endCol: p.col + len })));
}

let openerRegistered = false;
/** Opening another file from a peek or Ctrl+click navigates the pane. */
function registerOpener() {
  if (openerRegistered) return;
  openerRegistered = true;
  monaco.editor.registerEditorOpener({
    openCodeEditor(source, resource, selectionOrPosition) {
      const ctx = panes.get(source.getModel()?.uri.toString() ?? "");
      const path = pathOfUri(resource);
      if (!ctx || !path) return false;
      const line = selectionOrPosition ? ("startLineNumber" in selectionOrPosition ? selectionOrPosition.startLineNumber : selectionOrPosition.lineNumber) : undefined;
      const f = ctx.graph()?.files.find((x) => x.path === path) ?? null;
      const s = line ? focusAt(f, line) : undefined;
      ctx.navigate({ path, symbol: s?.path, line: s && line === s.start_line ? undefined : line });
      return true;
    },
  });
}
