// Agent coordination state from hxd (/api/coord, `coord_changed` events).
import { createContext, useContext } from "react";

export interface Lease {
  target: string;
  holder: string;
  lane?: string;
  note?: string;
  created: number;
  expires: number;
}

export interface LaneStatus {
  name: string;
  path: string;
  branch: string;
  onto: string;
  agent?: string;
  ahead: number;
  behind: number;
  tip: string | null;
  last_mark?: string;
}

export interface Mark {
  id: string;
  agent: string;
  lane?: string;
  branch?: string;
  head?: string;
  created: number;
  summary: string;
  next?: string;
  questions?: string[];
  files?: string[];
  symbols?: string[];
}

/** An agent seen running hx commands recently. */
export interface Presence {
  agent: string;
  lane?: string;
  workspace: string;
  command: string;
  seen: number;
}

export interface Coord {
  leases: Lease[];
  lanes: LaneStatus[];
  marks: Mark[];
  presence?: Presence[];
  /** Who Studio acts as. */
  me?: string;
}

export const EMPTY_COORD: Coord = { leases: [], lanes: [], marks: [] };
export const CoordContext = createContext<Coord>(EMPTY_COORD);
export const useCoord = () => useContext(CoordContext);

const covers = (a: string, b: string) => a === b || (b.startsWith(a) && b.slice(a.length).startsWith("::"));

/** Leases overlapping a file (`path`) or a symbol (`path::Sym`). */
export function leasesOn(c: Coord, target: string): Lease[] {
  return c.leases.filter((l) => covers(l.target, target) || covers(target, l.target));
}

export function leftOf(l: Lease): string {
  const s = Math.max(0, l.expires - Math.floor(Date.now() / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  return `${Math.floor(s / 3600)}h`;
}

/** Stable color per agent name. */
export function agentColor(name: string): string {
  let h = 0;
  for (const ch of name) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
  return `hsl(${h % 360} 85% 65%)`;
}
