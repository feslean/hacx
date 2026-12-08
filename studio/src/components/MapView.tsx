import ContextMenu, { relationItems, type Menu, type MenuItem, type Rel } from "./ContextMenu";
import type { Nav } from "../App";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import cytoscape, { type Core, type ElementDefinition } from "cytoscape";
import { dirColor, dirOf, type Client, type FileReport, type Graph, type LogEntry } from "../api";
import { agentsOf, impactOf, shortId, when } from "../lineage";
import { brandKey, logoData, useLogos } from "../agentLogos";
import { cardArt, type ArtKind } from "../mapArt";
import AgentLogo from "./AgentLogo";
// three.js loads only when the 3D view opens.
import { WHOLE } from "../systemModel";
import { num, on, slice, str, useSettings, type Values } from "../settings";
const System3D = lazy(() => import("./System3D"));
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
  client: Client;
  /** Bumps when history changes. */
  revision: number;
  /** The repository's name, for the whole-repo 3D view. */
  repo?: string;
  graph: Graph;
  statusByPath: Map<string, FileReport>;
  selected: string | null;
  liveEdits: Map<string, number>;
  onSelect: (path: string) => void;
  onOpen: (path: string) => void;
  /** Open with a symbol, a lock or a second file beside it. */
  onNav?: (n: Nav) => void;
}

const MONO = "JetBrains Mono, Consolas, monospace";
const SANS = "Segoe UI Variable Display, Segoe UI, Inter, system-ui, sans-serif";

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

/** The map's cytoscape style, from the settings. */
function mapStyle(S: Values): cytoscape.StylesheetJsonBlock[] {
  return [
        {
    selector: "node",
    style: {
      width: "data(w)",
      height: "data(h)",
      "background-color": str(S, "map.nodeBg"),
      "background-opacity": num(S, "map.nodeOpacity"),
      "background-fit": "contain",
      "background-clip": "node",
      "border-width": num(S, "map.border"),
      "border-color": "data(color)",
      "border-opacity": 0.8,
      // A soft shadow under each card.
      "underlay-color": "#000000",
      "underlay-opacity": on(S, "map.shadow") ? 0.45 * num(S, "map.nodeOpacity") : 0,
      "underlay-padding": 4,
      "underlay-shape": "round-rectangle",
      label: "data(label)",
      color: str(S, "map.label"),
      "text-opacity": num(S, "map.labelAlpha"),
      "font-family": SANS,
      "font-size": num(S, "map.labelSize") - 1,
      "text-wrap": "wrap",
      "text-max-width": "180px",
      "text-outline-color": "#0a0a0c",
      "text-outline-width": 2,
    },
        },
        { selector: "node[img]", style: { "background-image": "data(img)", "background-image-opacity": num(S, "map.nodeOpacity") } },
        { selector: "node.dir, node.group", style: { shape: "round-rectangle", "corner-radius": `${num(S, "map.cornerDir")}px`, "text-valign": "center", "text-halign": "center", "text-margin-y": 4, "font-weight": 600, "font-size": num(S, "map.labelSize") } },
        { selector: "node.group", style: { "corner-radius": `${num(S, "map.cornerDir") * 1.5}px`, "border-opacity": 0.6 } },
        { selector: "node.file", style: { shape: "round-rectangle", "corner-radius": `${num(S, "map.cornerFile")}px`, "text-valign": "bottom", "text-margin-y": 6, "font-family": MONO, "font-size": num(S, "map.fileLabelSize") } },
        { selector: "node.changed", style: { "background-color": str(S, "map.changed"), "background-opacity": 0.22, "border-color": str(S, "map.changed") } },
        { selector: "node.hot", style: { "background-color": "data(heat)", "background-opacity": 0.8, "border-color": "data(heat)" } },
        { selector: "node.cold", style: { "background-color": "#14141a", "background-opacity": 1, "border-color": "#2a2a33" } },
        { selector: "node.live", style: { "border-color": str(S, "map.liveColor"), "border-width": 2.5, "underlay-color": str(S, "map.liveColor"), "underlay-opacity": 0.35, "underlay-padding": 8 } },
        { selector: "node.inner", style: { "border-opacity": 0.75 } },
        { selector: "node.left", style: { "text-valign": "center", "text-halign": "left", "text-margin-x": -8, "text-margin-y": 0, "font-size": 12 } },
        { selector: "node.right", style: { "text-valign": "center", "text-halign": "right", "text-margin-x": 8, "text-margin-y": 0, "font-size": 12 } },
        { selector: "node.head", style: { "background-opacity": 0, "border-width": 0, color: "data(color)", "font-size": 16, "font-weight": "bold", "text-valign": "center", "text-halign": "center", events: "no" } },
        { selector: "node.focus", style: { "border-width": 2, "border-color": str(S, "map.focus"), "border-opacity": 1, "outline-width": 2, "outline-color": str(S, "map.focus"), "outline-opacity": 0.25, "outline-offset": 3 } },
        {
    selector: "edge",
    style: {
      width: `mapData(w, 0, 10, 0, ${10 * num(S, "map.edgeWidth")})`,
      "curve-style": "bezier",
      "target-arrow-shape": "triangle",
      "arrow-scale": num(S, "map.arrow"),
      opacity: num(S, "map.edgeOpacity"),
      // Easier to hit than the line itself.
      "overlay-padding": 7,
    },
        },
        { selector: "edge.import", style: { "line-color": str(S, "map.importColor"), "target-arrow-color": str(S, "map.importColor") } },
        { selector: "edge.call", style: { "line-color": str(S, "map.callColor"), "target-arrow-color": str(S, "map.callColor") } },
        { selector: "edge.guess", style: { "line-style": on(S, "map.dashGuess") ? "dashed" : "solid" } },
        { selector: "edge.flat", style: { "curve-style": "unbundled-bezier", "control-point-distances": "data(bend)", "control-point-weights": 0.5 } },
        { selector: "edge.minor", style: { display: on(S, "map.minor") ? "element" : "none" } },
        { selector: "edge.minor.hl", style: { display: "element" } },
        { selector: "node.lin-dim", style: { opacity: num(S, "lin.dim") } },
        { selector: "edge.lin-dim", style: { opacity: 0.04 } },
        { selector: "node.lin-hit", style: { "outline-color": str(S, "lin.ripple"), "outline-width": 2, "outline-offset": 4, "outline-style": "dashed", "outline-opacity": 0.9 } },
        {
    // What the commit changed: only its outline lights up and blinks.
    selector: "node.lin-changed",
    style: {
      "border-color": str(S, "lin.changed"),
      "border-opacity": 1,
      "border-width": 2,
      "outline-color": str(S, "lin.changed"),
      "outline-width": 3,
      "outline-offset": 4,
      "outline-opacity": on(S, "lin.blinkOn") ? 0.15 : 1,
      "transition-property": "outline-opacity",
      "transition-duration": 0.5,
    },
        },
        { selector: "node.lin-changed.blink-on", style: { "outline-opacity": 1 } },
        {
    selector: "edge.lin-ripple",
    style: { display: "element", "line-color": str(S, "lin.ripple"), "target-arrow-color": str(S, "lin.ripple"), opacity: 0.95, "z-index": 9, "transition-property": "opacity", "transition-duration": 0.5 },
        },
        { selector: "edge.lin-ripple.blink-on", style: { opacity: 0.3 } },
        { selector: ".faded", style: { opacity: 0.1 } },
        { selector: "edge.hl", style: { opacity: 0.95, "z-index": 10, label: on(S, "map.counts") ? "data(count)" : "", "font-size": 9, color: "#c8c8d0", "text-background-color": "#0a0a0c", "text-background-opacity": 0.8, "text-background-padding": "2px" } },
  ] as cytoscape.StylesheetJsonBlock[];
}

export default function MapView({ client, revision, repo, graph, statusByPath, selected, liveEdits, onSelect, onOpen, onNav }: Props) {
  const nav = onNav ?? ((n: Nav) => onOpen(n.path));
  const [menu, setMenu] = useState<Menu | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  const box = useRef<HTMLDivElement>(null);
  const cy = useRef<Core | null>(null);
  const { heat } = useLens();
  const [scope, setScope] = useState<string>(ROOT);
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const [picked, setPicked] = useState<string | null>(null);
  // Lineage: step through commits; what each changed blinks, and so do the
  // links that carry it to the code that uses it.
  const [lineage, setLineage] = useState(false);
  const S = useSettings();
  const logosReady = useLogos();
  const [log, setLog] = useState<LogEntry[] | null>(null);
  const [at, setAt] = useState(0);
  // Full reports (files, symbols) fetched per commit as you step.
  const [reports, setReports] = useState<Map<string, LogEntry>>(new Map());
  const known = useRef(reports);
  known.current = reports;
  useEffect(() => {
    if (!lineage) return;
    let gone = false;
    setReports(new Map());
    client
      .history(2000)
      .then((r) => !gone && setLog(r.changes))
      .catch(() => !gone && setLog([]));
    return () => {
      gone = true;
    };
  }, [lineage, client, revision]);
  const idx = log && log.length ? Math.min(at, log.length - 1) : 0;
  // Step through one agent's commits ("" = all, "-" = none).
  const [who, setWho] = useState("");
  const agentsAt = useMemo(() => (log ?? []).map((l) => agentsOf(l.change)), [log]);
  // Brands with how many commits each, and every model name seen per brand.
  const allAgents = useMemo(() => {
    const n = new Map<string, { count: number; names: Set<string> }>();
    for (const l of agentsAt)
      for (const k of new Set(l.map(brandKey))) {
        const x = n.get(k) ?? { count: 0, names: new Set() };
        x.count++;
        n.set(k, x);
      }
    for (const l of agentsAt) for (const a of l) n.get(brandKey(a))?.names.add(a);
    return [...n.entries()].sort((x, y) => y[1].count - x[1].count);
  }, [agentsAt]);
  const shownIdx = useMemo(
    () => (log ?? []).map((_, i) => i).filter((i) => who === "" || (who === "-" ? agentsAt[i].length === 0 : agentsAt[i].some((a) => brandKey(a) === who))),
    [log, agentsAt, who],
  );
  const older = () => setAt((i) => shownIdx.find((j) => j > i) ?? i);
  const newer = () => setAt((i) => [...shownIdx].reverse().find((j) => j < i) ?? i);
  const pickWho = (w: string) => {
    setWho(w);
    const keep = (log ?? []).map((_, i) => i).filter((i) => w === "" || (w === "-" ? agentsAt[i].length === 0 : agentsAt[i].some((a) => brandKey(a) === w)));
    if (keep.length && !keep.includes(idx)) setAt(keep.find((j) => j >= idx) ?? keep[keep.length - 1]);
  };
  useEffect(() => {
    if (!lineage || !log || !log.length) return;
    let gone = false;
    // This one first, then its neighbours so stepping feels instant.
    (async () => {
      for (const i of [idx, idx + 1, idx - 1]) {
        if (gone || i < 0 || i >= log.length || known.current.has(log[i].id)) continue;
        const r = await client.report(i).catch(() => null);
        if (!gone && r) setReports((m) => new Map(m).set(r.id, r));
      }
    })();
    return () => {
      gone = true;
    };
  }, [lineage, log, idx, client]);
  const entry = lineage && log && log.length ? (reports.get(log[idx].id) ?? null) : null;
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const impact = useMemo(() => (entry ? impactOf(graph, entry) : null), [entry, graph.edges]);
  const linLogos = useMemo(
    () => (entry && S["lin.logos"] === true ? agentsOf(entry.change, entry.agents).map(logoData).filter((x): x is string => !!x) : []),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [entry, logosReady, S["lin.logos"]],
  );
  // A relation view: two ends and every link between them.
  const [pair, setPair] = useState<{ a: Side; b: Side } | null>(null);
  // The 3D planetary view, with this as its sun.
  const [system, setSystem] = useState<Side | null>(null);
  const settingsRef = useRef(S);
  settingsRef.current = S;
  const mapKey = slice(S, "map.") + slice(S, "lin.");
  const cardSize = num(S, "map.size");
  const art = on(S, "map.art");
  const showPair = (a: Side, b: Side) => {
    setPicked(null);
    setPair({ a, b });
  };
  const go = (s: string, o: ReadonlySet<string> = new Set()) => {
    setScope(s);
    setOpen(o);
  };
  const toggle = (id: string) => setOpen((o) => (o.has(id) ? closeIn(o, id) : new Set(o).add(id)));
  const handlers = useRef({ onSelect, onOpen, toggle, setPicked, edgeTap: (() => {}) as (id: string) => void, edgeMenu: (() => {}) as (id: string, x: number, y: number) => void, nodeMenu: (() => {}) as (id: string, x: number, y: number) => void, narrow: ((): boolean => false) as (id: string) => boolean });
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
    edgeMenu: (id: string, x: number, y: number) => {
      const e = level.edges.find((q) => q.id === id);
      if (!e) return;
      const isFile = (p: string) => graph.files.some((f) => f.path === p);
      const items: MenuItem[] = [];
      if (isFile(e.from) && isFile(e.to)) {
        const ge = graph.edges.filter((q) => q.from === e.from && q.to === e.to).sort((p, q) => (q.kind === "call" ? 1 : 0) - (p.kind === "call" ? 1 : 0))[0];
        items.push(...relationItems(graph, { kind: ge?.kind ?? "import", from: e.from, to: e.to, fromSymbol: ge?.from_symbol, toSymbol: ge?.to_symbol, line: ge?.line }, nav));
      }
      items.push({ label: "List every relation between them", run: () => handlers.current.edgeTap(id) });
      setMenu({ x, y, title: `${e.from.split("/").pop()} → ${e.to.split("/").pop()}`, items });
    },
    nodeMenu: (id: string, x: number, y: number) => {
      const f = graph.files.find((q) => q.path === id);
      if (!f) return;
      const apis = f.symbols.filter((q) => q.visibility === "public").slice(0, 8);
      setMenu({ x, y, title: f.path, items: [{ label: `Open ${f.path.split("/").pop()}`, run: () => nav({ path: f.path }) }, ...apis.map((q) => ({ label: `Open locked in ${q.name}`, hint: q.kind, run: () => nav({ path: f.path, symbol: q.path, lock: true }) }))] });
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
          data: { id: n.id, label: n.label, color: nodeColor(n), kind: n.kind, w: (n.kind === "file" ? 20 : 30) * cardSize, h: (n.kind === "file" ? 20 : 24) * cardSize, img: art ? cardArt(n.kind, nodeColor(n), n.kind === "file" ? 20 : 30, n.kind === "file" ? 20 : 24) : undefined },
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
      const w = (n.kind === "file" ? 28 + 30 * scale : 84 + 70 * scale) * cardSize;
      const h = n.kind === "file" ? w : (46 + 26 * scale) * cardSize;
      els.push({
        data: { id: n.id, label: nodeLabel(n), color: nodeColor(n), kind: n.kind, w, h, img: art ? cardArt(n.kind, nodeColor(n), w, h) : undefined },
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
  }, [level, pv, cardSize, art]);

  useEffect(() => {
    if (!box.current) return;
    const c = cytoscape({
      container: box.current,
      elements,
      wheelSensitivity: num(settingsRef.current, "map.wheel"),
      minZoom: 0.08,
      maxZoom: num(settingsRef.current, "map.maxZoom"),
      textureOnViewport: true,
      hideEdgesOnViewport: elements.length > 400,
      style: mapStyle(settingsRef.current),
      layout: { name: "preset", fit: true, padding: 40 },
    });
    c.on("tap", "node", (e) => {
      const id: string = e.target.id();
      if (e.target.hasClass("file")) handlers.current.onSelect(id);
      handlers.current.setPicked(id);
      // Too small to read: bring it close.
      const w = e.target.renderedWidth();
      if (w < 30) c.animate({ center: { eles: e.target }, zoom: Math.min(c.maxZoom(), c.zoom() * Math.min(5, 46 / Math.max(w, 4))) }, { duration: 280 });
    });
    // Double-click empty space zooms in there; with Shift, out.
    c.on("dbltap", (e) => {
      if (e.target !== c) return;
      const f = e.originalEvent && (e.originalEvent as MouseEvent).shiftKey ? 0.5 : 2.2;
      c.animate({ zoom: { level: Math.max(c.minZoom(), Math.min(c.maxZoom(), c.zoom() * f)), position: e.position } }, { duration: 260 });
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
    c.on("cxttap", "edge", (e) => {
      const oe = e.originalEvent as MouseEvent | undefined;
      if (oe) handlers.current.edgeMenu(e.target.id(), oe.clientX, oe.clientY);
    });
    c.on("cxttap", "node", (e) => {
      const oe = e.originalEvent as MouseEvent | undefined;
      if (oe) handlers.current.nodeMenu(e.target.id(), oe.clientX, oe.clientY);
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

  // Settings apply live.
  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.style(mapStyle(S));
    c.maxZoom(num(S, "map.maxZoom"));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mapKey]);

  // Status, live edits and heat, folded onto folders and groups.
  useEffect(() => {
    const c = cy.current;
    if (!c) return;
    c.batch(() => {
      const logos = entry && on(S, "lin.logos") ? agentsOf(entry.change, entry.agents).map(logoData).filter((x): x is string => !!x) : [];
      const owner = new Map<string, string>();
      for (const n of view.nodes) for (const p of n.paths) owner.set(p, n.id);
      const rippled = new Set<string>();
      for (const r of impact?.ripple ?? []) {
        const a = owner.get(r.from);
        const b = owner.get(r.to);
        if (a && b && a !== b) rippled.add(`${a}>${b}`);
      }
      c.edges().forEach((e) => {
        e.toggleClass("lin-ripple", rippled.has(e.id()));
        e.toggleClass("lin-dim", !!impact && !rippled.has(e.id()));
      });
      for (const n of view.nodes) {
        const el = c.getElementById(n.id);
        if (el.empty()) continue;
        const ch = !!impact && n.paths.some((p) => impact.changed.has(p));
        const hit = !!impact && !ch && n.paths.some((p) => impact.hits.has(p));
        el.toggleClass("lin-changed", ch);
        // Who made the change: their logos on the card.
        if (el.data("base") === undefined) el.data("base", el.data("img"));
        if (art) el.data("img", ch && logos.length ? cardArt(el.data("kind") as ArtKind, el.data("color"), el.data("w"), el.data("h"), logos) : el.data("base"));
        el.toggleClass("lin-hit", hit);
        el.toggleClass("lin-dim", !!impact && !ch && !hit);
        if (impact) {
          el.removeClass("changed live hot cold");
          continue;
        }
        el.toggleClass("changed", n.paths.some((p) => statusByPath.has(p)));
        el.toggleClass("live", n.paths.some((p) => liveEdits.has(p)));
        const h = heat ? Math.max(-1, ...n.paths.map((p) => heat.get(p)?.heat ?? -1)) : -1;
        el.data("heat", h >= 0 ? heatColor(h) : undefined);
        el.toggleClass("hot", h >= 0);
        el.toggleClass("cold", !!heat && h < 0);
      }
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [statusByPath, liveEdits, heat, view, elements, impact, logosReady, S]);

  // The blink.
  useEffect(() => {
    if (!impact || !on(S, "lin.blinkOn")) return;
    const t = window.setInterval(() => cy.current?.elements(".lin-changed, .lin-ripple").toggleClass("blink-on"), num(S, "lin.blink"));
    return () => window.clearInterval(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [impact, mapKey]);

  // Zoom by buttons and keys (+, -, 0 to fit).
  const zoomBy = (f: number) => {
    const c = cy.current;
    if (!c) return;
    c.animate(
      { zoom: { level: Math.max(c.minZoom(), Math.min(c.maxZoom(), c.zoom() * f)), renderedPosition: { x: c.width() / 2, y: c.height() / 2 } } },
      { duration: 220 },
    );
  };
  const fit = () => cy.current?.animate({ fit: { eles: cy.current.elements(), padding: 40 } }, { duration: 260 });
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      if (["INPUT", "TEXTAREA", "SELECT"].includes(t.tagName) || t.isContentEditable || e.ctrlKey || e.metaKey || e.altKey) return;
      if (!box.current || box.current.offsetParent === null) return;
      if (e.key === "+" || e.key === "=") zoomBy(1.6);
      else if (e.key === "-" || e.key === "_") zoomBy(1 / 1.6);
      else if (e.key === "0") fit();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // Arrow keys step through commits.
  useEffect(() => {
    if (!lineage) return;
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      if (["INPUT", "TEXTAREA", "SELECT"].includes(t.tagName) || t.isContentEditable) return;
      if (e.key === "ArrowLeft") older();
      if (e.key === "ArrowRight") newer();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [lineage, shownIdx]);

  // Open the map down to what the commit changed and what it reaches.
  const showImpact = () => {
    if (!impact) return;
    const want = [...impact.changed, ...[...impact.hits.entries()].sort((x, y) => y[1] - x[1]).map(([p]) => p)].filter((p) =>
      graph.files.some((f) => f.path === p),
    );
    let o: ReadonlySet<string> = new Set();
    for (const p of want.slice(0, 16)) o = expandTowards(graph, ROOT, o, p);
    setPair(null);
    setPicked(null);
    go(ROOT, o);
  };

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
      <div className="map-zoom" style={pv ? { right: 436 } : undefined}>
        <button onClick={() => zoomBy(1.6)} title="zoom in (+, or double-click empty space)">+</button>
        <button onClick={() => zoomBy(1 / 1.6)} title="zoom out (-, or Shift+double-click)">−</button>
        <button onClick={fit} title="fit everything (0)">⤢</button>
      </div>
      {pv && (
        <nav className="map-crumbs">
          <button onClick={() => { setPicked(null); setPair(null); }}>‹ back to map</button>
          <button className={`lin-toggle${lineage ? " here" : ""}`} onClick={() => setLineage((v) => !v)}>
            ⟲ lineage
          </button>
          <button onClick={() => setSystem(pv.a)} title={`${pv.a.label} as the sun of a 3D system`}>
            ◍ 3D
          </button>
          <b className="pair-title">
            {pv.a.label} ⇄ {pv.b.label}
          </b>
          <em>
            {pv.nodes.length} files · {pv.edges.length} file links · {pv.relations.length} links
          </em>
        </nav>
      )}
      {pv && <PairPanel pv={pv} focus={focus} onPick={setPicked} onOpen={onOpen} onMenu={(r, x, y) => setMenu({ x, y, items: relationItems(graph, r, nav) })} />}
      {menu && <ContextMenu menu={menu} onClose={closeMenu} />}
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
        <button className={`lin-toggle${lineage ? " here" : ""}`} onClick={() => setLineage((v) => !v)} title="step through commits on the map">
          ⟲ lineage
        </button>
        <button
          className="lin-toggle"
          onClick={() => setSystem({ id: WHOLE, label: repo ?? "repository", paths: graph.files.map((f) => f.path) })}
          title="the whole repository in 3D: top folders orbit, every relation between them"
        >
          ◍ 3D
        </button>
        <em>
          {level.nodes.length} item{level.nodes.length === 1 ? "" : "s"}
          {level.edges.some((e) => !e.major) ? ` · strongest ${level.edges.filter((e) => e.major).length} of ${level.totalEdges} links` : ` · ${level.totalEdges} links`}
        </em>
      </nav>
      {lineage && (
        <div className="lineage">
          {!log && <span>Loading history…</span>}
          {log && log.length === 0 && <span>No commits yet.</span>}
          {log && log.length > 0 && (
            <>
              <div className="lin-row">
                {allAgents.length > 0 && (
                  <div className="lin-who" title="step through one agent's commits">
                    <button className={who === "" ? "on" : ""} onClick={() => pickWho("")}>
                      all
                    </button>
                    {allAgents.map(([k, x]) => {
                      const any = [...x.names][0];
                      return (
                        <button key={k} className={who === k ? "on" : ""} onClick={() => pickWho(k)} title={`${[...x.names].join(", ")}: ${x.count} commits`}>
                          <AgentLogo agent={any} size={16} label={[...x.names].join(", ")} />
                          <em>{x.count}</em>
                        </button>
                      );
                    })}
                    <button className={who === "-" ? "on" : ""} onClick={() => pickWho("-")} title="commits with no agent">
                      ∅
                    </button>
                  </div>
                )}
                <button onClick={older} disabled={!shownIdx.some((j) => j > idx)} title="older (←)">
                  ‹
                </button>
                <select value={idx} onChange={(e) => setAt(Number(e.target.value))}>
                  {(shownIdx.includes(idx) ? shownIdx : [idx, ...shownIdx].sort((x, y) => x - y)).map((i) => (
                    <option key={log[i].id} value={i}>
                      {shortId(log[i].id)} · {log[i].change.message.split("\n")[0].slice(0, 70)}
                    </option>
                  ))}
                </select>
                <button onClick={newer} disabled={!shownIdx.some((j) => j < idx)} title="newer (→)">
                  ›
                </button>
                <span className="lin-pos">
                  {log.length - idx} / {log.length}
                </span>
                <button onClick={() => setLineage(false)} title="close">
                  ×
                </button>
              </div>
              {!entry || !impact ? (
                <div className="lin-meta">Reading {shortId(log[idx].id)}…</div>
              ) : (
                <>
              <div className="lin-meta">
                {agentsOf(entry.change, entry.agents).map((a) => (
                  <span key={a} className="lin-agent">
                    <AgentLogo agent={a} size={18} label={`${a} worked on this change`} />
                  </span>
                ))}
                {entry.change.author} · {when(entry.change.timestamp)}
                {entry.change.intent && <i> — {entry.change.intent}</i>}
              </div>
              <div className="lin-sum">
                <span className="lin-c">● {impact.changed.size} file{impact.changed.size === 1 ? "" : "s"} changed</span>
                <span className="lin-h">◎ {impact.hits.size} more use{impact.hits.size === 1 ? "s" : ""} what changed</span>
                <span>{impact.ripple.length} link{impact.ripple.length === 1 ? "" : "s"} carry it</span>
                <button onClick={showImpact}>open on map</button>
              </div>
              {impact.hits.size > 0 && (
                <div className="lin-hits">
                  {[...impact.hits.entries()]
                    .sort((x, y) => y[1] - x[1])
                    .slice(0, 10)
                    .map(([p, n]) => (
                      <button key={p} title={`${n} link(s) into this commit's changes`} onClick={() => onSelect(p)}>
                        {p} <em>{n}</em>
                      </button>
                    ))}
                </div>
              )}
                </>
              )}
            </>
          )}
        </div>
      )}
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
            <button onClick={() => setSystem(sideOf(info))} title="this as the sun of a 3D system: its APIs inside, what it talks to in orbit">
              ◍ 3D system
            </button>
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
      <div className="map-hint">{pv ? "click a file or line: its links · double-click empty space: zoom in (Shift: out) · + − 0" : "top: code that uses what is below · click a node: links · click a link: everything between its ends · double-click: expand in place · double-click empty space: zoom · + − 0"}</div>
      {system && (
        <Suspense fallback={<div className="sys sys-loading">Loading 3D…</div>}>
          <System3D
            graph={graph}
            sun={system}
            onClose={() => setSystem(null)}
            onOpen={onOpen}
            onNav={nav}
            onFocus={setSystem}
            impact={impact}
            logos={linLogos}
            liveEdits={liveEdits}
            lineage={lineage}
            onLineage={() => setLineage((v) => !v)}
          />
        </Suspense>
      )}
    </>
  );
}

/** Every link of a relation view, by file pair; click one to light it up. */
function PairPanel({ pv, focus, onPick, onOpen, onMenu }: { pv: PairView; focus: string | null; onPick: (id: string | null) => void; onOpen: (path: string) => void; onMenu: (r: Rel, x: number, y: number) => void }) {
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
            <div
              key={i}
              className={`pair-rel ${r.kind}${r.guess ? " guess" : ""}`}
              title="right-click: open caller and callee side by side"
              onContextMenu={(e) => {
                e.preventDefault();
                onMenu({ kind: r.kind, from: r.from, to: r.to, fromSymbol: r.fromSymbol, toSymbol: r.toSymbol, line: r.line }, e.clientX, e.clientY);
              }}
            >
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
