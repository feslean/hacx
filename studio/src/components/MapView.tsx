import { useEffect, useMemo, useRef } from "react";
import cytoscape, { type Core, type ElementDefinition } from "cytoscape";
// @ts-expect-error -- no type declarations shipped
import fcose from "cytoscape-fcose";
import { baseName, dirColor, dirOf, symbolClass, type FileReport, type Graph } from "../api";
import { heatColor, useLens } from "../lens";

cytoscape.use(fcose);

interface Props {
  graph: Graph;
  statusByPath: Map<string, FileReport>;
  selected: string | null;
  liveEdits: Map<string, number>;
  onSelect: (path: string) => void;
  onOpen: (path: string) => void;
}

/** Project map: components (directories) contain files; edges are imports and calls. */
export default function MapView({ graph, statusByPath, selected, liveEdits, onSelect, onOpen }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const cy = useRef<Core | null>(null);
  const { heat } = useLens();
  const handlers = useRef({ onSelect, onOpen });
  handlers.current = { onSelect, onOpen };

  // Structure only changes when files/edges change, not on every status tick.
  const shape = useMemo(() => {
    const files = graph.files.map((f) => f.path).join("|");
    const edges = graph.edges.map((e) => `${e.kind}${e.from}>${e.to}`).join("|");
    return `${files}#${edges}`;
  }, [graph]);

  const elements = useMemo<ElementDefinition[]>(() => {
    const els: ElementDefinition[] = [];
    const dirs = new Set(graph.files.map((f) => dirOf(f.path)));
    for (const d of dirs) {
      els.push({ data: { id: `dir:${d}`, label: d || "/", color: dirColor(d) }, classes: "dir" });
    }
    for (const f of graph.files) {
      const counts = { api: 0, other: 0 };
      for (const s of f.symbols) (symbolClass(s) === "api" ? counts.api++ : counts.other++);
      const size = 22 + Math.min(40, Math.sqrt(f.symbols.length) * 6);
      els.push({
        data: { id: f.path, label: baseName(f.path), parent: `dir:${dirOf(f.path)}`, color: dirColor(dirOf(f.path)), size, api: counts.api },
        classes: "file",
      });
    }
    // Fold symbol-level edges into one edge per (file, file, kind).
    const agg = new Map<string, { from: string; to: string; kind: string; count: number; name: boolean }>();
    for (const e of graph.edges) {
      if (e.from === e.to) continue;
      const k = `${e.kind}|${e.from}|${e.to}`;
      const a = agg.get(k) ?? { from: e.from, to: e.to, kind: e.kind, count: 0, name: true };
      a.count += e.count;
      a.name = a.name && e.confidence === "name";
      agg.set(k, a);
    }
    const known = new Set(graph.files.map((f) => f.path));
    for (const [k, a] of agg) {
      if (!known.has(a.from) || !known.has(a.to)) continue;
      els.push({
        data: { id: k, source: a.from, target: a.to, w: Math.min(6, 1 + Math.log2(a.count + 1)), count: a.count },
        classes: `${a.kind}${a.name ? " guess" : ""}`,
      });
    }
    return els;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shape]);

  useEffect(() => {
    if (!box.current) return;
    const c = cytoscape({
      container: box.current,
      elements,
      wheelSensitivity: 0.25,
      minZoom: 0.1,
      maxZoom: 3,
      style: [
        {
          selector: "node.dir",
          style: {
            "background-color": "#101016",
            "background-opacity": 0.6,
            "border-width": 1,
            "border-color": "data(color)",
            "border-opacity": 0.35,
            label: "data(label)",
            "font-family": "JetBrains Mono, Consolas, monospace",
            "font-size": 11,
            color: "data(color)",
            "text-valign": "top",
            "text-halign": "center",
            "text-margin-y": -4,
            shape: "round-rectangle",
            padding: "18px",
          },
        },
        {
          selector: "node.file",
          style: {
            width: "data(size)",
            height: "data(size)",
            "background-color": "#0a0a0c",
            "border-width": 2.5,
            "border-color": "data(color)",
            label: "data(label)",
            color: "#d8d8e0",
            "font-family": "JetBrains Mono, Consolas, monospace",
            "font-size": 10,
            "text-valign": "bottom",
            "text-margin-y": 4,
            "text-outline-color": "#0a0a0c",
            "text-outline-width": 2,
          },
        },
        { selector: "node.file.changed", style: { "background-color": "#3a2a05", "border-color": "#fbbf24" } },
        { selector: "node.file.hot", style: { "background-color": "data(heat)", "border-color": "data(heat)" } },
        { selector: "node.file.cold", style: { "background-color": "#14141a", "border-color": "#2a2a33" } },
        {
          selector: "node.file.live",
          style: { "background-color": "#fb923c", "border-color": "#fb923c", "underlay-color": "#fb923c", "underlay-opacity": 0.35, "underlay-padding": 8 },
        },
        { selector: "node.file:selected, node.file.focus", style: { "border-width": 4, "border-color": "#ffffff" } },
        {
          selector: "edge",
          style: {
            width: "data(w)",
            "curve-style": "bezier",
            "target-arrow-shape": "triangle",
            "arrow-scale": 0.9,
            opacity: 0.75,
          },
        },
        { selector: "edge.import", style: { "line-color": "#3b82f6", "target-arrow-color": "#3b82f6" } },
        { selector: "edge.call", style: { "line-color": "#f472b6", "target-arrow-color": "#f472b6" } },
        { selector: "edge.guess", style: { "line-style": "dashed", opacity: 0.45 } },
        { selector: ".faded", style: { opacity: 0.12 } },
        { selector: "edge.hl", style: { opacity: 1, "z-index": 10 } },
      ],
      layout: {
        name: "fcose",
        animate: false,
        quality: "default",
        nodeRepulsion: 9000,
        idealEdgeLength: 90,
        nestingFactor: 0.6,
        gravity: 0.3,
        packComponents: true,
      } as cytoscape.LayoutOptions,
    });
    c.on("tap", "node.file", (e) => handlers.current.onSelect(e.target.id()));
    c.on("dbltap", "node.file", (e) => handlers.current.onOpen(e.target.id()));
    c.on("tap", (e) => {
      if (e.target === c) c.elements().removeClass("faded hl focus");
    });
    cy.current = c;
    return () => {
      c.destroy();
      cy.current = null;
    };
  }, [elements]);

  // Status / live overlays without relayout.
  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.batch(() => {
      c.nodes("node.file").forEach((n) => {
        n.toggleClass("changed", statusByPath.has(n.id()));
        n.toggleClass("live", liveEdits.has(n.id()));
      });
    });
  }, [statusByPath, liveEdits, elements]);

  // Heat lens: fill by churn, cold files greyed.
  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.batch(() => {
      c.nodes("node.file").forEach((n) => {
        const h = heat?.get(n.id());
        n.data("heat", h ? heatColor(h.heat) : undefined);
        n.toggleClass("hot", !!h);
        n.toggleClass("cold", !!heat && !h);
      });
    });
  }, [heat, elements]);

  // Focus the selected file and its neighbourhood.
  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.elements().removeClass("faded hl focus");
    if (!selected) return;
    const n = c.getElementById(selected);
    if (n.empty()) return;
    const hood = n.closedNeighborhood().union(n.closedNeighborhood().parents());
    c.elements().not(hood).not(hood.ancestors()).addClass("faded");
    n.connectedEdges().addClass("hl");
    n.addClass("focus");
  }, [selected, elements]);

  return (
    <>
      <div ref={box} className="map" />
      <div className="legend">
        <span><i style={{ borderColor: "var(--c-import)" }} />import / include</span>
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
      <div className="map-hint">click: focus · double-click: open code · scroll: zoom</div>
    </>
  );
}
