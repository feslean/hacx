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

const MAX_PLANETS = 22;
const MAX_SUN_MOONS = 90;
const MAX_PLANET_MOONS = 18;
export const SUN = "sun";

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

export function buildSystem(graph: Graph, sun: Side): System {
  const inSun = new Set(sun.paths);
  const sunDir = rootOf(sun.paths);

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

  for (const e of graph.edges) {
    if (e.from === e.to) continue;
    const a = inSun.has(e.from);
    const b = inSun.has(e.to);
    if (a === b) continue;
    const other = a ? e.to : e.from;
    const p = planetOf(sunDir, other);
    const body = bodies.get(p.key) ?? { label: p.label, paths: new Set(), weight: 0, uses: 0, usedBy: 0 };
    body.paths.add(other);
    body.weight += e.count;
    if (a) body.usedBy += e.count;
    else body.uses += e.count;
    bodies.set(p.key, body);
    // Into the sun: the sun's symbol is an API; out of it: the planet's is.
    const from = moon(e.from, e.from_symbol, a ? SUN : p.key, "caller", e.count);
    const to = moon(e.to, e.to_symbol, a ? p.key : SUN, "api", e.count);
    const k = `${from}>${to}>${e.kind}`;
    const x = raw.get(k) ?? { id: k, from, to, fromBody: a ? SUN : p.key, toBody: a ? p.key : SUN, kind: e.kind, count: 0, guess: true };
    x.count += e.count;
    x.guess = x.guess && e.confidence === "name";
    raw.set(k, x);
  }

  // Keep the strongest planets and moons.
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
    const planet = l.fromBody === SUN ? l.toBody : l.fromBody;
    if (!kept.has(planet)) {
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
    paths: sun.paths,
    moons: sunMoons,
    weight: ranked.reduce((n, [, b]) => n + b.weight, 0),
    uses: ranked.reduce((n, [, b]) => n + b.usedBy, 0),
    usedBy: ranked.reduce((n, [, b]) => n + b.uses, 0),
  };
  return {
    sun: sunBody,
    planets,
    links: [...links.values()].sort((x, y) => y.count - x.count),
    hidden: { planets: Math.max(0, ranked.length - MAX_PLANETS), links: hiddenLinks },
  };
}
