// Client for the hxd daemon API (see crates/hxd/src/api.rs).

export type Visibility = "public" | "module" | "private";

export interface Symbol {
  kind: string;
  name: string;
  path: string;
  visibility: Visibility;
  signature: string;
  doc?: string;
  start_byte: number;
  end_byte: number;
  start_line: number;
  end_line: number;
}

export interface FileNode {
  path: string;
  language: string;
  symbols: Symbol[];
  imports: string[];
  external: string[];
}

export interface Edge {
  kind: "import" | "call";
  from: string;
  to: string;
  from_symbol?: string;
  to_symbol?: string;
  confidence: "resolved" | "name";
  count: number;
  line?: number;
}

export interface Graph {
  files: FileNode[];
  edges: Edge[];
}

export interface SymbolChange {
  kind: string;
  path: string;
  status: "added" | "removed" | "modified";
  start_line: number;
  end_line: number;
}

export interface FileReport {
  path: string;
  status: "added" | "modified" | "deleted";
  added: number;
  removed: number;
  binary: boolean;
  symbols?: SymbolChange[];
}

export interface Status {
  branch: string | null;
  head: string | null;
  clean: boolean;
  files: FileReport[];
}

export interface ChangeMeta {
  change_id: string;
  author: string;
  timestamp: number;
  summary: string;
  intent: string | null;
  git: string | null;
}

export interface Origin {
  path: string;
  lines: { line: number; change: string | null; orig_line?: number }[];
  changes: Record<string, ChangeMeta>;
}

export interface SymbolEvent {
  id: string;
  change_id: string;
  author: string;
  timestamp: number;
  summary: string;
  intent?: string;
  file: string;
  kind: string;
  symbol: string;
  status: "added" | "removed" | "modified";
}

export interface Change {
  change_id: string;
  parents: string[];
  tree: string;
  author: string;
  timestamp: number;
  message: string;
  intent?: string;
}

export interface LogEntry {
  id: string;
  change: Change;
  files: FileReport[] | null;
}

export interface Info {
  root: string;
  branch: string | null;
  head: string | null;
  port: number;
  version: string;
}

export type HxEvent =
  | { type: "hello" }
  | { type: "files_changed"; changes: { path: string; edit: "added" | "modified" | "deleted"; vs_head: FileReport | null }[] }
  | { type: "head_changed"; branch: string | null; head: string | null }
  | { type: "coord_changed"; leases: import("./coord").Lease[]; lanes: import("./coord").LaneStatus[]; marks: import("./coord").Mark[] }
  | { type: "tags_changed" }
  | { type: "lagged"; missed: number }
  | { type: "error"; error: string };

export class Client {
  readonly base: string;
  readonly token: string;

  constructor(port: number, token: string) {
    this.base = `http://127.0.0.1:${port}`;
    this.token = token;
  }

  async get<T>(route: string, params: Record<string, string | number | undefined> = {}): Promise<T> {
    const q = new URLSearchParams();
    for (const [k, v] of Object.entries(params)) if (v !== undefined) q.set(k, String(v));
    const url = `${this.base}${route}${q.size ? `?${q}` : ""}`;
    const res = await fetch(url, { headers: { "X-Hacx-Token": this.token } });
    const body = await res.json();
    if (!res.ok) throw new Error(body?.error ?? `${res.status} ${route}`);
    return body as T;
  }

  info = () => this.get<Info>("/api/info");
  status = () => this.get<Status>("/api/status");
  graph = () => this.get<Graph>("/api/graph");
  coord = () => this.get<import("./coord").Coord>("/api/coord");
  file = (path: string, rev?: string) =>
    this.get<{ path: string; binary: boolean; text: string | null }>("/api/file", { path, rev });
  origin = (path: string, line?: number) => this.get<Origin>("/api/origin", { path, line });
  why = (symbol: string, path?: string, limit?: number) =>
    this.get<{ events: SymbolEvent[] }>("/api/why", { symbol, path, limit });
  log = (limit = 100) => this.get<{ changes: LogEntry[] }>("/api/log", { limit, symbols: 1 });
  heat = (limit = 500, since?: number) => this.get<import("./lens").Heat>("/api/heat", { limit, since });
  builds = () => this.get<{ file: string; profiles: import("./lens").Profile[] }>("/api/builds");
  regions = (path: string, profile: string) => this.get<import("./lens").Regions>("/api/regions", { path, profile });
  tags = () => this.get<{ tags: import("./lens").Tag[] }>("/api/tags");
  tagdiff = (a: string, b: string) => this.get<import("./lens").TagDiff>("/api/tagdiff", { a, b });

  /** Live events; reconnects automatically. Returns a disposer. */
  events(onEvent: (e: HxEvent) => void, onState: (live: boolean) => void): () => void {
    let ws: WebSocket | null = null;
    let closed = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const open = () => {
      ws = new WebSocket(`${this.base.replace("http", "ws")}/api/events?token=${this.token}`);
      ws.onopen = () => onState(true);
      ws.onmessage = (m) => {
        try {
          onEvent(JSON.parse(m.data));
        } catch {
          /* ignore malformed frames */
        }
      };
      ws.onclose = () => {
        onState(false);
        if (!closed) retry = setTimeout(open, 1500);
      };
    };
    open();
    return () => {
      closed = true;
      clearTimeout(retry);
      ws?.close();
    };
  }
}

// ---- symbol classes (colors are CSS variables in styles.css) -------------

export type SymbolClass = "api" | "nonapi" | "internal" | "type" | "macro";

const TYPE_KINDS = new Set(["class", "struct", "interface", "enum", "type", "module", "object", "trait", "union"]);

export function symbolClass(s: Symbol): SymbolClass {
  if (s.kind === "macro") return "macro";
  if (TYPE_KINDS.has(s.kind)) return "type";
  if (s.visibility === "public") return "api";
  if (s.visibility === "module") return "nonapi";
  return "internal";
}

export const CLASS_LABEL: Record<SymbolClass, string> = {
  api: "Application callable",
  nonapi: "Non-API",
  internal: "Internal helpers",
  type: "Types",
  macro: "Macros & build control",
};

export const CLASS_ORDER: SymbolClass[] = ["api", "nonapi", "internal", "type", "macro"];

export function shortId(id: string | null | undefined): string {
  return id ? id.slice(0, 12) : "";
}

export function fmtDate(ts: number): string {
  const d = new Date(ts * 1000);
  return d.toISOString().slice(0, 16).replace("T", " ");
}

export function authorName(a: string): string {
  return a.split(" <")[0];
}

/** Stable, high-contrast hue per directory. */
export function dirColor(dir: string): string {
  let h = 0;
  for (let i = 0; i < dir.length; i++) h = (h * 31 + dir.charCodeAt(i)) >>> 0;
  const hues = [190, 330, 265, 45, 140, 20, 210, 300, 95, 170, 0, 235];
  return `hsl(${hues[h % hues.length]} 85% 62%)`;
}

export function dirOf(p: string): string {
  const i = p.lastIndexOf("/");
  return i < 0 ? "" : p.slice(0, i);
}

export function baseName(p: string): string {
  return p.slice(p.lastIndexOf("/") + 1);
}
