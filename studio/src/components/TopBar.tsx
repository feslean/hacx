import { shortId, type Info, type Status } from "../api";
import { agentColor, leftOf, useCoord } from "../coord";

export type View = "map" | "code" | "history";

interface Props {
  info: Info | null;
  root: string;
  status: Status | null;
  live: boolean;
  view: View;
  setView: (v: View) => void;
  onClose?: () => void;
}

export default function TopBar({ info, root, status, live, view, setView, onClose }: Props) {
  const repoName = (info?.root || root).split(/[\\/]/).filter(Boolean).pop() ?? "repo";
  const dirty = status && !status.clean ? status.files.length : 0;
  const coord = useCoord();
  const agents = [...new Set([...coord.leases.map((l) => l.holder), ...coord.lanes.flatMap((l) => (l.agent ? [l.agent] : []))])];
  const coordTitle = [
    ...coord.leases.map((l) => `🔒 ${l.target} — ${l.holder}, ${leftOf(l)} left${l.note ? ` (${l.note})` : ""}`),
    ...coord.lanes.map((l) => `⑂ lane ${l.name}${l.agent ? ` (${l.agent})` : ""}: ${l.ahead} ahead, ${l.behind} behind ${l.onto}${l.last_mark ? ` — ${l.last_mark}` : ""}`),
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
        {(coord.leases.length > 0 || coord.lanes.length > 0) && (
          <span className="chip agents" title={coordTitle}>
            {agents.slice(0, 5).map((a) => (
              <span key={a} className="agent-dot" style={{ background: agentColor(a) }} />
            ))}
            {coord.leases.length > 0 && <span>🔒 {coord.leases.length}</span>}
            {coord.lanes.length > 0 && <span>⑂ {coord.lanes.length}</span>}
          </span>
        )}
      </div>
      <nav className="tabs">
        {(["map", "code", "history"] as View[]).map((v) => (
          <button key={v} className={`tab ${view === v ? "on" : ""}`} onClick={() => setView(v)}>
            {v[0].toUpperCase() + v.slice(1)}
          </button>
        ))}
      </nav>
      <div className="live" title={live ? "Receiving live edits from hxd" : "Not connected to live events"}>
        <span className={`dot ${live ? "on" : ""}`} /> {live ? "live" : "offline"}
      </div>
      {onClose && (
        <button className="tab" onClick={onClose} title="Open another repository">⏏</button>
      )}
    </header>
  );
}
