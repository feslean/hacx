import type { ReactNode } from "react";
import { shortId, type Info, type Status } from "../api";
import { agentColor, leftOf, useCoord } from "../coord";
import { useLens } from "../lens";
import { useOrg } from "../org";

export type View = "map" | "code" | "history" | "org";

interface Props {
  info: Info | null;
  root: string;
  status: Status | null;
  live: boolean;
  view: View;
  setView: (v: View) => void;
  onClose?: () => void;
  onSettings?: () => void;
  /** Extra controls, before the settings button. */
  extra?: ReactNode;
}

export default function TopBar({ info, root, status, live, view, setView, onClose, onSettings, extra }: Props) {
  const repoName = (info?.root || root).split(/[\\/]/).filter(Boolean).pop() ?? "repo";
  const dirty = status && !status.clean ? status.files.length : 0;
  const coord = useCoord();
  const lens = useLens();
  const { org } = useOrg();
  const people = new Set(org.sessions.map((s) => `${s.user}@${s.machine}`)).size;
  const hereCount = org.sessions.filter((s) => s.repo === org.remote?.repo).length;
  const prof = lens.profiles.find((p) => p.name === lens.profile);
  const profTitle = prof
    ? [prof.description, ...Object.entries(prof.defines).map(([k, v]) => `-D${k}${v && v !== "1" ? `=${v}` : ""}`), ...prof.undefines.map((u) => `-U${u}`), ...prof.features.map((f) => `feature="${f}"`), ...prof.cfg.map((c) => `cfg ${c}`)]
        .filter(Boolean)
        .join("\n")
    : "Pick a build profile to dim code it compiles out";
  const present = (coord.presence ?? []).filter((p) => Date.now() / 1000 - p.seen < 600);
  const agents = [...new Set([...present.map((p) => p.agent), ...coord.leases.map((l) => l.holder), ...coord.lanes.flatMap((l) => (l.agent ? [l.agent] : []))])];
  const coordTitle = [
    ...coord.leases.map((l) => `🔒 ${l.target} — ${l.holder}, ${leftOf(l)} left${l.note ? ` (${l.note})` : ""}`),
    ...coord.lanes.map((l) => `⑂ lane ${l.name}${l.agent ? ` (${l.agent})` : ""}: ${l.ahead} ahead, ${l.behind} behind ${l.onto}${l.last_mark ? ` — ${l.last_mark}` : ""}`),
    ...present.map((p) => `● ${p.agent}${p.lane ? ` in lane ${p.lane}` : ""}: hx ${p.command}, ${Math.max(0, Math.round(Date.now() / 1000 - p.seen))}s ago`),
  ].join("\n");
  return (
    <header className="topbar">
      <div className="brand">
        <img src="/hacx.svg" alt="" />
        <span>
          <b>hacx</b> Studio
        </span>
      </div>
      <div className="crumb">
        <span className="repo">{repoName}</span>
        {info?.branch && <span className="chip branch">⎇ {info.branch}</span>}
        {info?.head && <span className="chip mono">{shortId(info.head)}</span>}
        {dirty > 0 && <span className="chip" style={{ color: "var(--c-modified)" }}>{dirty} changed</span>}
        {(coord.leases.length > 0 || coord.lanes.length > 0 || present.length > 0) && (
          <span className="chip agents" title={coordTitle}>
            {agents.slice(0, 5).map((a) => (
              <span key={a} className="agent-dot" style={{ background: agentColor(a) }} />
            ))}
            {coord.leases.length > 0 && <span>🔒 {coord.leases.length}</span>}
            {coord.lanes.length > 0 && <span>⑂ {coord.lanes.length}</span>}
          </span>
        )}
      </div>
      <div className="lenses">
        {lens.profiles.length > 0 && (
          <label className={`chip lens ${lens.profile ? "on" : ""}`} title={profTitle}>
            ⚙
            <select value={lens.profile ?? ""} onChange={(e) => lens.setProfile(e.target.value || null)}>
              <option value="">all code</option>
              {lens.profiles.map((p) => (
                <option key={p.name} value={p.name}>{p.name}</option>
              ))}
            </select>
          </label>
        )}
        <button className={`chip lens ${lens.heatOn ? "on heat" : ""}`} onClick={() => lens.setHeatOn(!lens.heatOn)} title="Color files by how often and how recently they changed">
          🔥 heat
        </button>
        {extra}
        {onSettings && (
          <button className="chip lens settings-btn" onClick={onSettings} title="Customize the look of everything (Ctrl+,)">
            ⛭ settings
          </button>
        )}
      </div>
      <nav className="tabs">
        {(["map", "code", "history", "org"] as View[]).map((v) => (
          <button key={v} className={`tab ${view === v ? "on" : ""}`} onClick={() => setView(v)}>
            {v[0].toUpperCase() + v.slice(1)}
          </button>
        ))}
      </nav>
      {org.remote && (
        <button
          className={`chip hub ${org.connected ? "on" : "bad"}`}
          onClick={() => setView("org")}
          title={org.connected ? `${org.remote.url}\nsigned in as ${org.user}\n${org.sessions.length} session(s) across the organization, ${hereCount} on this repository` : `hub unreachable: ${org.error ?? "connecting…"}`}
        >
          ☁ {org.connected ? `${org.user} · ${people} online` : "hub offline"}
        </button>
      )}
      <div className="live" title={live ? "Receiving live edits from hxd" : "Not connected to live events"}>
        <span className={`dot ${live ? "on" : ""}`} /> {live ? "live" : "offline"}
      </div>
      {onClose && (
        <button className="tab" onClick={onClose} title="Open another repository">⏏</button>
      )}
    </header>
  );
}
