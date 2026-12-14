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

/** Forget cached answers after an edit (`revision` from the live feed). */
export function syncCaches(revision: number) {
  if (revision !== cacheRev) {
    cacheRev = revision;
    returnsCache.clear();
    whyCache.clear();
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
