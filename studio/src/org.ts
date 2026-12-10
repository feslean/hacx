// The organization as seen through the hub (hxd /api/org, `org` events):
// every session (user × machine × repo/branch), its agents and live edits.
import { createContext, useContext, useEffect, useState } from "react";
import type { Lease } from "./coord";

export interface OrgFile {
  status: string;
  added: number;
  removed: number;
  symbols: string[];
  /** Agent that made the last live edit; null = the person. */
  agent: string | null;
  /** Hub clock, ms. */
  last_edit: number | null;
  has_text: boolean;
}

export interface OrgSession {
  id: string;
  user: string;
  machine: string;
  repo: string;
  branch: string | null;
  head: string | null;
  agents: string[];
  leases: Lease[];
  files: Record<string, OrgFile>;
  connected: number;
}

export interface OrgEvent {
  type: "joined" | "left" | "edit" | "session" | "ref";
  seq: number;
  at: number;
  session?: string;
  user?: string;
  machine?: string;
  repo?: string;
  branch?: string | null;
  path?: string;
  agent?: string | null;
  symbols?: string[];
  id?: string;
}

export interface Org {
  remote: { name: string; url: string; repo: string } | null;
  user: string | null;
  session: string;
  connected: boolean;
  error: string | null;
  now: number;
  sessions: OrgSession[];
  /** The last background fetch while the current branch is still behind the hub. */
  behind?: import("./api").RemoteUpdated | null;
}

export const EMPTY_ORG: Org = { remote: null, user: null, session: "", connected: false, error: null, now: 0, sessions: [] };

/** A live edit made without a hub (this workspace only). */
export interface LocalEdit {
  agent: string;
  at: number;
  symbols: string[];
}

export interface OrgState {
  org: Org;
  /** hub clock − local clock, ms. */
  skew: number;
  /** Recent organization events, newest last. */
  feed: OrgEvent[];
  /** Agent edits seen locally (used when there is no hub). */
  local: Map<string, LocalEdit>;
  /** Workspace identity, for local-only badges. */
  me: string;
}

export const OrgContext = createContext<OrgState>({ org: EMPTY_ORG, skew: 0, feed: [], local: new Map(), me: "" });
export const useOrg = () => useContext(OrgContext);

/** Someone editing a file right now (or with uncommitted edits in it). */
export interface Editor {
  key: string;
  user: string;
  agent: string | null;
  machine: string;
  session: string | null;
  branch: string | null;
  mine: boolean;
  /** Edits arrived within ACTIVE_MS. */
  active: boolean;
  /** ms since the last live edit, null if none seen. */
  ago: number | null;
  symbols: string[];
  hasText: boolean;
}

/** How long after the last keystroke an editor still counts as editing. */
export const ACTIVE_MS = 15000;

/** Re-render every `ms` (for "active" to expire on time). */
export function useNow(ms = 1000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(t);
  }, [ms]);
  return now;
}

/**
 * Who is editing `path` of this repository, across the organization.
 * Our own person is left out (Studio is them); our own agents are kept.
 */
export function editorsOf(st: OrgState, path: string, now: number): Editor[] {
  const out: Editor[] = [];
  const { org } = st;
  if (org.connected && org.remote) {
    for (const s of org.sessions) {
      if (s.repo !== org.remote.repo) continue;
      const f = s.files[path];
      if (!f) continue;
      const mine = s.id === org.session;
      if (mine && !f.agent) continue;
      const ago = f.last_edit ? Math.max(0, now + st.skew - f.last_edit) : null;
      out.push({
        key: `${s.id}:${f.agent ?? ""}`,
        user: s.user,
        agent: f.agent,
        machine: s.machine,
        session: s.id,
        branch: s.branch,
        mine,
        active: ago !== null && ago < ACTIVE_MS,
        ago,
        symbols: f.symbols,
        hasText: f.has_text,
      });
    }
  } else {
    const l = st.local.get(path);
    if (l && now - l.at < 10 * 60_000) {
      const ago = now - l.at;
      out.push({
        key: `local:${l.agent}`,
        user: st.me.split(" <")[0] || "me",
        agent: l.agent,
        machine: "",
        session: null,
        branch: null,
        mine: true,
        active: ago < ACTIVE_MS,
        ago,
        symbols: l.symbols,
        hasText: false,
      });
    }
  }
  // Active first, then most recent.
  return out.sort((a, b) => Number(b.active) - Number(a.active) || (a.ago ?? 1e15) - (b.ago ?? 1e15));
}

export function editorLabel(e: Editor): string {
  return e.agent ? `[${e.user}]:${e.agent}` : `[${e.user}]`;
}

export function editorTitle(e: Editor): string {
  const who = e.agent ? `agent ${e.agent} (run by ${e.user})` : e.user;
  const where = [e.machine && `on ${e.machine}`, e.branch && `branch ${e.branch}`].filter(Boolean).join(", ");
  const when = e.ago === null ? "uncommitted edits" : e.active ? `editing now (${Math.round(e.ago / 1000)}s ago)` : `last edit ${fmtAgo(e.ago)} ago, not committed`;
  const syms = e.symbols.length ? `\nin ${e.symbols.slice(0, 6).join(", ")}` : "";
  return `${who}${where ? ` ${where}` : ""}\n${when}${syms}${e.mine ? "\n(this workspace)" : ""}`;
}

export function fmtAgo(ms: number): string {
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.round(s / 60)}m`;
  return `${Math.round(s / 3600)}h`;
}
