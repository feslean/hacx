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
  status: "added" | "removed" | "modified" | "renamed";
  /** Old name of a renamed symbol. */
  from?: string;
  start_line: number;
  end_line: number;
}

export interface FileReport {
  path: string;
  status: "added" | "modified" | "deleted" | "renamed";
  /** Old path of a renamed file. */
  from?: string;
  similarity?: number;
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
  status: "added" | "removed" | "modified" | "renamed";
  from?: string;
}

export interface Change {
  change_id: string;
  parents: string[];
  tree: string;
  author: string;
  timestamp: number;
  message: string;
  intent?: string;
  /** Agent marks (context checkpoints) behind the change. */
  marks?: string[];
}

export interface LogEntry {
  id: string;
  change: Change;
  files: FileReport[] | null;
  /** Agents from the change's marks (with file reports only). */
  agents?: string[];
}

export interface Info {
  root: string;
  branch: string | null;
  head: string | null;
  port: number;
  version: string;
  /** Identity Studio acts as (leases, commits). */
  agent?: string;
  /** Git history being imported right now (first open of a git repository). */
  importing?: { done: number; total: number } | null;
}

export interface MergeInfo {
  merging: boolean;
  label?: string;
  other?: string;
  conflicted?: string[];
  unresolved?: string[];
}

/** One checkpoint published to GitHub. */
export interface CheckpointRecord {
  n: number;
  change: string;
  change_id: string;
  sha: string;
  parent?: string;
  by: string;
  /** Unix seconds. */
  at: number;
  message: string;
  changes: number;
  tag?: string;
  /** The commit's page on GitHub or GitLab. */
  web?: string;
}

export interface Checkpoints {
  /** "this machine", or the hub that publishes. */
  via: string;
  mirror: { url: string; branch: string; source: string; history: "squash" | "full"; forge?: "github" | "gitlab" | "other" } | null;
  records: CheckpointRecord[];
  /** Work that reached GitHub another way, waiting on this branch. */
  drift?: { branch: string; imported: number } | null;
  /** Whether you may publish (hub only). */
  publisher?: boolean;
  /** Open pull/merge requests the hub follows, each on a branch to merge. */
  requests?: CheckpointRequest[];
  /** Whether the hub closes requests it published (it has an API token). */
  closes_requests?: boolean;
}

export interface CheckpointRequest {
  n: number;
  title: string;
  author: string;
  url: string;
  /** Branch to merge, e.g. origin/github/pr/12. */
  branch: string;
  /** Published in this checkpoint but not closed (no API token). */
  merged_in?: number;
}

export type CheckpointOut =
  | { status: "published"; record: CheckpointRecord; url: string; web?: string; via: string }
  | { status: "nothing_new"; last?: CheckpointRecord; via: string }
  | { status: "drift"; branch: string; imported: number; via: string }
  | { status: "dry_run"; n: number; changes: string[]; parent?: string; url: string; via: string };

export interface CallSite {
  name: string;
  path: string;
  line: number;
  detail?: string;
}

export interface Calls {
  path: string;
  symbol: string;
  /** Language server that answered, or "names". */
  server: string;
  callers: CallSite[];
  callees: CallSite[];
}

export interface CommitOut {
  id: string;
  change_id: string;
  files: number;
  symbols: number;
  lease_warnings: string[];
}

export interface LeaseViolation {
  type: "lease_violation";
  path: string;
  target: string;
  lease: string;
  holder: string;
  by: string;
  seq?: number;
}

export type HxEvent =
  | { type: "hello" }
  | {
      type: "files_changed";
      changes: { path: string; edit: "added" | "modified" | "deleted"; vs_head: FileReport | null; delta?: SymbolChange[] | null; by?: string; agent?: string | null }[];
    }
  | LeaseViolation
  | { type: "head_changed"; branch: string | null; head: string | null }
  | {
      type: "coord_changed";
      leases: import("./coord").Lease[];
      lanes: import("./coord").LaneStatus[];
      marks: import("./coord").Mark[];
      presence?: import("./coord").Presence[];
    }
  | { type: "tags_changed" }
  | RemoteUpdated
  | { type: "git_import"; done: number; total: number }
  | {
      type: "git_synced";
      branch: string | null;
      tip: string | null;
      imported: number;
      moved: boolean;
      switched: boolean;
      diverged: boolean;
      tags: string[];
      message: string | null;
    }
  | (import("./org").Org & { type: "org"; events: import("./org").OrgEvent[] })
  | { type: "lagged"; missed: number }
  | { type: "error"; error: string };

/** hxd fetched teammates' pushes in the background, and fast-forwarded the
 * current branch to them when that was safe (`pulled`); otherwise `incoming`
 * is still waiting and `held` says why it wasn't pulled (null: auto_pull off). */
export interface RemoteUpdated {
  type: "remote_updated";
  remote: string;
  updated: string[];
  objects: number;
  incoming: { branch: string; remote_branch: string; tip: string; count: number } | null;
  pulled?: { branch: string; from: string | null; to: string; count: number; files: string[] } | null;
  held?: string | null;
  by?: string[];
}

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

  async post<T>(route: string, body: unknown = {}): Promise<T> {
    const res = await fetch(`${this.base}${route}`, {
      method: "POST",
      headers: { "X-Hacx-Token": this.token, "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    const out = await res.json();
    if (!res.ok) throw new Error(out?.error ?? `${res.status} ${route}`);
    return out as T;
  }

  info = () => this.get<Info>("/api/info");
  status = () => this.get<Status>("/api/status");
  graph = () => this.get<Graph>("/api/graph");
  coord = () => this.get<import("./coord").Coord>("/api/coord");
  file = (path: string, rev?: string) =>
    this.get<{ path: string; binary: boolean; hash: string; text: string | null }>("/api/file", { path, rev });
  origin = (path: string, line?: number) => this.get<Origin>("/api/origin", { path, line });
  why = (symbol: string, path?: string, limit?: number) =>
    this.get<{ events: SymbolEvent[] }>("/api/why", { symbol, path, limit });
  log = (limit = 100) => this.get<{ changes: LogEntry[] }>("/api/log", { limit, symbols: 1 });
  /** Commits without their file reports (fast). */
  history = (limit = 1000) => this.get<{ changes: LogEntry[] }>("/api/log", { limit });
  /** The `skip`-th commit from the tip, with files and symbols. */
  report = (skip: number) => this.get<{ changes: LogEntry[] }>("/api/log", { limit: 1, skip, symbols: 1 }).then((r) => r.changes[0] ?? null);
  heat = (limit = 500, since?: number) => this.get<import("./lens").Heat>("/api/heat", { limit, since });
  builds = () => this.get<{ file: string; profiles: import("./lens").Profile[] }>("/api/builds");
  regions = (path: string, profile: string) => this.get<import("./lens").Regions>("/api/regions", { path, profile });
  tags = () => this.get<{ tags: import("./lens").Tag[] }>("/api/tags");
  tagdiff = (a: string, b: string) => this.get<import("./lens").TagDiff>("/api/tagdiff", { a, b });
  checkpoints = () => this.get<Checkpoints>("/api/checkpoints");
  calls = (path: string, symbol: string, names = false) =>
    this.get<{ calls: Calls; note: string | null }>("/api/calls", { path, symbol, names: names ? 1 : undefined });
  returns = (path: string, symbol: string) => this.get<import("./codeintel").Exits>("/api/returns", { path, symbol });
  refs = (path: string, symbol: string, names = false) =>
    this.get<{ server: string; refs: import("./codeintel").Place[]; note: string | null; total?: number }>("/api/refs", { path, symbol, names: names ? 1 : undefined });
  definition = (path: string, line: number, col: number, timeout?: number) =>
    this.get<{ server: string | null; locations: import("./codeintel").Place[]; note: string | null }>("/api/definition", { path, line, col, timeout });
  lsp = () => this.get<import("./codeintel").LspStatus>("/api/lsp");
  merge = () => this.get<MergeInfo>("/api/merge");
  org = () => this.get<import("./org").Org>("/api/org");
  orgFile = (session: string, path: string) =>
    this.get<{ session: string; user: string; machine: string; path: string; agent: string | null; last_edit: number | null; text: string | null }>("/api/org/file", { session, path });

  // ---- writes (act as the workspace's own identity) ----
  /** Save a file; `expect` is the hash it had when loaded (409 if changed since). */
  writeFile = (path: string, text: string, expect?: string) =>
    this.post<{ ok: true; path: string; hash: string }>("/api/write", { path, text, expect });
  commit = (message: string, intent?: string) => this.post<CommitOut>("/api/commit", { message, intent });
  claim = (target: string, ttl = "30m", note?: string, force = false) =>
    this.post<{ lease: import("./coord").Lease }>("/api/claim", { target, ttl, note, force });
  release = (target?: string, force = false) => this.post<{ released: import("./coord").Lease[] }>("/api/release", { target, force });
  tagNew = (name: string, opts: { at?: string; message?: string; profile?: string; force?: boolean } = {}) =>
    this.post<import("./lens").Tag>("/api/tag", { name, ...opts });
  mergeAbort = () => this.post<{ restored: string[] }>("/api/merge/abort");
  /** Publish the next checkpoint to GitHub (through the hub when it has a mirror). */
  checkpoint = (message: string, opts: { tag?: string; dry_run?: boolean } = {}) =>
    this.post<CheckpointOut>("/api/checkpoint", { message, ...opts });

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
