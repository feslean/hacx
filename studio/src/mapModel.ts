// The project map's model: one folder level at a time, sorted by dependency.
//
// A repository can have thousands of files; drawing them all at once is slow
// and unreadable. So the map shows one *scope* (a folder, or a name group
// inside a big flat folder) and its children: subfolders (single-child chains
// merged, `a/b/c`), name groups (`test_*`) when a folder holds many files
// directly, and files. Links between files are folded onto those children.
//
// Layout is computed, not simulated: children that use others sit above the
// ones they use (longest-path layers over the strongly connected components),
// rows are ordered to cut crossings (barycenter sweeps), then by name. The same
// scope always gets the same picture.

import { baseName, type Graph } from "./api";

export type NodeKind = "dir" | "group" | "file";

export interface MapNode {
  id: string;
  kind: NodeKind;
  label: string;
  /** Files under it (1 for a file). */
  files: number;
  /** Definitions under it. */
  symbols: number;
  /** Every file path under it. */
  paths: string[];
  /** The opened folder or group it was shown from, if any. */
  parent: string | null;
  /** Links to and from code outside the scope. */
  outside: { into: number; out: number };
  /** Those links by the file at the other end. */
  beyond: Map<string, number>;
  x: number;
  y: number;
}

export interface MapEdge {
  id: string;
  from: string;
  to: string;
  count: number;
  imports: number;
  calls: number;
  /** Only name-matched calls. */
  guess: boolean;
  /** Among the strongest: drawn without a focus. */
  major: boolean;
}

export interface MapLevel {
  scope: string;
  crumbs: { id: string; label: string }[];
  nodes: MapNode[];
  edges: MapEdge[];
  /** Links in the scope (the strongest are `major`). */
  totalEdges: number;
  /** Folders and groups opened in place. */
  open: string[];
}

/** Scope ids: "" (root), "dir:<path>", "grp:<dir>|<prefix>". */
export const ROOT = "";
const MAX_DIRECT_FILES = 24;
/** Name groups are used only when they hold at least this share of the files. */
const MIN_COVERAGE = 0.5;
/** Files shown one by one, at most, next to the groups. */
const MAX_LOOSE = 60;
const MIN_GROUP = 3;
const MAX_EDGES = 220;
const ROW_MAX = 8;
const DX = 200;
const DY = 150;

export const dirId = (d: string) => `dir:${d}`;
const grpId = (d: string, p: string) => `grp:${d}|${p}`;

export function parseScope(scope: string): { dir: string; prefix: string | null } {
  if (scope.startsWith("grp:")) {
    const [d, p] = scope.slice(4).split("|");
    return { dir: d, prefix: p };
  }
  if (scope.startsWith("dir:")) return { dir: scope.slice(4), prefix: null };
  return { dir: "", prefix: null };
}

/** The name token files are grouped by: `test_notes.gd` -> `test`. */
export function prefixOf(name: string): string {
  const stem = name.replace(/\.[^.]*$/, "");
  const m = stem.match(/^[A-Za-z0-9]+/);
  return (m ? m[0] : stem).toLowerCase();
}

function under(dir: string, path: string): string | null {
  if (dir === "") return path;
  return path.startsWith(dir + "/") ? path.slice(dir.length + 1) : null;
}

/** The scope that shows `path` (its folder, or its name group). */
export function scopeFor(graph: Graph, path: string): string {
  const i = path.lastIndexOf("/");
  const dir = i < 0 ? "" : path.slice(0, i);
  const level = buildLevel(graph, dir === "" ? ROOT : dirId(dir));
  const own = level.nodes.find((n) => n.paths.includes(path));
  if (own && own.kind === "group") return own.id;
  return dir === "" ? ROOT : dirId(dir);
}

interface Spec {
  id: string;
  kind: NodeKind;
  label: string;
  paths: string[];
}

/** The children of one scope among `paths` (every path is under it). */
function childrenOf(paths: string[], scope: string): Spec[] {
  const { dir, prefix } = parseScope(scope);
  const direct: string[] = [];
  const subdirs = new Map<string, string[]>(); // first segment -> paths
  for (const path of paths) {
    const rest = under(dir, path);
    if (rest === null) continue;
    if (prefix !== null) {
      if (!rest.includes("/") && (prefix === "~" || prefixOf(rest) === prefix)) direct.push(path);
      continue;
    }
    const slash = rest.indexOf("/");
    if (slash < 0) direct.push(path);
    else {
      const seg = rest.slice(0, slash);
      const l = subdirs.get(seg) ?? [];
      l.push(path);
      subdirs.set(seg, l);
    }
  }

  const out: Spec[] = [];
  for (const [seg, ps] of subdirs) {
    // Merge single-folder chains: a/b/c shown as one node.
    let full = dir === "" ? seg : `${dir}/${seg}`;
    let label = seg;
    for (;;) {
      const rests = ps.map((p) => p.slice(full.length + 1));
      if (rests.some((r) => !r.includes("/"))) break;
      const firsts = new Set(rests.map((r) => r.slice(0, r.indexOf("/"))));
      if (firsts.size !== 1) break;
      const next = [...firsts][0];
      full = `${full}/${next}`;
      label = `${label}/${next}`;
    }
    out.push({ id: dirId(full), kind: "dir", label: `${label}/`, paths: ps });
  }

  let files = direct;
  if (prefix === null && direct.length > MAX_DIRECT_FILES) {
    const byPrefix = new Map<string, string[]>();
    for (const p of direct) {
      const k = prefixOf(baseName(p));
      const l = byPrefix.get(k) ?? [];
      l.push(p);
      byPrefix.set(k, l);
    }
    const grouped = [...byPrefix.values()].filter((l) => l.length >= MIN_GROUP).reduce((n, l) => n + l.length, 0);
    // Names that don't share prefixes (main.gd, notes_panel.gd, ...) are
    // clearer one by one than as one big "other".
    if (grouped >= direct.length * MIN_COVERAGE) {
      files = [];
      const loose: string[] = [];
      for (const [k, ps] of byPrefix) {
        if (ps.length >= MIN_GROUP) out.push({ id: grpId(dir, k), kind: "group", label: `${k}_*`, paths: ps });
        else loose.push(...ps);
      }
      if (loose.length > MAX_LOOSE) out.push({ id: grpId(dir, "~"), kind: "group", label: "other", paths: loose });
      else files = loose;
    }
  }
  for (const p of files) out.push({ id: p, kind: "file", label: baseName(p), paths: [p] });
  return out;
}

/**
 * One scope, with the folders and groups in `expanded` opened in place: their
 * children replace them, so links between a deep folder here and another one
 * there show up on the same map.
 */
export function buildLevel(graph: Graph, scope: string, expanded: ReadonlySet<string> = new Set()): MapLevel {
  const { dir, prefix } = parseScope(scope);
  const symbolsOf = new Map(graph.files.map((f) => [f.path, f.symbols.length]));
  const inScope = graph.files.map((f) => f.path).filter((p) => under(dir, p) !== null);

  const nodes: MapNode[] = [];
  const owner = new Map<string, string>();
  const open: string[] = [];
  const visit = (id: string, paths: string[], labelPrefix: string, parent: string | null, depth: number) => {
    for (const c of childrenOf(paths, id)) {
      if (c.kind !== "file" && expanded.has(c.id) && depth < 12) {
        open.push(c.id);
        visit(c.id, c.paths, labelPrefix + (c.kind === "dir" ? c.label : `${c.label} `), c.id, depth + 1);
        continue;
      }
      for (const p of c.paths) owner.set(p, c.id);
      nodes.push({
        id: c.id,
        kind: c.kind,
        label: labelPrefix + c.label,
        parent,
        files: c.paths.length,
        symbols: c.paths.reduce((n, p) => n + (symbolsOf.get(p) ?? 0), 0),
        paths: c.paths,
        outside: { into: 0, out: 0 },
        beyond: new Map(),
        x: 0,
        y: 0,
      });
    }
  };
  visit(scope, inScope, "", null, 0);

  // Links folded onto the visible nodes; links leaving the scope are counted
  // per file at the other end.
  const byId = new Map(nodes.map((n) => [n.id, n]));
  // Ends that are not source files (assets, scenes) can't be shown anywhere.
  const known = new Set(graph.files.map((f) => f.path));
  const agg = new Map<string, MapEdge>();
  for (const e of graph.edges) {
    if (e.from === e.to) continue;
    const a = owner.get(e.from);
    const b = owner.get(e.to);
    if (!known.has(e.from) || !known.has(e.to)) continue;
    if (a && !b) {
      const n = byId.get(a)!;
      n.outside.out += e.count;
      n.beyond.set(e.to, (n.beyond.get(e.to) ?? 0) + e.count);
    }
    if (b && !a) {
      const n = byId.get(b)!;
      n.outside.into += e.count;
      n.beyond.set(e.from, (n.beyond.get(e.from) ?? 0) + e.count);
    }
    if (!a || !b || a === b) continue;
    const k = `${a}>${b}`;
    const x = agg.get(k) ?? { id: k, from: a, to: b, count: 0, imports: 0, calls: 0, guess: true, major: false };
    x.count += e.count;
    if (e.kind === "import") x.imports += e.count;
    else x.calls += e.count;
    x.guess = x.guess && e.confidence === "name";
    agg.set(k, x);
  }
  const edges = [...agg.values()].sort((p, q) => q.count - p.count || p.id.localeCompare(q.id));
  edges.forEach((e, i) => (e.major = i < MAX_EDGES));

  layout(nodes, edges);

  // Breadcrumbs.
  const crumbs = [{ id: ROOT, label: "/" }];
  if (dir) {
    const segs = dir.split("/");
    segs.forEach((seg, i) => crumbs.push({ id: dirId(segs.slice(0, i + 1).join("/")), label: seg }));
  }
  if (prefix !== null) crumbs.push({ id: scope, label: prefix === "~" ? "other" : `${prefix}_*` });

  return { scope, crumbs, nodes, edges, totalEdges: edges.length, open };
}

/**
 * Folders and groups to open (added to `expanded`) so that `path` shows as its
 * own node in `scope`, or as close to it as the scope allows.
 */
export function expandTowards(graph: Graph, scope: string, expanded: ReadonlySet<string>, path: string): Set<string> {
  const next = new Set(expanded);
  for (let i = 0; i < 12; i++) {
    const n = buildLevel(graph, scope, next).nodes.find((x) => x.paths.includes(path));
    if (!n || n.kind === "file") break;
    next.add(n.id);
  }
  return next;
}

/** Where a node's links beyond the scope go, by folder, strongest first. */
export function beyondByFolder(n: MapNode, limit = 6): { folder: string; count: number; top: string }[] {
  const by = new Map<string, { count: number; top: string; topCount: number }>();
  for (const [p, c] of n.beyond) {
    const i = p.lastIndexOf("/");
    const f = i < 0 ? "" : p.slice(0, i);
    const x = by.get(f) ?? { count: 0, top: p, topCount: 0 };
    x.count += c;
    if (c > x.topCount) {
      x.top = p;
      x.topCount = c;
    }
    by.set(f, x);
  }
  return [...by.entries()]
    .map(([folder, x]) => ({ folder, count: x.count, top: x.top }))
    .sort((a, b) => b.count - a.count || a.folder.localeCompare(b.folder))
    .slice(0, limit);
}

/** Layered layout: users above what they use; isolated nodes in a grid below. */
function layout(nodes: MapNode[], edges: MapEdge[]) {
  const idx = new Map(nodes.map((n, i) => [n.id, i]));
  const n = nodes.length;
  const out: number[][] = Array.from({ length: n }, () => []);
  const weight = new Map<string, number>();
  for (const e of edges) {
    const a = idx.get(e.from)!;
    const b = idx.get(e.to)!;
    out[a].push(b);
    weight.set(`${a}>${b}`, e.count);
  }
  const linked = new Set<number>();
  for (const e of edges) {
    linked.add(idx.get(e.from)!);
    linked.add(idx.get(e.to)!);
  }

  // Strongly connected components (Tarjan, iterative).
  const comp = new Array<number>(n).fill(-1);
  const low = new Array<number>(n).fill(0);
  const num = new Array<number>(n).fill(-1);
  const onStack = new Array<boolean>(n).fill(false);
  const stack: number[] = [];
  let counter = 0;
  let comps = 0;
  for (let s = 0; s < n; s++) {
    if (num[s] >= 0) continue;
    const work: [number, number][] = [[s, 0]];
    while (work.length) {
      const top = work[work.length - 1];
      const [v, i] = top;
      if (i === 0) {
        num[v] = low[v] = counter++;
        stack.push(v);
        onStack[v] = true;
      }
      if (i < out[v].length) {
        top[1]++;
        const w = out[v][i];
        if (num[w] < 0) work.push([w, 0]);
        else if (onStack[w]) low[v] = Math.min(low[v], num[w]);
        continue;
      }
      work.pop();
      if (work.length) {
        const parent = work[work.length - 1][0];
        low[parent] = Math.min(low[parent], low[v]);
      }
      if (low[v] === num[v]) {
        for (;;) {
          const w = stack.pop()!;
          onStack[w] = false;
          comp[w] = comps;
          if (w === v) break;
        }
        comps++;
      }
    }
  }

  // Longest-path layers over the component DAG (a user above what it uses).
  const cOut: Set<number>[] = Array.from({ length: comps }, () => new Set());
  const indeg = new Array<number>(comps).fill(0);
  for (let a = 0; a < n; a++)
    for (const b of out[a]) {
      const ca = comp[a];
      const cb = comp[b];
      if (ca !== cb && !cOut[ca].has(cb)) {
        cOut[ca].add(cb);
        indeg[cb]++;
      }
    }
  const layerOf = new Array<number>(comps).fill(0);
  const queue: number[] = [];
  for (let c = 0; c < comps; c++) if (indeg[c] === 0) queue.push(c);
  while (queue.length) {
    const c = queue.shift()!;
    for (const d of cOut[c]) {
      layerOf[d] = Math.max(layerOf[d], layerOf[c] + 1);
      if (--indeg[d] === 0) queue.push(d);
    }
  }

  const byName = (a: number, b: number) => nodes[a].label.localeCompare(nodes[b].label);
  const layers: number[][] = [];
  for (let v = 0; v < n; v++) {
    if (!linked.has(v)) continue;
    const l = layerOf[comp[v]];
    (layers[l] ??= []).push(v);
  }
  const dense = layers.filter((l) => l && l.length);
  dense.forEach((l) => l.sort(byName));

  // Barycenter sweeps to cut crossings.
  const pos = new Map<number, number>();
  const place = () => dense.forEach((l) => l.forEach((v, i) => pos.set(v, i / Math.max(1, l.length - 1))));
  const nbrs: number[][] = Array.from({ length: n }, () => []);
  for (let a = 0; a < n; a++)
    for (const b of out[a]) {
      nbrs[a].push(b);
      nbrs[b].push(a);
    }
  place();
  for (let sweep = 0; sweep < 6; sweep++) {
    const order = sweep % 2 === 0 ? dense : [...dense].reverse();
    for (const l of order) {
      const bc = new Map<number, number>();
      for (const v of l) {
        let s = 0;
        let w = 0;
        for (const u of nbrs[v]) {
          const p = pos.get(u);
          if (p === undefined) continue;
          const k = (weight.get(`${v}>${u}`) ?? 0) + (weight.get(`${u}>${v}`) ?? 0) || 1;
          s += p * k;
          w += k;
        }
        bc.set(v, w ? s / w : pos.get(v) ?? 0.5);
      }
      l.sort((a, b) => bc.get(a)! - bc.get(b)! || byName(a, b));
      l.forEach((v, i) => pos.set(v, i / Math.max(1, l.length - 1)));
    }
  }

  // Rows: a wide layer wraps (wider rows when there are many nodes).
  const ROW = Math.max(ROW_MAX, Math.ceil(Math.sqrt(n * 1.6)));
  let y = 0;
  const putRow = (row: number[]) => {
    row.forEach((v, i) => {
      nodes[v].x = (i - (row.length - 1) / 2) * DX;
      nodes[v].y = y;
    });
    y += DY;
  };
  for (const l of dense) {
    for (let i = 0; i < l.length; i += ROW) putRow(l.slice(i, i + ROW));
    y += DY * 0.25;
  }
  const lonely = nodes.map((_, i) => i).filter((v) => !linked.has(v)).sort(byName);
  if (lonely.length) {
    y += dense.length ? DY * 0.5 : 0;
    for (let i = 0; i < lonely.length; i += ROW + 2) {
      const row = lonely.slice(i, i + ROW + 2);
      row.forEach((v, k) => {
        nodes[v].x = (k - (row.length - 1) / 2) * (DX * 0.8);
        nodes[v].y = y;
      });
      y += DY * 0.7;
    }
  }
}

/** One end of a relation view: a node of the map, or a folder. */
export interface Side {
  id: string;
  label: string;
  paths: string[];
}

/** One link between the two ends, as the graph has it. */
export interface Relation {
  from: string;
  to: string;
  kind: "import" | "call";
  fromSymbol?: string;
  toSymbol?: string;
  count: number;
  line?: number;
  guess: boolean;
}

export interface PairView {
  a: Side;
  b: Side;
  /** Path prefix each column's labels drop. */
  rootA: string;
  rootB: string;
  nodes: MapNode[];
  edges: MapEdge[];
  relations: Relation[];
  /** Column heads. */
  heads: { id: string; label: string; x: number; y: number }[];
}

const PAIR_DX = 620;
const PAIR_DY = 44;
/** Past this many files a column folds into subfolders and name groups. */
const MAX_PAIR_COLUMN = 40;

/** The full name of a map node: path, folder or group. */
export function fullLabel(id: string): string {
  if (id.startsWith("dir:")) return `${id.slice(4)}/`;
  if (id.startsWith("grp:")) {
    const { dir, prefix } = parseScope(id);
    return `${dir ? `${dir}/` : ""}${prefix === "~" ? "other" : `${prefix}_*`}`;
  }
  return id === ROOT ? "/" : id;
}

export function sideOf(n: MapNode): Side {
  return { id: n.id, label: fullLabel(n.id), paths: n.paths };
}

/** Every file under `folder`, less `exclude`. */
export function folderSide(graph: Graph, folder: string, exclude: readonly string[]): Side {
  const ex = new Set(exclude);
  const paths = graph.files.map((f) => f.path).filter((p) => under(folder, p) !== null && !ex.has(p));
  return { id: folder === "" ? ROOT : dirId(folder), label: folder ? `${folder}/` : "/", paths };
}

const dirOfPath = (p: string) => (p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "");

function rootOf(paths: string[]): string {
  if (paths.length === 0) return "";
  let segs = dirOfPath(paths[0]).split("/").filter(Boolean);
  for (const p of paths) {
    const d = dirOfPath(p).split("/").filter(Boolean);
    let i = 0;
    while (i < segs.length && i < d.length && segs[i] === d[i]) i++;
    segs = segs.slice(0, i);
  }
  return segs.join("/");
}

/**
 * Everything that links two ends: only the files that take part, one column
 * each, ordered to keep lines from crossing, and every link listed.
 */
export function buildPair(graph: Graph, a: Side, b: Side): PairView {
  const inA = new Set(a.paths);
  const inB = new Set(b.paths);
  const relations: Relation[] = [];
  for (const e of graph.edges) {
    if (e.from === e.to) continue;
    if (!((inA.has(e.from) && inB.has(e.to)) || (inB.has(e.from) && inA.has(e.to)))) continue;
    relations.push({
      from: e.from,
      to: e.to,
      kind: e.kind,
      fromSymbol: e.from_symbol,
      toSymbol: e.to_symbol,
      count: e.count,
      line: e.line,
      guess: e.confidence === "name",
    });
  }
  relations.sort((x, y) => x.from.localeCompare(y.from) || x.to.localeCompare(y.to) || y.count - x.count);

  // Each column: the files that take part, folded into subfolders and
  // name groups when there are too many to read.
  const rootA = rootOf(a.paths);
  const rootB = rootOf(b.paths);
  const symbolsOf = new Map(graph.files.map((f) => [f.path, f.symbols.length]));
  const involvedA = [...new Set(relations.flatMap((r) => [r.from, r.to]).filter((p) => inA.has(p)))];
  const involvedB = [...new Set(relations.flatMap((r) => [r.from, r.to]).filter((p) => inB.has(p)))];
  const owner = new Map<string, string>();
  const unitInfo = new Map<string, { kind: NodeKind; label: string; paths: string[] }>();
  const fold = (files: string[], root: string) => {
    let units: Spec[] = files.map((p) => ({ id: p, kind: "file" as NodeKind, label: root ? p.slice(root.length + 1) : p, paths: [p] }));
    if (files.length > MAX_PAIR_COLUMN) {
      let scope = root === "" ? ROOT : dirId(root);
      let lead = "";
      for (let d = 0; d < 12; d++) {
        const c = childrenOf(files, scope);
        if (c.length === 1 && c[0].kind === "dir") {
          lead += c[0].label;
          scope = c[0].id;
          continue;
        }
        units = c.map((u) => ({ ...u, label: u.kind === "file" ? (root ? u.id.slice(root.length + 1) : u.id) : lead + u.label }));
        break;
      }
    }
    for (const u of units) {
      unitInfo.set(u.id, { kind: u.kind, label: u.kind === "file" ? u.label : `${u.label} (${u.paths.length})`, paths: u.paths });
      for (const p of u.paths) owner.set(p, u.id);
    }
    return units.map((u) => u.id);
  };
  const unitsA = fold(involvedA, rootA);
  const unitsB = fold(involvedB, rootB);

  const agg = new Map<string, MapEdge>();
  const weight = new Map<string, number>();
  const nbr = new Map<string, Set<string>>();
  for (const r of relations) {
    const f = owner.get(r.from)!;
    const t = owner.get(r.to)!;
    const k = `${f}>${t}`;
    const x = agg.get(k) ?? { id: k, from: f, to: t, count: 0, imports: 0, calls: 0, guess: true, major: true };
    x.count += r.count;
    if (r.kind === "import") x.imports += r.count;
    else x.calls += r.count;
    x.guess = x.guess && r.guess;
    agg.set(k, x);
    weight.set(f, (weight.get(f) ?? 0) + r.count);
    weight.set(t, (weight.get(t) ?? 0) + r.count);
    for (const [u, v] of [[f, t], [t, f]]) {
      const l = nbr.get(u) ?? new Set();
      l.add(v);
      nbr.set(u, l);
    }
  }

  const byWeight = (p: string, q: string) => (weight.get(q) ?? 0) - (weight.get(p) ?? 0) || p.localeCompare(q);
  let colA = [...unitsA].sort(byWeight);
  let colB = [...unitsB].sort(byWeight);
  const reorder = (col: string[], other: string[]) => {
    const at = new Map(other.map((p, i) => [p, i]));
    return col
      .map((p, i) => {
        const ks = [...(nbr.get(p) ?? [])].map((q) => at.get(q)).filter((k): k is number => k !== undefined);
        return { p, i, k: ks.length ? ks.reduce((s, k) => s + k, 0) / ks.length : i };
      })
      .sort((x, y) => x.k - y.k || x.i - y.i)
      .map((x) => x.p);
  };
  for (let s = 0; s < 4; s++) {
    colB = reorder(colB, colA);
    colA = reorder(colA, colB);
  }

  const nodes: MapNode[] = [];
  const place = (col: string[], x: number) =>
    col.forEach((id, i) => {
      const u = unitInfo.get(id)!;
      nodes.push({
        id,
        kind: u.kind,
        label: u.label,
        parent: null,
        files: u.paths.length,
        symbols: u.paths.reduce((n, p) => n + (symbolsOf.get(p) ?? 0), 0),
        paths: u.paths,
        outside: { into: 0, out: 0 },
        beyond: new Map(),
        x,
        y: (i - (col.length - 1) / 2) * PAIR_DY,
      });
    });
  // Columns far enough apart that lines stay readable when the view fits.
  const dx = Math.max(PAIR_DX, 0.7 * Math.max(colA.length, colB.length) * PAIR_DY);
  place(colA, 0);
  place(colB, dx);
  const top = -((Math.max(colA.length, colB.length, 1) - 1) / 2) * PAIR_DY - 56;
  const heads = [
    { id: "head:a", label: a.label, x: 0, y: top },
    { id: "head:b", label: b.label, x: dx, y: top },
  ];
  const edges = [...agg.values()].sort((p, q) => q.count - p.count || p.id.localeCompare(q.id));
  return { a, b, rootA, rootB, nodes, edges, relations, heads };
}
