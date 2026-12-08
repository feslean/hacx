// A planetary view of one part of the code: the sun holds its APIs (the
// symbols that cross its border) as moons; the code it talks to orbits it as
// planets with their own moons; relations run moon to moon.
import type { Graph } from "./api";
import type { Side } from "./mapModel";

export interface Moon {
  /** `path::symbol` (`path::` for the file itself, e.g. an import). */
  id: string;
  path: string;
  symbol: string | null;
  label: string;
  /** Links through it. */
  weight: number;
  /** Used from the other side (an API), or reaching out (a caller). */
  role: "api" | "caller";
}

export interface Body {
  id: string;
  label: string;
  folder: string;
  paths: string[];
  moons: Moon[];
  weight: number;
  /** Links from this body to the sun / from the sun to it. */
  uses: number;
  usedBy: number;
}

export interface SysLink {
  id: string;
  /** Moon ids (or a body id when the moon was cut). */
  from: string;
  to: string;
  fromBody: string;
  toBody: string;
  kind: "import" | "call";
  count: number;
  guess: boolean;
}

export interface System {
  sun: Body;
  planets: Body[];
  links: SysLink[];
  /** Planets and links left out to keep it readable. */
  hidden: { planets: number; links: number };
}

const DEF_PLANETS = 22;
const DEF_SUN_MOONS = 90;
const DEF_PLANET_MOONS = 18;
export const SUN = "sun";
/** A `Side` with this id asks for the whole repository: top folders orbit, root files make the sun. */
export const WHOLE = "*";

const dirOf = (p: string) => (p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "");
const base = (p: string) => p.slice(p.lastIndexOf("/") + 1);

function commonDir(a: string, b: string): string {
  const x = a ? a.split("/") : [];
  const y = b ? b.split("/") : [];
  const out: string[] = [];
  for (let i = 0; i < Math.min(x.length, y.length) && x[i] === y[i]; i++) out.push(x[i]);
  return out.join("/");
}

function rootOf(paths: string[]): string {
  return paths.map(dirOf).reduce((r, d, i) => (i === 0 ? d : commonDir(r, d)), "");
}

/** The planet a file belongs to: one folder below where it meets the sun. */
function planetOf(sunDir: string, path: string): { key: string; label: string } {
  const common = commonDir(sunDir, dirOf(path));
  const rest = common ? path.slice(common.length + 1) : path;
  const seg = rest.split("/");
  if (seg.length === 1) return { key: path, label: base(path) };
  const key = (common ? `${common}/` : "") + seg[0];
  return { key, label: `${key}/` };
}

const moonLabel = (path: string, symbol: string | null) => (symbol ? symbol : base(path));

export function buildSystem(graph: Graph, sun: Side, lim?: { planets: number; sunMoons: number; planetMoons: number }): System {
  const MAX_PLANETS = lim?.planets ?? DEF_PLANETS;
  const MAX_SUN_MOONS = lim?.sunMoons ?? DEF_SUN_MOONS;
  const MAX_PLANET_MOONS = lim?.planetMoons ?? DEF_PLANET_MOONS;
  const whole = sun.id === WHOLE;
  const inSun = new Set(whole ? [] : sun.paths);
  const sunDir = whole ? "" : rootOf(sun.paths);
  /** The body a file belongs to. */
  const bodyOf = (path: string): { key: string; label: string } => {
    if (whole) {
      const i = path.indexOf("/");
      return i < 0 ? { key: SUN, label: sun.label } : { key: path.slice(0, i), label: `${path.slice(0, i)}/` };
    }
    return inSun.has(path) ? { key: SUN, label: sun.label } : planetOf(sunDir, path);
  };

  const moons = new Map<string, Moon & { body: string }>();
  const bodies = new Map<string, { label: string; paths: Set<string>; weight: number; uses: number; usedBy: number }>();
  const raw = new Map<string, SysLink>();
  const moon = (path: string, symbol: string | undefined | null, body: string, role: Moon["role"], n: number) => {
    const id = `${path}::${symbol ?? ""}`;
    const m = moons.get(id) ?? { id, path, symbol: symbol ?? null, label: moonLabel(path, symbol ?? null), weight: 0, role, body };
    m.weight += n;
    if (role === "api") m.role = "api";
    moons.set(id, m);
    return id;
  };

  const stat = (key: string, label: string) => {
    const b = bodies.get(key) ?? { label, paths: new Set<string>(), weight: 0, uses: 0, usedBy: 0 };
    bodies.set(key, b);
    return b;
  };
  for (const e of graph.edges) {
    if (e.from === e.to) continue;
    const fb = bodyOf(e.from);
    const tb = bodyOf(e.to);
    if (fb.key === tb.key) continue;
    const f = stat(fb.key, fb.label);
    const t = stat(tb.key, tb.label);
    f.paths.add(e.from);
    t.paths.add(e.to);
    f.weight += e.count;
    t.weight += e.count;
    f.uses += e.count;
    t.usedBy += e.count;
    // The used side's symbol is an API; the user's reaches out.
    const from = moon(e.from, e.from_symbol, fb.key, "caller", e.count);
    const to = moon(e.to, e.to_symbol, tb.key, "api", e.count);
    const k = `${from}>${to}>${e.kind}`;
    const x = raw.get(k) ?? { id: k, from, to, fromBody: fb.key, toBody: tb.key, kind: e.kind, count: 0, guess: true };
    x.count += e.count;
    x.guess = x.guess && e.confidence === "name";
    raw.set(k, x);
  }

  // Keep the strongest planets and moons.
  const sunStat = bodies.get(SUN);
  bodies.delete(SUN);
  const ranked = [...bodies.entries()].sort((x, y) => y[1].weight - x[1].weight || x[0].localeCompare(y[0]));
  const kept = new Set(ranked.slice(0, MAX_PLANETS).map(([k]) => k));
  const moonsOf = (body: string, max: number) =>
    [...moons.values()]
      .filter((m) => m.body === body)
      .sort((x, y) => (x.role === y.role ? 0 : x.role === "api" ? -1 : 1) || y.weight - x.weight || x.id.localeCompare(y.id))
      .slice(0, max)
      .map((m): Moon => ({ id: m.id, path: m.path, symbol: m.symbol, label: m.label, weight: m.weight, role: m.role }));
  const sunMoons = moonsOf(SUN, MAX_SUN_MOONS);
  const keptMoons = new Set(sunMoons.map((m) => m.id));
  const planets: Body[] = ranked
    .filter(([k]) => kept.has(k))
    .map(([k, b]) => {
      const ms = moonsOf(k, MAX_PLANET_MOONS);
      for (const m of ms) keptMoons.add(m.id);
      return { id: k, label: b.label, folder: k, paths: [...b.paths], moons: ms, weight: b.weight, uses: b.uses, usedBy: b.usedBy };
    });

  // Links whose moon was cut attach to the body itself.
  const links = new Map<string, SysLink>();
  let hiddenLinks = 0;
  for (const l of raw.values()) {
    if ((l.fromBody !== SUN && !kept.has(l.fromBody)) || (l.toBody !== SUN && !kept.has(l.toBody))) {
      hiddenLinks++;
      continue;
    }
    const from = keptMoons.has(l.from) ? l.from : l.fromBody;
    const to = keptMoons.has(l.to) ? l.to : l.toBody;
    const k = `${from}>${to}>${l.kind}`;
    const x = links.get(k) ?? { ...l, id: k, from, to, count: 0 };
    x.count += l.count;
    links.set(k, x);
  }

  const sunBody: Body = {
    id: SUN,
    label: sun.label,
    folder: sunDir,
    paths: whole ? [...(sunStat?.paths ?? [])] : sun.paths,
    moons: sunMoons,
    weight: sunStat?.weight ?? 0,
    uses: sunStat?.uses ?? 0,
    usedBy: sunStat?.usedBy ?? 0,
  };
  return {
    sun: sunBody,
    planets,
    links: [...links.values()].sort((x, y) => y.count - x.count),
    hidden: { planets: Math.max(0, ranked.length - MAX_PLANETS), links: hiddenLinks },
  };
}
