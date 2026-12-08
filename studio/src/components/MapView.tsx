import { useEffect, useMemo, useRef, useState } from "react";
import cytoscape, { type Core, type ElementDefinition } from "cytoscape";
import { dirColor, dirOf, type FileReport, type Graph } from "../api";
import { heatColor, useLens } from "../lens";
import { beyondByFolder, buildLevel, dirId, expandTowards, parseScope, ROOT, scopeFor, type MapNode } from "../mapModel";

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
  const go = (s: string, o: ReadonlySet<string> = new Set()) => {
    setScope(s);
    setOpen(o);
  };
  const toggle = (id: string) => setOpen((o) => (o.has(id) ? closeIn(o, id) : new Set(o).add(id)));
  const handlers = useRef({ onSelect, onOpen, toggle, setPicked });
  handlers.current = { onSelect, onOpen, toggle, setPicked };

  // Structure only changes when files/edges change, not on every status tick.
  const shape = useMemo(() => `${graph.files.length}:${graph.edges.length}:${graph.files.map((f) => f.path).join("|")}`, [graph]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const level = useMemo(() => buildLevel(graph, scope, open), [shape, scope, open]);

  // A file chosen elsewhere (file list, code view) brings its folder into view:
  // opened in place when it is under this scope, else as the scope.
  useEffect(() => {
    if (!selected) return;
    if (level.nodes.some((n) => n.paths.includes(selected) && n.kind === "file")) return;
    if (level.nodes.some((n) => n.paths.includes(selected)) && open.size > 0) setOpen(expandTowards(graph, scope, open, selected));
    else go(scopeFor(graph, selected));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selected]);

  const elements = useMemo<ElementDefinition[]>(() => {
    const els: ElementDefinition[] = [];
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
  }, [level]);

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
        { selector: "node.focus", style: { "border-width": 4, "border-color": "#ffffff" } },
        {
          selector: "edge",
          style: {
            width: "data(w)",
            "curve-style": "bezier",
            "target-arrow-shape": "triangle",
            "arrow-scale": 0.8,
            opacity: 0.35,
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
      else {
        // Folders and groups open in place, next to everything else.
        handlers.current.setPicked(null);
        handlers.current.toggle(id);
      }
    });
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
      for (const n of level.nodes) {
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
  }, [statusByPath, liveEdits, heat, level, elements]);

  // Focus: the picked node (or the selected file) and its links.
  const focus = picked ?? (selected && level.nodes.some((n) => n.id === selected) ? selected : null);
  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.elements().removeClass("faded hl focus");
    if (!focus) return;
    const n = c.getElementById(focus);
    if (n.empty()) return;
    c.elements().not(n.closedNeighborhood()).addClass("faded");
    n.connectedEdges().addClass("hl");
    n.addClass("focus");
  }, [focus, elements]);

  const info = focus ? level.nodes.find((n) => n.id === focus) : null;
  const out = info ? level.edges.filter((e) => e.from === info.id).length : 0;
  const inn = info ? level.edges.filter((e) => e.to === info.id).length : 0;
  const beyond = info ? beyondByFolder(info) : [];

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
      <div ref={box} className="map" />
      <nav className="map-crumbs">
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
          {beyond.length > 0 && (
            <div className="beyond">
              <span>linked beyond this view (click to show both):</span>
              {beyond.map((b) => (
                <button key={b.folder} title={b.top} onClick={() => reach(info, b.top)}>
                  {b.folder || "/"}/ <em>{b.count}</em>
                </button>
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
      <div className="map-hint">top: code that uses what is below · click: links · double-click: expand in place · scroll: zoom</div>
    </>
  );
}
