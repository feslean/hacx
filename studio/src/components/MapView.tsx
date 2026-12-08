import { useEffect, useMemo, useRef, useState } from "react";
import cytoscape, { type Core, type ElementDefinition } from "cytoscape";
import { dirColor, dirOf, type FileReport, type Graph } from "../api";
import { heatColor, useLens } from "../lens";
import { buildLevel, parseScope, ROOT, scopeFor, type MapNode } from "../mapModel";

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
  return `${n.label}${n.kind === "dir" ? "/" : ""}\n${n.files} file${n.files === 1 ? "" : "s"}`;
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
  const [picked, setPicked] = useState<string | null>(null);
  const handlers = useRef({ onSelect, onOpen, setScope, setPicked });
  handlers.current = { onSelect, onOpen, setScope, setPicked };

  // Structure only changes when files/edges change, not on every status tick.
  const shape = useMemo(() => `${graph.files.length}:${graph.edges.length}:${graph.files.map((f) => f.path).join("|")}`, [graph]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const level = useMemo(() => buildLevel(graph, scope), [shape, scope]);

  // A file chosen elsewhere (file list, code view) brings its folder into view.
  useEffect(() => {
    if (!selected) return;
    if (level.nodes.some((n) => n.paths.includes(selected) && n.kind === "file")) return;
    setScope(scopeFor(graph, selected));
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
        classes: n.kind,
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
        classes: `${e.imports >= e.calls ? "import" : "call"}${e.guess ? " guess" : ""}${flat ? " flat" : ""}`,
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
        handlers.current.setPicked(null);
        handlers.current.setScope(id);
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

  return (
    <>
      <div ref={box} className="map" />
      <nav className="map-crumbs">
        {level.crumbs.map((c, i) => (
          <span key={c.id}>
            {i > 0 && <i>›</i>}
            <button className={c.id === scope ? "here" : ""} onClick={() => { setPicked(null); setScope(c.id); }}>
              {c.label}
            </button>
          </span>
        ))}
        <em>
          {level.nodes.length} item{level.nodes.length === 1 ? "" : "s"}
          {level.totalEdges > level.edges.length ? ` · ${level.edges.length} strongest of ${level.totalEdges} links` : ` · ${level.totalEdges} links`}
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
          {info.kind !== "file" ? (
            <button onClick={() => { setPicked(null); setScope(info.id); }}>open {info.kind === "dir" ? "folder" : "group"}</button>
          ) : (
            <button onClick={() => onOpen(info.id)}>open code</button>
          )}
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
      <div className="map-hint">top: code that uses what is below · click: links · double-click: open · scroll: zoom</div>
    </>
  );
}
