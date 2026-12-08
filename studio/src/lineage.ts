// Lineage: what one commit touched, and where that ripples through the graph.
import type { Graph, LogEntry } from "./api";

export interface Impact {
  /** Files the commit changed. */
  changed: Set<string>;
  /** Changed files whose symbols moved: path -> symbol paths. */
  symbols: Map<string, Set<string>>;
  /** Files outside the commit that use what it changed: path -> links. */
  hits: Map<string, number>;
  /** Links (from a file that uses it, to a changed file) that carry the change. */
  ripple: { from: string; to: string; count: number; symbol?: string }[];
}

/**
 * A commit's reach in today's graph: calls into the symbols it modified,
 * removed or renamed, and imports of files that lost or renamed a symbol.
 */
export function impactOf(graph: Graph, entry: LogEntry): Impact {
  const changed = new Set<string>();
  const symbols = new Map<string, Set<string>>();
  const breaking = new Set<string>(); // files that removed or renamed a symbol
  for (const f of entry.files ?? []) {
    changed.add(f.path);
    if (f.from) changed.add(f.from);
    const s = new Set<string>();
    for (const c of f.symbols ?? []) {
      if (c.status === "added") continue;
      s.add(c.path);
      if (c.from) s.add(c.from);
      if (c.status !== "modified") breaking.add(f.path);
    }
    if (f.status === "deleted") breaking.add(f.path);
    if (s.size) symbols.set(f.path, s);
  }
  const hits = new Map<string, number>();
  const ripple: Impact["ripple"] = [];
  for (const e of graph.edges) {
    if (e.from === e.to || !changed.has(e.to)) continue;
    const viaSymbol = e.kind === "call" && !!e.to_symbol && !!symbols.get(e.to)?.has(e.to_symbol);
    const viaImport = e.kind === "import" && breaking.has(e.to);
    if (!viaSymbol && !viaImport) continue;
    ripple.push({ from: e.from, to: e.to, count: e.count, symbol: e.to_symbol });
    if (!changed.has(e.from)) hits.set(e.from, (hits.get(e.from) ?? 0) + e.count);
  }
  return { changed, symbols, hits, ripple };
}

export const shortId = (id: string) => id.slice(0, 10);

export function when(ts: number): string {
  const d = new Date(ts * 1000);
  return `${d.toLocaleDateString()} ${d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;
}
