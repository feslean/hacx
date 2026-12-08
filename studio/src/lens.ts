// Phase 6 lenses: build profile (dims compiled-out code) and history heat.
import { createContext, useContext } from "react";

export interface Profile {
  name: string;
  description?: string;
  defines: Record<string, string>;
  undefines: string[];
  strict: boolean;
  features: string[];
  cfg: string[];
  compile_commands?: string;
}

export interface Region {
  start: number;
  end: number;
  active: boolean | null;
  cond: string;
  names: string[];
  line: number;
  depth: number;
  /** cfg_attr: only an attribute is conditional; the code always compiles. */
  soft?: boolean;
}

export interface Regions {
  path: string;
  profile: string;
  dialect: "preprocessor" | "rustcfg" | "gobuild" | null;
  regions: Region[];
  inactive: number[];
  macros: { name: string; value: string | null; state: string }[];
}

export interface SymbolHeat {
  symbol: string;
  kind: string;
  changes: number;
  last: number;
  score: number;
}

export interface FileHeat {
  path: string;
  changes: number;
  added: number;
  removed: number;
  authors: string[];
  first: number;
  last: number;
  score: number;
  /** 0..1 relative to the hottest file. */
  heat: number;
  symbols: SymbolHeat[];
}

export interface Heat {
  scanned: number;
  skipped_merges: number;
  from: number | null;
  to: number | null;
  files: FileHeat[];
}

export interface StackEntry {
  id: string;
  change_id: string;
  summary: string;
  intent?: string;
  author: string;
  timestamp: number;
  picked_from?: string;
  verified_on?: string[];
  merge: boolean;
}

export interface Tag {
  name: string;
  target: string;
  change_id: string;
  message?: string;
  author: string;
  created: number;
  profile?: string;
  base?: string;
  base_target?: string;
  stack: StackEntry[];
  truncated: boolean;
}

export interface TagDiff {
  a: string;
  b: string;
  base: string | null;
  only_a: StackEntry[];
  only_b: StackEntry[];
  both: [StackEntry, StackEntry][];
}

export interface Lens {
  profiles: Profile[];
  profile: string | null;
  setProfile: (p: string | null) => void;
  heatOn: boolean;
  setHeatOn: (on: boolean) => void;
  heat: Map<string, FileHeat> | null;
}

export const LensContext = createContext<Lens>({
  profiles: [],
  profile: null,
  setProfile: () => {},
  heatOn: false,
  setHeatOn: () => {},
  heat: null,
});

export const useLens = () => useContext(LensContext);

// Sequential heat ramp, cold → hot (dark slate → amber → red-orange).
const RAMP: [number, number, number][] = [
  [30, 41, 59],
  [120, 53, 15],
  [217, 119, 6],
  [251, 146, 60],
  [248, 113, 113],
];

export function heatColor(t: number): string {
  const x = Math.max(0, Math.min(1, t)) * (RAMP.length - 1);
  const i = Math.min(RAMP.length - 2, Math.floor(x));
  const f = x - i;
  const [a, b] = [RAMP[i], RAMP[i + 1]];
  const c = a.map((v, k) => Math.round(v + (b[k] - v) * f));
  return `rgb(${c[0]}, ${c[1]}, ${c[2]})`;
}
