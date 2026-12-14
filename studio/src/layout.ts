// Where the side panels live: three docks (left, right, bottom) around the
// main view, each holding panels as tabs, sized by dragging their edge.
// Saved in localStorage so the window opens as you left it.

export type PanelId = "files" | "inspector" | "symbols";
export type DockId = "left" | "right" | "bottom";

export interface Layout {
  docks: Record<DockId, PanelId[]>;
  /** The panel shown in each dock. */
  active: Record<DockId, PanelId | null>;
  /** Width (left, right) or height (bottom) in pixels. */
  size: Record<DockId, number>;
  hidden: PanelId[];
  /** Panels in a window of their own (another monitor, say). */
  floating: PanelId[];
}

export const PANELS: Record<PanelId, { title: string; tip: string; home: DockId }> = {
  files: { title: "Files", tip: "The files of the repository, and the commit box", home: "left" },
  inspector: { title: "Inspector", tip: "Returns, callers, callees, symbols used and references of the function at the cursor", home: "right" },
  symbols: { title: "Symbols", tip: "Every definition in this file", home: "right" },
};

export const DOCK_LABEL: Record<DockId, string> = { left: "left", right: "right", bottom: "bottom" };

const DEFAULT: Layout = {
  docks: { left: ["files"], right: ["inspector", "symbols"], bottom: [] },
  active: { left: "files", right: "inspector", bottom: null },
  size: { left: 260, right: 340, bottom: 240 },
  hidden: [],
  floating: [],
};

const KEY = "hacx.layout.v1";
const ALL: PanelId[] = ["files", "inspector", "symbols"];

export function loadLayout(): Layout {
  try {
    const l = JSON.parse(localStorage.getItem(KEY) ?? "") as Layout;
    // Every panel exactly once, in a dock or hidden.
    const seen = new Set<PanelId>();
    const clean = (ids: unknown): PanelId[] =>
      (Array.isArray(ids) ? ids : []).filter((x): x is PanelId => ALL.includes(x as PanelId) && !seen.has(x as PanelId) && (seen.add(x as PanelId), true));
    const docks = { left: clean(l.docks?.left), right: clean(l.docks?.right), bottom: clean(l.docks?.bottom) };
    const hidden = clean(l.hidden);
    const floating = clean(l.floating);
    for (const p of ALL) if (!seen.has(p)) docks[PANELS[p].home].push(p);
    const pick = (d: DockId) => (l.active?.[d] && docks[d].includes(l.active[d]!) ? l.active[d]! : (docks[d][0] ?? null));
    const num = (v: unknown, def: number) => (typeof v === "number" && v >= 120 && v <= 2000 ? v : def);
    return {
      docks,
      active: { left: pick("left"), right: pick("right"), bottom: pick("bottom") },
      size: { left: num(l.size?.left, DEFAULT.size.left), right: num(l.size?.right, DEFAULT.size.right), bottom: num(l.size?.bottom, DEFAULT.size.bottom) },
      hidden,
      floating,
    };
  } catch {
    return structuredClone(DEFAULT);
  }
}

export const saveLayout = (l: Layout) => localStorage.setItem(KEY, JSON.stringify(l));
export const defaultLayout = (): Layout => structuredClone(DEFAULT);

function without(l: Layout, id: PanelId): Layout {
  const docks = { left: l.docks.left.filter((p) => p !== id), right: l.docks.right.filter((p) => p !== id), bottom: l.docks.bottom.filter((p) => p !== id) };
  const active = { ...l.active };
  for (const d of ["left", "right", "bottom"] as DockId[]) if (active[d] === id) active[d] = docks[d][0] ?? null;
  return { ...l, docks, active, hidden: l.hidden.filter((p) => p !== id), floating: l.floating.filter((p) => p !== id) };
}

/** Put a panel in a dock (at `index`, default last) and show it there. */
export function movePanel(l: Layout, id: PanelId, dock: DockId, index?: number): Layout {
  const n = without(l, id);
  const list = [...n.docks[dock]];
  list.splice(index ?? list.length, 0, id);
  return { ...n, docks: { ...n.docks, [dock]: list }, active: { ...n.active, [dock]: id } };
}

export const hidePanel = (l: Layout, id: PanelId): Layout => {
  const n = without(l, id);
  return { ...n, hidden: [...n.hidden, id] };
};

/** Take a panel out of the docks into its own window. */
export const floatPanel = (l: Layout, id: PanelId): Layout => {
  const n = without(l, id);
  return { ...n, floating: [...n.floating, id] };
};

/** Show a panel: bring it to the front of its dock, or back to its home dock if hidden. */
export function showPanel(l: Layout, id: PanelId): Layout {
  const dock = (["left", "right", "bottom"] as DockId[]).find((d) => l.docks[d].includes(id));
  if (dock) return { ...l, active: { ...l.active, [dock]: id } };
  if (l.floating.includes(id)) return l;
  return movePanel(l, id, PANELS[id].home);
}

export const dockOf = (l: Layout, id: PanelId): DockId | null => (["left", "right", "bottom"] as DockId[]).find((d) => l.docks[d].includes(id)) ?? null;
