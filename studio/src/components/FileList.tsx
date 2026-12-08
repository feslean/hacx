import { useMemo, useState } from "react";
import { baseName, dirColor, dirOf, type FileReport, type Graph } from "../api";
import { agentColor, leasesOn, leftOf, useCoord } from "../coord";

interface Props {
  graph: Graph | null;
  statusByPath: Map<string, FileReport>;
  selected: string | null;
  liveEdits: Map<string, number>;
  onSelect: (path: string) => void;
}

export default function FileList({ graph, statusByPath, selected, liveEdits, onSelect }: Props) {
  const [q, setQ] = useState("");
  const coord = useCoord();
  const groups = useMemo(() => {
    const paths = new Set<string>(graph?.files.map((f) => f.path) ?? []);
    // Changed files that aren't source (docs, config) still deserve a row.
    for (const p of statusByPath.keys()) paths.add(p);
    const needle = q.trim().toLowerCase();
    const m = new Map<string, string[]>();
    for (const p of [...paths].sort()) {
      if (needle && !p.toLowerCase().includes(needle)) continue;
      const d = dirOf(p);
      if (!m.has(d)) m.set(d, []);
      m.get(d)!.push(p);
    }
    return [...m.entries()];
  }, [graph, statusByPath, q]);

  return (
    <>
      <div className="head">
        <span>Files</span>
        <span className="faint">{graph?.files.length ?? 0} source</span>
      </div>
      <input className="search" placeholder="Filter files…" value={q} onChange={(e) => setQ(e.target.value)} />
      <div className="scroll">
        {groups.map(([d, files]) => (
          <div key={d}>
            <div className="dir">
              <span className="swatch" style={{ background: dirColor(d) }} />
              {d || "/"}
            </div>
            {files.map((p) => {
              const st = statusByPath.get(p);
              const ls = leasesOn(coord, p);
              const lockTitle = ls.map((l) => `${l.target} — ${l.holder}, ${leftOf(l)} left`).join("\n");
              return (
                <div key={p} className={`file ${p === selected ? "sel" : ""} ${liveEdits.has(p) ? "live" : ""}`} onClick={() => onSelect(p)} title={ls.length ? `${p}\n${lockTitle}` : p}>
                  <span className="name">{baseName(p)}</span>
                  {ls.length > 0 && <span className="lock" style={{ color: agentColor(ls[0].holder) }}>🔒</span>}
                  <span className={`st ${st?.status ?? ""}`}>{st ? st.status[0].toUpperCase() : ""}</span>
                </div>
              );
            })}
          </div>
        ))}
        {groups.length === 0 && <div className="empty">No files</div>}
      </div>
    </>
  );
}
