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
  /** Links to and from code outside the scope. */
  outside: { into: number; out: number };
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
}

export interface MapLevel {
  scope: string;
  crumbs: { id: string; label: string }[];
  nodes: MapNode[];
  edges: MapEdge[];
  /** Links in the scope before trimming to the strongest. */
  totalEdges: number;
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

const dirId = (d: string) => `dir:${d}`;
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

export function buildLevel(graph: Graph, scope: string): MapLevel {
  const { dir, prefix } = parseScope(scope);
  const symbolsOf = new Map(graph.files.map((f) => [f.path, f.symbols.length]));

  // 1. Children of the scope.
  const direct: string[] = [];
  const subdirs = new Map<string, string[]>(); // first segment -> paths
  for (const f of graph.files) {
    const rest = under(dir, f.path);
    if (rest === null) continue;
    if (prefix !== null) {
      if (!rest.includes("/") && prefixOf(rest) === prefix) direct.push(f.path);
      continue;
    }
    const slash = rest.indexOf("/");
    if (slash < 0) direct.push(f.path);
    else {
      const seg = rest.slice(0, slash);
      const l = subdirs.get(seg) ?? [];
      l.push(f.path);
      subdirs.set(seg, l);
    }
  }

  const nodes: MapNode[] = [];
  const owner = new Map<string, string>();
  const mk = (id: string, kind: NodeKind, label: string, paths: string[]): MapNode => {
    for (const p of paths) owner.set(p, id);
    return {
      id,
      kind,
      label,
      files: paths.length,
      symbols: paths.reduce((s, p) => s + (symbolsOf.get(p) ?? 0), 0),
      paths,
      outside: { into: 0, out: 0 },
      x: 0,
      y: 0,
    };
  };

  for (const [seg, paths] of subdirs) {
    // Merge single-folder chains: a/b/c shown as one node.
    let full = dir === "" ? seg : `${dir}/${seg}`;
    let label = seg;
    for (;;) {
      const rests = paths.map((p) => p.slice(full.length + 1));
      if (rests.some((r) => !r.includes("/"))) break;
      const firsts = new Set(rests.map((r) => r.slice(0, r.indexOf("/"))));
      if (firsts.size !== 1) break;
      const next = [...firsts][0];
      full = `${full}/${next}`;
      label = `${label}/${next}`;
    }
    nodes.push(mk(dirId(full), "dir", label, paths));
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
    const grouped = [...byPrefix.values()].filter((l) => l.length >= MIN_GROUP).reduce((s, l) => s + l.length, 0);
    // Names that don't share prefixes (main.gd, notes_panel.gd, ...) are
    // clearer one by one than as one big "other".
    if (grouped >= direct.length * MIN_COVERAGE) {
      files = [];
      const loose: string[] = [];
      for (const [k, paths] of byPrefix) {
        if (paths.length >= MIN_GROUP) nodes.push(mk(grpId(dir, k), "group", `${k}_*`, paths));
        else loose.push(...paths);
      }
      if (loose.length > MAX_LOOSE) nodes.push(mk(grpId(dir, "~"), "group", "other", loose));
      else files = loose;
    }
  }
  for (const p of files) nodes.push(mk(p, "file", baseName(p), [p]));

  // 2. Links folded onto the children; links leaving the scope are counted.
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const agg = new Map<string, MapEdge>();
  for (const e of graph.edges) {
    if (e.from === e.to) continue;
    const a = owner.get(e.from);
    const b = owner.get(e.to);
    if (a && !b) byId.get(a)!.outside.out += e.count;
    if (b && !a) byId.get(b)!.outside.into += e.count;
    if (!a || !b || a === b) continue;
    const k = `${a}>${b}`;
    const x = agg.get(k) ?? { id: k, from: a, to: b, count: 0, imports: 0, calls: 0, guess: true };
    x.count += e.count;
    if (e.kind === "import") x.imports += e.count;
    else x.calls += e.count;
    x.guess = x.guess && e.confidence === "name";
    agg.set(k, x);
  }
  const all = [...agg.values()];
  const edges = [...all].sort((p, q) => q.count - p.count || p.id.localeCompare(q.id)).slice(0, MAX_EDGES);

  layout(nodes, all);

  // Breadcrumbs.
  const crumbs = [{ id: ROOT, label: "/" }];
  if (dir) {
    const segs = dir.split("/");
    segs.forEach((s, i) => crumbs.push({ id: dirId(segs.slice(0, i + 1).join("/")), label: s }));
  }
  if (prefix !== null) crumbs.push({ id: scope, label: prefix === "~" ? "other" : `${prefix}_*` });

  return { scope, crumbs, nodes, edges, totalEdges: all.length };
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
