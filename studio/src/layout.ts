// Where every panel lives: the main window's three docks (left, right,
// bottom) and any number of extra windows (one per monitor, say). A window
// holds panels as tabs and, if it is an editor window, its own code tabs.
// The main window owns this layout, saves it in localStorage and tells the
// other windows; they ask it for every change (an `Op`).

export type PanelId = "files" | "inspector" | "symbols" | "map" | "history" | "org";
export type DockId = "left" | "right" | "bottom";
export const DOCKS: DockId[] = ["left", "right", "bottom"];

/** An extra window. */
export interface Win {
  id: string;
  panels: PanelId[];
  active: PanelId | null;
  /** Has an editor (code tabs) besides its panels. */
  editor: boolean;
  /** Width of its panel dock, beside an editor. */
  side: number;
}

export interface Layout {
  docks: Record<DockId, PanelId[]>;
  /** The panel shown in each dock. */
  active: Record<DockId, PanelId | null>;
  /** Width (left, right) or height (bottom) in pixels. */
  size: Record<DockId, number>;
  hidden: PanelId[];
  windows: Win[];
}

/** Where a panel can go. */
export type Spot = { k: "dock"; dock: DockId } | { k: "win"; win: string };

/** A change to the layout; any window may ask the main window for one. */
export type Op =
  | { k: "move"; panel: PanelId; to: Spot; index?: number }
  | { k: "activate"; panel: PanelId }
  | { k: "hide"; panel: PanelId }
  /** Into a new window at screen position x, y (a drag let go outside every window). */
  | { k: "tear"; panel: PanelId; x?: number; y?: number }
  /** A new editor window, with these places as its tabs. */
  | { k: "editor"; x?: number; y?: number; id?: string }
  | { k: "close-window"; win: string }
  | { k: "side"; win: string; width: number }
  | { k: "size"; dock: DockId; size: number }
  | { k: "reset" };

export const PANELS: Record<PanelId, { title: string; tip: string; home: DockId | null; size: [number, number] }> = {
  files: { title: "Files", tip: "The files of the repository, and the commit box", home: "left", size: [380, 800] },
  inspector: { title: "Inspector", tip: "Returns, callers, callees, symbols used and references of the function at the cursor", home: "right", size: [420, 860] },
  symbols: { title: "Symbols", tip: "Every definition in this file", home: "right", size: [380, 760] },
  map: { title: "Map", tip: "The code map (2D and 3D)", home: null, size: [1100, 800] },
  history: { title: "History", tip: "Commits, branches, tags and checkpoints", home: null, size: [1000, 800] },
  org: { title: "Org", tip: "Your team and agents, live", home: null, size: [900, 760] },
};
export const ALL_PANELS = Object.keys(PANELS) as PanelId[];

export const DOCK_LABEL: Record<DockId, string> = { left: "left", right: "right", bottom: "bottom" };

const DEFAULT: Layout = {
  docks: { left: ["files"], right: ["inspector", "symbols"], bottom: [] },
  active: { left: "files", right: "inspector", bottom: null },
  size: { left: 260, right: 340, bottom: 240 },
  hidden: ["map", "history", "org"],
  windows: [],
};

const KEY = "hacx.layout.v2";

export const newWinId = () => `w${Date.now().toString(36)}${Math.random().toString(36).slice(2, 5)}`;

export function loadLayout(): Layout {
  try {
    const l = JSON.parse(localStorage.getItem(KEY) ?? "") as Partial<Layout>;
    // Every panel exactly once: in a dock, a window, or hidden.
    const seen = new Set<PanelId>();
    const clean = (ids: unknown): PanelId[] =>
      (Array.isArray(ids) ? ids : []).filter((x): x is PanelId => ALL_PANELS.includes(x as PanelId) && !seen.has(x as PanelId) && (seen.add(x as PanelId), true));
    const docks = { left: clean(l.docks?.left), right: clean(l.docks?.right), bottom: clean(l.docks?.bottom) };
    const windows: Win[] = (Array.isArray(l.windows) ? l.windows : [])
      .filter((w) => w && typeof w.id === "string" && /^[a-z0-9]+$/i.test(w.id))
      .map((w) => {
        const panels = clean(w.panels);
        return { id: w.id, panels, active: panels.includes(w.active as PanelId) ? (w.active as PanelId) : (panels[0] ?? null), editor: !!w.editor, side: num(w.side, 340) };
      })
      .filter((w) => w.editor || w.panels.length);
    const hidden = clean(l.hidden);
    for (const p of ALL_PANELS) if (!seen.has(p)) (PANELS[p].home ? docks[PANELS[p].home!] : hidden).push(p);
    const pick = (d: DockId) => (l.active?.[d] && docks[d].includes(l.active[d]!) ? l.active[d]! : (docks[d][0] ?? null));
    return {
      docks,
      active: { left: pick("left"), right: pick("right"), bottom: pick("bottom") },
      size: { left: num(l.size?.left, DEFAULT.size.left), right: num(l.size?.right, DEFAULT.size.right), bottom: num(l.size?.bottom, DEFAULT.size.bottom) },
      hidden,
      windows,
    };
  } catch {
    return structuredClone(DEFAULT);
  }
}

function num(v: unknown, def: number) {
  return typeof v === "number" && v >= 120 && v <= 3000 ? v : def;
}

export const saveLayout = (l: Layout) => localStorage.setItem(KEY, JSON.stringify(l));
export const defaultLayout = (): Layout => structuredClone(DEFAULT);

/** Where a panel is now (null: hidden). */
export function spotOf(l: Layout, id: PanelId): Spot | null {
  const d = DOCKS.find((d) => l.docks[d].includes(id));
  if (d) return { k: "dock", dock: d };
  const w = l.windows.find((w) => w.panels.includes(id));
  return w ? { k: "win", win: w.id } : null;
}

export const dockOf = (l: Layout, id: PanelId): DockId | null => {
  const s = spotOf(l, id);
  return s?.k === "dock" ? s.dock : null;
};

function without(l: Layout, id: PanelId): Layout {
  const docks = { left: l.docks.left.filter((p) => p !== id), right: l.docks.right.filter((p) => p !== id), bottom: l.docks.bottom.filter((p) => p !== id) };
  const active = { ...l.active };
  for (const d of DOCKS) if (active[d] === id) active[d] = docks[d][0] ?? null;
  const windows = l.windows.map((w) => {
    if (!w.panels.includes(id)) return w;
    const panels = w.panels.filter((p) => p !== id);
    return { ...w, panels, active: w.active === id ? (panels[0] ?? null) : w.active };
  });
  return { ...l, docks, active, windows, hidden: l.hidden.filter((p) => p !== id) };
}

/** Windows left with nothing to show close. */
const prune = (l: Layout): Layout => ({ ...l, windows: l.windows.filter((w) => w.editor || w.panels.length) });

function put(l: Layout, id: PanelId, to: Spot, index?: number): Layout {
  const n = without(l, id);
  if (to.k === "dock") {
    const list = [...n.docks[to.dock]];
    list.splice(index ?? list.length, 0, id);
    return prune({ ...n, docks: { ...n.docks, [to.dock]: list }, active: { ...n.active, [to.dock]: id } });
  }
  if (!n.windows.some((w) => w.id === to.win)) return l;
  return prune({
    ...n,
    windows: n.windows.map((w) => {
      if (w.id !== to.win) return w;
      const panels = [...w.panels];
      panels.splice(index ?? panels.length, 0, id);
      return { ...w, panels, active: id };
    }),
  });
}

/** Back where it belongs when its window closes: its home dock, or hidden. */
function home(l: Layout, id: PanelId): Layout {
  const h = PANELS[id].home;
  return h ? put(l, id, { k: "dock", dock: h }) : { ...without(l, id), hidden: [...without(l, id).hidden, id] };
}

/**
 * Apply an op. `opened` gets each window the op creates (to open it on screen).
 */
export function apply(l: Layout, op: Op, opened?: (w: Win, x?: number, y?: number) => void): Layout {
  switch (op.k) {
    case "move":
      return put(l, op.panel, op.to, op.index);
    case "activate": {
      const s = spotOf(l, op.panel);
      // A hidden panel comes back to its home dock, or (Map, History, Org) in a window of its own.
      if (!s) return PANELS[op.panel].home ? home(l, op.panel) : apply(l, { k: "tear", panel: op.panel }, opened);
      if (s.k === "dock") return { ...l, active: { ...l.active, [s.dock]: op.panel } };
      return { ...l, windows: l.windows.map((w) => (w.id === s.win ? { ...w, active: op.panel } : w)) };
    }
    case "hide": {
      const n = without(l, op.panel);
      return prune({ ...n, hidden: [...n.hidden, op.panel] });
    }
    case "tear": {
      const w: Win = { id: newWinId(), panels: [], active: null, editor: false, side: 340 };
      const n = put({ ...l, windows: [...l.windows, w] }, op.panel, { k: "win", win: w.id });
      opened?.(n.windows.find((x) => x.id === w.id)!, op.x, op.y);
      return n;
    }
    case "editor": {
      const w: Win = { id: op.id ?? newWinId(), panels: [], active: null, editor: true, side: 340 };
      opened?.(w, op.x, op.y);
      return { ...l, windows: [...l.windows, w] };
    }
    case "close-window": {
      const w = l.windows.find((x) => x.id === op.win);
      if (!w) return l;
      let n: Layout = { ...l, windows: l.windows.filter((x) => x.id !== op.win) };
      for (const p of w.panels) n = home(n, p);
      return n;
    }
    case "side":
      return { ...l, windows: l.windows.map((w) => (w.id === op.win ? { ...w, side: Math.max(200, Math.min(1400, op.width)) } : w)) };
    case "size":
      return { ...l, size: { ...l.size, [op.dock]: Math.max(160, Math.min(op.dock === "bottom" ? 800 : 900, op.size)) } };
    case "reset":
      return defaultLayout();
  }
}
