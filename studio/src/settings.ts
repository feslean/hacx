// Every customizable look and behaviour of Studio, described once: the
// settings panel is drawn from this list, values persist in localStorage, and
// the theme part is applied as CSS variables.
import { useSyncExternalStore } from "react";
import { inTauri } from "./connect";

type Base = { key: string; section: Section; label: string; hint?: string };
export type Def =
  | (Base & { type: "color"; def: string; css?: string })
  | (Base & { type: "number"; def: number; min: number; max: number; step: number; css?: string; unit?: string })
  | (Base & { type: "bool"; def: boolean })
  | (Base & { type: "select"; def: string; options: [string, string][] })
  | (Base & { type: "text"; def: string; css?: string });

export const SECTIONS = ["Transparency", "Theme", "Text", "Map cards", "Map links", "Lineage", "3D spheres", "3D moons", "3D motion", "3D relations", "3D scene", "3D limits"] as const;
export type Section = (typeof SECTIONS)[number];

const c = (section: Section, key: string, label: string, def: string, css?: string, hint?: string): Def => ({ type: "color", section, key, label, def, css, hint });
const n = (section: Section, key: string, label: string, def: number, min: number, max: number, step: number, extra: { css?: string; unit?: string; hint?: string } = {}): Def => ({
  type: "number",
  section,
  key,
  label,
  def,
  min,
  max,
  step,
  ...extra,
});
const b = (section: Section, key: string, label: string, def: boolean, hint?: string): Def => ({ type: "bool", section, key, label, def, hint });

export const DEFS: Def[] = [
  // Transparency: every surface, down to the app window itself.
  n("Transparency", "ui.winAlpha", "Window", 1, 0.05, 1, 0.01, { hint: "below 1 the desktop shows through the app window" }),
  n("Transparency", "ui.panelAlpha", "Side panels and bars", 1, 0, 1, 0.01),
  n("Transparency", "ui.popAlpha", "Cards, popups and menus", 0.92, 0.05, 1, 0.01),
  n("Transparency", "ui.lineAlpha", "Borders", 1, 0, 1, 0.01),
  n("Transparency", "ui.textAlpha", "Text", 1, 0.2, 1, 0.01),
  n("Transparency", "ui.settingsAlpha", "This settings panel", 0.94, 0.2, 1, 0.01),
  n("Transparency", "map.bgAlpha", "Map background", 1, 0, 1, 0.01),
  n("Transparency", "map.nodeOpacity", "Map cards", 0.96, 0, 1, 0.01),
  n("Transparency", "map.labelAlpha", "Map labels", 1, 0, 1, 0.01),
  n("Transparency", "map.edgeOpacity", "Map links", 0.35, 0.02, 1, 0.01),
  n("Transparency", "sys.bgAlpha", "3D background", 1, 0, 1, 0.01, { hint: "below 1 the desktop shows through behind the 3D view" }),
  n("Transparency", "sys.alpha", "3D spheres", 1, 0, 2, 0.02, { unit: "×" }),
  n("Transparency", "sys.moonAlpha", "3D moons", 1, 0, 1, 0.01),
  n("Transparency", "sys.linkOpacity", "3D arcs", 1, 0, 3, 0.05, { unit: "×" }),
  n("Transparency", "sys.pulseAlpha", "3D pulses", 0.95, 0, 1, 0.01),
  n("Transparency", "sys.starAlpha", "3D stars", 1, 0, 1, 0.01),
  n("Transparency", "sys.labelAlpha", "3D labels", 1, 0, 1, 0.01),
  n("Transparency", "sys.panelAlpha", "3D side panel and legend", 0.96, 0.1, 1, 0.01),

  // Theme: the app's surfaces and semantic colors.
  c("Theme", "ui.bg", "Background", "#0a0a0c", "--bg"),
  c("Theme", "ui.panel", "Panels", "#0f0f13", "--panel"),
  c("Theme", "ui.panel2", "Raised panels", "#15151b", "--panel-2"),
  c("Theme", "ui.line", "Borders", "#22222b", "--line"),
  c("Theme", "ui.line2", "Strong borders", "#2e2e3a", "--line-2"),
  c("Theme", "ui.text", "Text", "#e8e8ee", "--text"),
  c("Theme", "ui.muted", "Muted text", "#8b8b99", "--muted"),
  c("Theme", "ui.faint", "Faint text", "#5a5a68", "--faint"),
  c("Theme", "ui.api", "Public API symbols", "#22d3ee", "--c-api"),
  c("Theme", "ui.nonapi", "Non-API symbols", "#fbbf24", "--c-nonapi"),
  c("Theme", "ui.internal", "Internal symbols", "#a78bfa", "--c-internal"),
  c("Theme", "ui.type", "Types", "#60a5fa", "--c-type"),
  c("Theme", "ui.macro", "Macros", "#4ade80", "--c-macro"),
  c("Theme", "ui.import", "Imports", "#3b82f6", "--c-import"),
  c("Theme", "ui.call", "Calls", "#f472b6", "--c-call"),
  c("Theme", "ui.live", "Live edits", "#fb923c", "--c-live"),
  c("Theme", "ui.added", "Added", "#4ade80", "--c-added"),
  c("Theme", "ui.modified", "Modified", "#fbbf24", "--c-modified"),
  c("Theme", "ui.removed", "Removed", "#f87171", "--c-removed"),
  n("Theme", "ui.zoom", "Interface scale", 1, 0.7, 1.6, 0.05, { unit: "×", hint: "scales the whole window" }),

  // Text.
  { type: "text", section: "Text", key: "ui.sans", label: "Interface font", def: `"Inter", "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif`, css: "--sans" },
  { type: "text", section: "Text", key: "ui.mono", label: "Code font", def: `"JetBrains Mono", "Cascadia Code", "Fira Code", Consolas, monospace`, css: "--mono" },
  n("Text", "ui.fontSize", "Interface text size", 13, 10, 18, 0.5, { css: "--ui-size", unit: "px" }),

  // The 2D map's cards.
  b("Map cards", "map.art", "Card art (gradient, glyph, accent)", true),
  c("Map cards", "map.nodeBg", "Card background", "#121219"),
  n("Map cards", "map.border", "Border width", 1.5, 0, 5, 0.25, { unit: "px" }),
  n("Map cards", "map.cornerDir", "Folder corner radius", 12, 0, 30, 1, { unit: "px" }),
  n("Map cards", "map.cornerFile", "File corner radius", 9, 0, 30, 1, { unit: "px" }),
  n("Map cards", "map.size", "Card size", 1, 0.6, 1.8, 0.05, { unit: "×" }),
  b("Map cards", "map.shadow", "Shadow under cards", true),
  c("Map cards", "map.label", "Label color", "#e4e4ec"),
  n("Map cards", "map.labelSize", "Folder label size", 12, 7, 22, 0.5, { unit: "px" }),
  n("Map cards", "map.fileLabelSize", "File label size", 10, 6, 20, 0.5, { unit: "px" }),
  c("Map cards", "map.changed", "Uncommitted change", "#fbbf24"),
  c("Map cards", "map.liveColor", "Live edit", "#fb923c"),
  c("Map cards", "map.focus", "Selected", "#ffffff"),
  n("Map cards", "map.wheel", "Mouse wheel zoom speed", 1, 0.1, 3, 0.1, { unit: "×" }),
  n("Map cards", "map.maxZoom", "Maximum zoom", 3, 1, 8, 0.5, { unit: "×" }),

  // The 2D map's links.
  c("Map links", "map.importColor", "Import links", "#3b82f6"),
  c("Map links", "map.callColor", "Call links", "#f472b6"),
  n("Map links", "map.edgeWidth", "Link thickness", 1, 0.3, 3, 0.1, { unit: "×" }),
  n("Map links", "map.arrow", "Arrow size", 0.8, 0, 2, 0.1, { unit: "×" }),
  b("Map links", "map.dashGuess", "Dash name-matched (guessed) links", true),
  b("Map links", "map.minor", "Show weak links too", false, "every link, not only the strongest"),
  b("Map links", "map.counts", "Show counts on highlighted links", true),

  // Lineage.
  c("Lineage", "lin.changed", "Changed outline", "#fbbf24"),
  c("Lineage", "lin.ripple", "Reach (ripple) color", "#f87171"),
  n("Lineage", "lin.blink", "Blink interval", 650, 150, 2000, 50, { unit: "ms" }),
  b("Lineage", "lin.blinkOn", "Blink at all", true),
  b("Lineage", "lin.logos", "Agent logos on changed cards", true),
  n("Lineage", "lin.dim", "Dim untouched cards to", 0.22, 0, 1, 0.02),

  // 3D: the glass spheres.
  { type: "select", section: "3D spheres", key: "sys.color", label: "Sphere colors", def: "folder", options: [["folder", "one per folder"], ["single", "one color"]] },
  c("3D spheres", "sys.single", "The one color", "#7c9cff"),
  n("3D spheres", "sys.fill", "Glass fill", 0.035, 0, 0.6, 0.005),
  n("3D spheres", "sys.rimPower", "Rim sharpness", 2.2, 0.5, 6, 0.1),
  n("3D spheres", "sys.rim", "Rim brightness", 0.8, 0, 2, 0.05),
  n("3D spheres", "sys.tint", "Body tint", 0.35, 0, 1.5, 0.05),
  n("3D spheres", "sys.spec", "Highlight", 0.5, 0, 1.5, 0.05),
  b("3D spheres", "sys.lat", "Latitude lines", true),
  n("3D spheres", "sys.latN", "Latitude line count", 9, 2, 30, 1),
  b("3D spheres", "sys.sweep", "Light sweep", true),
  n("3D spheres", "sys.sweepSpeed", "Sweep speed", 0.7, 0, 4, 0.1),
  n("3D spheres", "sys.glow", "Glow (halo) strength", 1, 0, 3, 0.05, { unit: "×" }),
  b("3D spheres", "sys.rings", "Tilted rings", true),
  n("3D spheres", "sys.ringOpacity", "Ring brightness", 1, 0, 3, 0.05, { unit: "×" }),
  n("3D spheres", "sys.sunSize", "Sun size", 1, 0.4, 2.5, 0.05, { unit: "×" }),
  n("3D spheres", "sys.planetSize", "Planet size", 1, 0.4, 2.5, 0.05, { unit: "×" }),
  n("3D spheres", "sys.hoverGlow", "Hover brightening", 1.9, 1, 4, 0.1, { unit: "×" }),
  n("3D spheres", "sys.detail", "Sphere smoothness", 48, 8, 128, 4, { unit: "segments" }),

  // 3D: the moons (APIs).
  n("3D moons", "sys.moonSize", "Moon size", 1, 0.3, 3, 0.05, { unit: "×" }),
  b("3D moons", "sys.moonGlow", "Glow around APIs", true),
  n("3D moons", "sys.moonGlowStr", "API glow strength", 0.4, 0, 1.5, 0.05),
  c("3D moons", "sys.moonApiMix", "APIs lean toward", "#ffffff"),
  n("3D moons", "sys.moonApiAmt", "How far", 0.55, 0, 1, 0.05),
  n("3D moons", "sys.moonCallerOpacity", "Callers' opacity", 0.75, 0.05, 1, 0.05),
  n("3D moons", "sys.moonSpread", "Spread inside the sphere", 0.66, 0.2, 0.95, 0.01),

  // 3D: motion.
  b("3D motion", "sys.rotate", "Rotate when opened", true, "the header button still toggles it"),
  n("3D motion", "sys.orbitSpeed", "Orbit speed", 1, 0, 6, 0.1, { unit: "×" }),
  n("3D motion", "sys.spin", "Moon spin speed", 1, 0, 6, 0.1, { unit: "×" }),
  n("3D motion", "sys.fly", "Fly-to speed", 2.2, 0.5, 8, 0.1),
  n("3D motion", "sys.zoomSpeed", "Wheel zoom speed", 1.4, 0.2, 5, 0.1),
  b("3D motion", "sys.damping", "Smooth camera (damping)", true),
  b("3D motion", "sys.autoRotate", "Slowly circle the camera", false),

  // 3D: relations.
  c("3D relations", "sys.importColor", "Import arcs", "#60a5fa"),
  c("3D relations", "sys.callColor", "Call arcs", "#f472b6"),
  n("3D relations", "sys.dimOpacity", "Other arcs on hover", 0.04, 0, 0.6, 0.01),
  n("3D relations", "sys.curve", "Arc height", 0.22, 0, 1, 0.01),
  b("3D relations", "sys.pulses", "Pulses", true),
  n("3D relations", "sys.pulseSpeed", "Pulse speed", 0.35, 0.02, 2, 0.01),
  n("3D relations", "sys.pulseCount", "Most pulses", 240, 0, 1500, 10),
  n("3D relations", "sys.pulseSize", "Pulse size", 1.6, 0.3, 6, 0.1),
  n("3D relations", "sys.pick", "Arc click tolerance", 1, 0.2, 4, 0.1, { unit: "×" }),

  // 3D: the scene.
  c("3D scene", "sys.bgIn", "Background (center)", "#141426"),
  c("3D scene", "sys.bgOut", "Background (edge)", "#06060a"),
  b("3D scene", "sys.stars", "Stars", true),
  n("3D scene", "sys.starCount", "Star count", 900, 0, 5000, 50),
  c("3D scene", "sys.starColor", "Star color", "#6b6b80"),
  n("3D scene", "sys.fog", "Fog", 0.0022, 0, 0.01, 0.0002),
  b("3D scene", "sys.orbitRings", "Orbit paths", true),
  n("3D scene", "sys.orbitRingOpacity", "Orbit path brightness", 0.13, 0, 1, 0.01),
  n("3D scene", "sys.spacing", "Planet spacing", 1, 0.5, 3, 0.05, { unit: "×" }),
  n("3D scene", "sys.tilt", "Orbit tilt", 17, 0, 60, 1, { unit: "°" }),
  b("3D scene", "sys.labels", "Labels", true),
  n("3D scene", "sys.labelSize", "Label size", 12, 7, 24, 0.5, { unit: "px" }),
  n("3D scene", "sys.fov", "Field of view", 50, 20, 100, 1, { unit: "°" }),
  b("3D scene", "sys.tone", "Filmic tone mapping", true),
  b("3D scene", "sys.legend", "Legend and hints", true),

  // 3D: how much is shown.
  n("3D limits", "sys.maxPlanets", "Most planets", 22, 3, 80, 1),
  n("3D limits", "sys.maxSunMoons", "Most moons in the sun", 90, 10, 400, 5),
  n("3D limits", "sys.maxPlanetMoons", "Most moons per planet", 18, 2, 120, 1),
];

export type Values = Record<string, string | number | boolean>;
const KEY = "hacx.settings";
const DEFAULTS: Values = Object.fromEntries(DEFS.map((d) => [d.key, d.def]));

function load(): Values {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Values;
    const out: Values = { ...DEFAULTS };
    for (const d of DEFS) if (raw[d.key] !== undefined && typeof raw[d.key] === typeof d.def) out[d.key] = raw[d.key];
    return out;
  } catch {
    return { ...DEFAULTS };
  }
}

let values = load();
const subs = new Set<() => void>();

function applyCss(v: Values) {
  const root = document.documentElement;
  for (const d of DEFS) {
    if (!("css" in d) || !d.css) continue;
    const x = v[d.key];
    root.style.setProperty(d.css, d.type === "number" && d.unit === "px" ? `${x}px` : String(x));
  }
  (root.style as CSSStyleDeclaration & { zoom: string }).zoom = String(v["ui.zoom"]);
  // Transparency: surfaces mixed toward transparent; the window's share applies to all of them.
  const a = (k: string) => Number(v[k]);
  const mix = (col: unknown, x: number) => (x >= 0.999 ? String(col) : `color-mix(in srgb, ${col} ${Math.max(0, x * 100).toFixed(1)}%, transparent)`);
  const win = a("ui.winAlpha");
  root.style.setProperty("--bg", mix(v["ui.bg"], win));
  root.style.setProperty("--panel", mix(v["ui.panel"], win * a("ui.panelAlpha")));
  root.style.setProperty("--panel-2", mix(v["ui.panel2"], win * a("ui.panelAlpha")));
  root.style.setProperty("--line", mix(v["ui.line"], a("ui.lineAlpha")));
  root.style.setProperty("--line-2", mix(v["ui.line2"], a("ui.lineAlpha")));
  root.style.setProperty("--text", mix(v["ui.text"], a("ui.textAlpha")));
  root.style.setProperty("--muted", mix(v["ui.muted"], a("ui.textAlpha")));
  root.style.setProperty("--faint", mix(v["ui.faint"], a("ui.textAlpha")));
  root.style.setProperty("--pop-alpha", `${(a("ui.popAlpha") * 100).toFixed(1)}%`);
  root.style.setProperty("--settings-alpha", `${(a("ui.settingsAlpha") * 100).toFixed(1)}%`);
  root.style.setProperty("--map-bg-alpha", `${(a("map.bgAlpha") * 100).toFixed(1)}%`);
  root.style.setProperty("--sys-bg-in", mix(v["sys.bgIn"], a("sys.bgAlpha")));
  root.style.setProperty("--sys-bg-out", mix(v["sys.bgOut"], a("sys.bgAlpha")));
  root.style.setProperty("--sys-panel-alpha", `${(a("sys.panelAlpha") * 100).toFixed(1)}%`);
  root.style.setProperty("--sys-label-alpha", String(a("sys.labelAlpha")));
  root.style.setProperty("--sys-label", `${v["sys.labelSize"]}px`);
}
applyCss(values);
// In the desktop app the window itself is transparent; in a browser there is nothing behind the page.
if (inTauri()) document.documentElement.classList.add("tauri");

function commit(next: Values) {
  values = next;
  const diff = Object.fromEntries(Object.entries(next).filter(([k, x]) => x !== DEFAULTS[k]));
  localStorage.setItem(KEY, JSON.stringify(diff));
  applyCss(next);
  subs.forEach((f) => f());
}

export const settings = {
  get: () => values,
  set: (key: string, x: string | number | boolean) => commit({ ...values, [key]: x }),
  reset: (section?: Section) => commit(section ? { ...values, ...Object.fromEntries(DEFS.filter((d) => d.section === section).map((d) => [d.key, d.def])) } : { ...DEFAULTS }),
  isDefault: (key: string) => values[key] === DEFAULTS[key],
  /** Only what differs from the defaults. */
  export: () => JSON.stringify(Object.fromEntries(Object.entries(values).filter(([k, x]) => x !== DEFAULTS[k])), null, 2),
  import: (json: string) => {
    const raw = JSON.parse(json) as Values;
    const next: Values = { ...DEFAULTS };
    for (const d of DEFS) if (raw[d.key] !== undefined && typeof raw[d.key] === typeof d.def) next[d.key] = raw[d.key];
    commit(next);
  },
};

const subscribe = (f: () => void) => {
  subs.add(f);
  return () => subs.delete(f);
};

/** All settings; re-renders on any change. */
export function useSettings(): Values {
  return useSyncExternalStore(subscribe, settings.get);
}

/** Typed readers. */
export const num = (v: Values, k: string) => Number(v[k]);
export const str = (v: Values, k: string) => String(v[k]);
export const on = (v: Values, k: string) => v[k] === true;

/** The settings one consumer cares about, as a stable string (for effect dependencies). */
export function slice(v: Values, prefix: string): string {
  return JSON.stringify(DEFS.filter((d) => d.key.startsWith(prefix)).map((d) => v[d.key]));
}
