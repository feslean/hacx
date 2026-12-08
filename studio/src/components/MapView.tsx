import { useEffect, useMemo, useRef, useState } from "react";
import cytoscape, { type Core, type ElementDefinition } from "cytoscape";
import { dirColor, dirOf, type FileReport, type Graph } from "../api";
import { heatColor, useLens } from "../lens";
import {
  beyondByFolder,
  buildLevel,
  buildPair,
  dirId,
  expandTowards,
  folderSide,
  fullLabel,
  parseScope,
  ROOT,
  scopeFor,
  sideOf,
  type MapNode,
  type PairView,
  type Relation,
  type Side,
} from "../mapModel";

interface Props {
  graph: Graph;
  statusByPath: Map<string, FileReport>;
  selected: string | null;
  liveEdits: Map<string, number>;
  onSelect: (path: string) => void;
  onOpen: (path: string) => void;
}

const MONO = "JetBrains Mono, Consolas, monospace";

/** Cytoscape reads only the comma form: `hsl(190 85% 62%)` -> `hsl(190, 85%, 62%)`. */
const cyColor = (c: string) => c.replace(/^hsl\((\S+) (\S+) (\S+)\)$/, "hsl($1, $2, $3)");

function nodeColor(n: MapNode): string {
  if (n.kind === "dir") return cyColor(dirColor(n.id.slice(4)));
  if (n.kind === "group") return cyColor(dirColor(parseScope(n.id).dir));
  return cyColor(dirColor(dirOf(n.id)));
}

function nodeLabel(n: MapNode): string {
  if (n.kind === "file") return n.label;
  return `${n.label}\n${n.files} file${n.files === 1 ? "" : "s"}`;
}

/** The folder a scope or node id stands for. */
const dirOfId = (id: string) => (id.startsWith("dir:") || id.startsWith("grp:") ? parseScope(id).dir : dirOf(id));

/** Close `id` and everything opened inside it. */
function closeIn(open: ReadonlySet<string>, id: string): Set<string> {
  const next = new Set(open);
  next.delete(id);
  if (id.startsWith("dir:")) {
    const d = parseScope(id).dir;
    for (const x of open) {
      const xd = parseScope(x).dir;
      if (xd === d || xd.startsWith(`${d}/`)) next.delete(x);
    }
  }
  return next;
}

/** The deepest folder holding both. */
function commonDir(a: string, b: string): string {
  const x = a ? a.split("/") : [];
  const y = b ? b.split("/") : [];
  const out: string[] = [];
  for (let i = 0; i < Math.min(x.length, y.length) && x[i] === y[i]; i++) out.push(x[i]);
  return out.join("/");
}

/**
 * Project map, one folder level at a time (see mapModel.ts): subfolders, name
 * groups and files of the current scope, users above what they use.
 */
export default function MapView({ graph, statusByPath, selected, liveEdits, onSelect, onOpen }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const cy = useRef<Core | null>(null);
  const { heat } = useLens();
  const [scope, setScope] = useState<string>(ROOT);
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const [picked, setPicked] = useState<string | null>(null);
  // A relation view: two ends and every link between them.
  const [pair, setPair] = useState<{ a: Side; b: Side } | null>(null);
  const showPair = (a: Side, b: Side) => {
    setPicked(null);
    setPair({ a, b });
  };
  const go = (s: string, o: ReadonlySet<string> = new Set()) => {
    setScope(s);
    setOpen(o);
  };
  const toggle = (id: string) => setOpen((o) => (o.has(id) ? closeIn(o, id) : new Set(o).add(id)));
  const handlers = useRef({ onSelect, onOpen, toggle, setPicked, edgeTap: (() => {}) as (id: string) => void, narrow: ((): boolean => false) as (id: string) => boolean });
  handlers.current = {
    onSelect,
    onOpen,
    toggle,
    setPicked,
    // A link on the map opens everything between its two ends; in a
    // relation view it picks that file pair.
    // In a relation view, a folded folder or group becomes that end.
    narrow: (id: string) => {
      if (!pair || !pv) return false;
      const n = pv.nodes.find((x) => x.id === id);
      if (!n) return true;
      const side: Side = { id, label: fullLabel(id), paths: n.paths };
      showPair(pv.a.paths.includes(n.paths[0]) ? side : pair.a, pv.a.paths.includes(n.paths[0]) ? pair.b : side);
      return true;
    },
    edgeTap: (id: string) => {
      if (pair) return setPicked(id);
      const e = level.edges.find((x) => x.id === id);
      const a = e && level.nodes.find((n) => n.id === e.from);
      const b = e && level.nodes.find((n) => n.id === e.to);
      if (a && b) showPair(sideOf(a), sideOf(b));
    },
  };

  // Structure only changes when files/edges change, not on every status tick.
  const shape = useMemo(() => `${graph.files.length}:${graph.edges.length}:${graph.files.map((f) => f.path).join("|")}`, [graph]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const level = useMemo(() => buildLevel(graph, scope, open), [shape, scope, open]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const pv = useMemo(() => (pair ? buildPair(graph, pair.a, pair.b) : null), [shape, pair]);
  const view = pv ?? level;

  // A file chosen elsewhere (file list, code view) brings its folder into view:
  // opened in place when it is under this scope, else as the scope.
  useEffect(() => {
    if (!selected || pair) return;
    if (level.nodes.some((n) => n.paths.includes(selected) && n.kind === "file")) return;
    if (level.nodes.some((n) => n.paths.includes(selected)) && open.size > 0) setOpen(expandTowards(graph, scope, open, selected));
    else go(scopeFor(graph, selected));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selected]);

  const elements = useMemo<ElementDefinition[]>(() => {
    const els: ElementDefinition[] = [];
    if (pv) {
      for (const h of pv.heads) {
        const side = h.id === "head:a" ? pv.a : pv.b;
        const color = side.id.startsWith("dir:") || side.id.startsWith("grp:") ? cyColor(dirColor(parseScope(side.id).dir)) : cyColor(dirColor(dirOf(side.id)));
        els.push({ data: { id: h.id, label: h.label, color, w: 1, h: 1 }, position: { x: h.x, y: h.y }, classes: "head", selectable: false });
      }
      for (const n of pv.nodes) {
        els.push({
          data: { id: n.id, label: n.label, color: nodeColor(n), w: n.kind === "file" ? 18 : 26, h: n.kind === "file" ? 18 : 22 },
          position: { x: n.x, y: n.y },
          classes: `${n.kind} ${n.x === 0 ? "left" : "right"}`,
        });
      }
      const maxC = Math.max(1, ...pv.edges.map((e) => e.count));
      for (const e of pv.edges) {
        els.push({
          data: { id: e.id, source: e.from, target: e.to, w: 1.2 + 4 * Math.sqrt(e.count / maxC), count: e.count, bend: 0 },
          classes: `${e.imports >= e.calls ? "import" : "call"}${e.guess ? " guess" : ""}`,
        });
      }
      return els;
    }
    const maxSym = Math.max(1, ...level.nodes.map((n) => n.symbols));
    for (const n of level.nodes) {
      const scale = Math.sqrt(n.symbols / maxSym);
      const w = n.kind === "file" ? 26 + 30 * scale : 70 + 70 * scale;
      els.push({
        data: { id: n.id, label: nodeLabel(n), color: nodeColor(n), w, h: n.kind === "file" ? w : 40 + 26 * scale },
        position: { x: n.x, y: n.y },
        classes: `${n.kind}${n.parent ? " inner" : ""}`,
      });
    }
    const maxC = Math.max(1, ...level.edges.map((e) => e.count));
    const at = new Map(level.nodes.map((n) => [n.id, n]));
    for (const e of level.edges) {
      const a = at.get(e.from)!;
      const b = at.get(e.to)!;
      // Links within a row arc over it instead of running through the nodes between.
      const flat = Math.abs(a.y - b.y) < 1;
      els.push({
        data: { id: e.id, source: e.from, target: e.to, w: 1 + 5 * Math.sqrt(e.count / maxC), count: e.count, bend: flat ? -(28 + 0.18 * Math.abs(a.x - b.x)) : 0 },
        classes: `${e.imports >= e.calls ? "import" : "call"}${e.guess ? " guess" : ""}${flat ? " flat" : ""}${e.major ? "" : " minor"}`,
      });
    }
    return els;
  }, [level, pv]);

  useEffect(() => {
    if (!box.current) return;
    const c = cytoscape({
      container: box.current,
      elements,
      wheelSensitivity: 0.3,
      minZoom: 0.08,
      maxZoom: 3,
      textureOnViewport: true,
      hideEdgesOnViewport: elements.length > 400,
      style: [
        {
          selector: "node",
          style: {
            width: "data(w)",
            height: "data(h)",
            "background-color": "data(color)",
            "background-opacity": 0.14,
            "border-width": 2.5,
            "border-color": "data(color)",
            label: "data(label)",
            color: "#d8d8e0",
            "font-family": MONO,
            "font-size": 11,
            "text-wrap": "wrap",
            "text-max-width": "180px",
            "text-outline-color": "#0a0a0c",
            "text-outline-width": 2,
          },
        },
        { selector: "node.dir", style: { shape: "round-rectangle", "text-valign": "center", "text-halign": "center", color: "data(color)", "font-size": 12 } },
        { selector: "node.group", style: { shape: "round-tag", "border-style": "dashed", "text-valign": "center", "text-halign": "center", color: "data(color)" } },
        { selector: "node.file", style: { shape: "ellipse", "text-valign": "bottom", "text-margin-y": 5, "font-size": 10 } },
        { selector: "node.changed", style: { "background-color": "#fbbf24", "background-opacity": 0.22, "border-color": "#fbbf24" } },
        { selector: "node.hot", style: { "background-color": "data(heat)", "background-opacity": 0.8, "border-color": "data(heat)" } },
        { selector: "node.cold", style: { "background-color": "#14141a", "background-opacity": 1, "border-color": "#2a2a33" } },
        { selector: "node.live", style: { "background-color": "#fb923c", "border-color": "#fb923c", "underlay-color": "#fb923c", "underlay-opacity": 0.35, "underlay-padding": 8 } },
        { selector: "node.inner", style: { "border-opacity": 0.75 } },
        { selector: "node.left", style: { "text-valign": "center", "text-halign": "left", "text-margin-x": -8, "text-margin-y": 0, "font-size": 12 } },
        { selector: "node.right", style: { "text-valign": "center", "text-halign": "right", "text-margin-x": 8, "text-margin-y": 0, "font-size": 12 } },
        { selector: "node.head", style: { "background-opacity": 0, "border-width": 0, color: "data(color)", "font-size": 16, "font-weight": "bold", "text-valign": "center", "text-halign": "center", events: "no" } },
        { selector: "node.focus", style: { "border-width": 4, "border-color": "#ffffff" } },
        {
          selector: "edge",
          style: {
            width: "data(w)",
            "curve-style": "bezier",
            "target-arrow-shape": "triangle",
            "arrow-scale": 0.8,
            opacity: 0.35,
            // Easier to hit than the line itself.
            "overlay-padding": 7,
          },
        },
        { selector: "edge.import", style: { "line-color": "#3b82f6", "target-arrow-color": "#3b82f6" } },
        { selector: "edge.call", style: { "line-color": "#f472b6", "target-arrow-color": "#f472b6" } },
        { selector: "edge.guess", style: { "line-style": "dashed" } },
        { selector: "edge.flat", style: { "curve-style": "unbundled-bezier", "control-point-distances": "data(bend)", "control-point-weights": 0.5 } },
        { selector: "edge.minor", style: { display: "none" } },
        { selector: "edge.minor.hl", style: { display: "element" } },
        { selector: ".faded", style: { opacity: 0.1 } },
        { selector: "edge.hl", style: { opacity: 0.95, "z-index": 10, label: "data(count)", "font-size": 9, color: "#c8c8d0", "text-background-color": "#0a0a0c", "text-background-opacity": 0.8, "text-background-padding": "2px" } },
      ],
      layout: { name: "preset", fit: true, padding: 40 },
    });
    c.on("tap", "node", (e) => {
      const id: string = e.target.id();
      if (e.target.hasClass("file")) handlers.current.onSelect(id);
      handlers.current.setPicked(id);
    });
    c.on("dbltap", "node", (e) => {
      const id: string = e.target.id();
      if (e.target.hasClass("file")) handlers.current.onOpen(id);
      else if (handlers.current.narrow(id)) return;
      else {
        // Folders and groups open in place, next to everything else.
        handlers.current.setPicked(null);
        handlers.current.toggle(id);
      }
    });
    c.on("tap", "edge", (e) => handlers.current.edgeTap(e.target.id()));
    c.on("tap", (e) => {
      if (e.target === c) handlers.current.setPicked(null);
    });
    cy.current = c;
    return () => {
      c.destroy();
      cy.current = null;
    };
  }, [elements]);

  // Status, live edits and heat, folded onto folders and groups.
  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.batch(() => {
      for (const n of view.nodes) {
        const el = c.getElementById(n.id);
        if (el.empty()) continue;
        el.toggleClass("changed", n.paths.some((p) => statusByPath.has(p)));
        el.toggleClass("live", n.paths.some((p) => liveEdits.has(p)));
        const h = heat ? Math.max(-1, ...n.paths.map((p) => heat.get(p)?.heat ?? -1)) : -1;
        el.data("heat", h >= 0 ? heatColor(h) : undefined);
        el.toggleClass("hot", h >= 0);
        el.toggleClass("cold", !!heat && h < 0);
      }
    });
  }, [statusByPath, liveEdits, heat, view, elements]);

  // Focus: the picked node (or the selected file) and its links.
  const focus = picked ?? (selected && view.nodes.some((n) => n.id === selected) ? selected : null);
  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.elements().removeClass("faded hl focus");
    if (!focus) return;
    const n = c.getElementById(focus);
    if (n.empty()) return;
    if (n.is("edge")) {
      c.elements().not(n.union(n.connectedNodes())).not(".head").addClass("faded");
      n.addClass("hl");
      return;
    }
    c.elements().not(n.closedNeighborhood()).not(".head").addClass("faded");
    n.connectedEdges().addClass("hl");
    n.addClass("focus");
  }, [focus, elements]);

  const info = !pv && focus ? level.nodes.find((n) => n.id === focus) : null;
  const out = info ? level.edges.filter((e) => e.from === info.id).length : 0;
  const inn = info ? level.edges.filter((e) => e.to === info.id).length : 0;
  const beyond = info ? beyondByFolder(info) : [];
  // Its partners on this map, strongest first.
  const partners = (() => {
    if (!info) return [];
    const by = new Map<string, number>();
    for (const e of level.edges) {
      if (e.from === info.id) by.set(e.to, (by.get(e.to) ?? 0) + e.count);
      if (e.to === info.id) by.set(e.from, (by.get(e.from) ?? 0) + e.count);
    }
    return [...by.entries()]
      .sort((x, y) => y[1] - x[1])
      .slice(0, 8)
      .map(([id, count]) => ({ node: level.nodes.find((n) => n.id === id)!, count }));
  })();

  // Show a node and the file it talks to beyond the view on one map: the
  // scope widens to the folder holding both, and both ends are opened.
  const reach = (n: MapNode, partner: string) => {
    const s0 = commonDir(parseScope(scope).dir, dirOf(partner));
    const s = s0 === "" ? ROOT : dirId(s0);
    let o: ReadonlySet<string> = new Set();
    // Open the node's ancestors until it shows as itself again.
    const probe = n.paths[0];
    for (let i = 0; i < 12; i++) {
      const at = buildLevel(graph, s, o).nodes.find((x) => x.paths.includes(probe));
      if (!at || at.id === n.id || at.kind === "file") break;
      o = new Set(o).add(at.id);
    }
    o = expandTowards(graph, s, o, partner);
    go(s, o);
    setPicked(n.id);
  };
  const shown = (id: string) => (id.startsWith("grp:") ? `${parseScope(id).dir}/${parseScope(id).prefix === "~" ? "other" : `${parseScope(id).prefix}_*`}` : id.slice(4) || "/");

  return (
    <>
      <div ref={box} className="map" style={pv ? { right: 424 } : undefined} />
      {pv && (
        <nav className="map-crumbs">
          <button onClick={() => { setPicked(null); setPair(null); }}>‹ back to map</button>
          <b className="pair-title">
            {pv.a.label} ⇄ {pv.b.label}
          </b>
          <em>
            {pv.nodes.length} files · {pv.edges.length} file links · {pv.relations.length} links
          </em>
        </nav>
      )}
      {pv && <PairPanel pv={pv} focus={focus} onPick={setPicked} onOpen={onOpen} />}
      <nav className="map-crumbs" style={pv ? { display: "none" } : undefined}>
        {level.crumbs.map((c, i) => (
          <span key={c.id}>
            {i > 0 && <i>›</i>}
            <button className={c.id === scope ? "here" : ""} onClick={() => { setPicked(null); go(c.id); }}>
              {c.label}
            </button>
          </span>
        ))}
        {level.open.map((id) => (
          <button key={id} className="chip" title="close" onClick={() => { setPicked(null); setOpen((o) => closeIn(o, id)); }}>
            {shown(id).slice(dirOfId(scope).length ? dirOfId(scope).length + 1 : 0)} ×
          </button>
        ))}
        <em>
          {level.nodes.length} item{level.nodes.length === 1 ? "" : "s"}
          {level.edges.some((e) => !e.major) ? ` · strongest ${level.edges.filter((e) => e.major).length} of ${level.totalEdges} links` : ` · ${level.totalEdges} links`}
        </em>
      </nav>
      {info && (
        <div className="map-info">
          <b>{info.kind === "file" ? info.id : info.label}</b>
          <span>
            {info.kind !== "file" && `${info.files} files · `}
            {info.symbols} definitions
          </span>
          <span>
            uses {out} · used by {inn} here
            {(info.outside.out > 0 || info.outside.into > 0) && ` · ${info.outside.out} out / ${info.outside.into} in beyond this folder`}
          </span>
          {partners.length > 0 && (
            <div className="beyond">
              <span>linked on this map (click for every link between them):</span>
              {partners.map((p) => (
                <button key={p.node.id} onClick={() => showPair(sideOf(info), sideOf(p.node))}>
                  {fullLabel(p.node.id)} <em>{p.count}</em>
                </button>
              ))}
            </div>
          )}
          {beyond.length > 0 && (
            <div className="beyond">
              <span>linked beyond this view:</span>
              {beyond.map((b) => (
                <div key={b.folder} className="row">
                  <button title="every link between them" onClick={() => showPair(sideOf(info), folderSide(graph, b.folder, info.paths))}>
                    {b.folder || "/"}/ <em>{b.count}</em>
                  </button>
                  <button className="small" title="show both on the map" onClick={() => reach(info, b.top)}>
                    map
                  </button>
                </div>
              ))}
            </div>
          )}
          <div className="acts">
            {info.kind !== "file" ? (
              <>
                <button onClick={() => { setPicked(null); toggle(info.id); }}>expand here</button>
                <button onClick={() => { setPicked(null); go(info.id); }}>open alone</button>
              </>
            ) : (
              <button onClick={() => onOpen(info.id)}>open code</button>
            )}
            {info.parent && (
              <button onClick={() => { setPicked(null); setOpen((o) => closeIn(o, info.parent!)); }}>collapse</button>
            )}
          </div>
        </div>
      )}
      <div className="legend">
        <span><i style={{ borderColor: "var(--c-import)" }} />imports</span>
        <span><i style={{ borderColor: "var(--c-call)" }} />calls</span>
        <span><i className="dash" style={{ borderColor: "var(--c-call)" }} />calls (name match)</span>
        <span style={{ color: "var(--c-live)" }}>● editing now</span>
        <span style={{ color: "var(--c-modified)" }}>● changed</span>
        {heat && (
          <span className="heat-legend">
            churn <i style={{ background: `linear-gradient(90deg, ${heatColor(0)}, ${heatColor(0.5)}, ${heatColor(1)})` }} /> hot
          </span>
        )}
      </div>
      <div className="map-hint">{pv ? "click a file or line: its links · scroll: zoom" : "top: code that uses what is below · click a node: links · click a link: everything between its ends · double-click: expand in place"}</div>
    </>
  );
}

/** Every link of a relation view, by file pair; click one to light it up. */
function PairPanel({ pv, focus, onPick, onOpen }: { pv: PairView; focus: string | null; onPick: (id: string | null) => void; onOpen: (path: string) => void }) {
  const groups = useMemo(() => {
    const by = new Map<string, Relation[]>();
    for (const r of pv.relations) {
      const k = `${r.from}>${r.to}`;
      const l = by.get(k) ?? [];
      l.push(r);
      by.set(k, l);
    }
    return [...by.entries()].map(([id, rs]) => ({ id, rs, count: rs.reduce((n, r) => n + r.count, 0) })).sort((x, y) => y.count - x.count);
  }, [pv]);
  const short = (p: string) => {
    const root = pv.a.paths.includes(p) ? pv.rootA : pv.rootB;
    return root ? p.slice(root.length + 1) : p;
  };
  const shown = (() => {
    if (!focus) return groups;
    const edge = pv.edges.find((e) => e.id === focus);
    const paths = (id: string) => new Set(pv.nodes.find((n) => n.id === id)?.paths ?? []);
    if (edge) {
      const f = paths(edge.from);
      const t = paths(edge.to);
      return groups.filter((g) => f.has(g.rs[0].from) && t.has(g.rs[0].to));
    }
    const mine = paths(focus);
    return groups.filter((g) => mine.has(g.rs[0].from) || mine.has(g.rs[0].to));
  })();
  return (
    <div className="map-pair">
      <div className="pair-head">
        {shown.length} of {groups.length} file pairs
        {focus && (
          <button className="small" onClick={() => onPick(null)}>
            show all
          </button>
        )}
      </div>
      {shown.slice(0, 200).map((g) => (
        <div key={g.id} className="pair-group">
          <div className="pair-files">
            <a onClick={(e) => { e.stopPropagation(); onOpen(g.rs[0].from); }}>{short(g.rs[0].from)}</a>
            <i>→</i>
            <a onClick={(e) => { e.stopPropagation(); onOpen(g.rs[0].to); }}>{short(g.rs[0].to)}</a>
            <em>{g.count}</em>
          </div>
          {g.rs.slice(0, 12).map((r, i) => (
            <div key={i} className={`pair-rel ${r.kind}${r.guess ? " guess" : ""}`}>
              {r.kind === "import" ? "imports" : `${r.fromSymbol ?? "(top level)"} → ${r.toSymbol ?? "?"}`}
              {r.count > 1 && <em> ×{r.count}</em>}
              {r.line !== undefined && <span> L{r.line}</span>}
            </div>
          ))}
          {g.rs.length > 12 && <div className="pair-rel more">+{g.rs.length - 12} more</div>}
        </div>
      ))}
    </div>
  );
}
