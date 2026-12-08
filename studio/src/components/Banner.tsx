import { useEffect, useMemo, useState } from "react";
import { authorName, baseName, CLASS_LABEL, fmtDate, symbolClass, type Client, type FileNode, type Graph, type Symbol, type SymbolEvent } from "../api";
import type { Nav } from "../App";
import { agentColor, leasesOn, leftOf, useCoord } from "../coord";

interface Props {
  client: Client;
  file: FileNode;
  symbol: Symbol;
  graph: Graph;
  onNavigate: (n: Nav) => void;
  onClose: () => void;
}

interface Rel {
  path: string;
  symbol?: string;
  count: number;
  guess: boolean;
  line?: number;
}

/** Function header banner: what the selected API is, what it calls, who calls it. */
export default function Banner({ client, file, symbol, graph, onNavigate, onClose }: Props) {
  const cls = symbolClass(symbol);
  const leases = leasesOn(useCoord(), `${file.path}::${symbol.path}`);
  const [last, setLast] = useState<SymbolEvent | null | undefined>(undefined);

  useEffect(() => {
    let cancelled = false;
    setLast(undefined);
    client
      .why(symbol.path, file.path, 1)
      .then((r) => !cancelled && setLast(r.events[0] ?? null))
      .catch(() => !cancelled && setLast(null));
    return () => {
      cancelled = true;
    };
  }, [client, file.path, symbol.path]);

  const { calls, callers } = useMemo(() => {
    const calls: Rel[] = [];
    const callers: Rel[] = [];
    for (const e of graph.edges) {
      if (e.kind !== "call") continue;
      if (e.from === file.path && e.from_symbol === symbol.path) {
        calls.push({ path: e.to, symbol: e.to_symbol, count: e.count, guess: e.confidence === "name" });
      }
      if (e.to === file.path && e.to_symbol === symbol.path) {
        callers.push({ path: e.from, symbol: e.from_symbol, count: e.count, guess: e.confidence === "name", line: e.line });
      }
    }
    return { calls, callers };
  }, [graph, file.path, symbol.path]);

  const relList = (items: Rel[], empty: string) =>
    items.length === 0 ? (
      <div className="faint" style={{ fontSize: 12 }}>{empty}</div>
    ) : (
      items.slice(0, 12).map((r, i) => (
        <button key={i} className="rel" onClick={() => onNavigate({ path: r.path, symbol: r.symbol, line: r.line })} title={`${r.path}${r.guess ? " (matched by name)" : ""}`}>
          {r.symbol ?? "(top level)"} <span className="f">· {r.path === file.path ? "this file" : baseName(r.path)}{r.count > 1 ? ` ×${r.count}` : ""}{r.guess ? " ?" : ""}</span>
        </button>
      ))
    );

  return (
    <div className={`banner cls-${cls}`}>
      <button className="close" onClick={onClose} title="Close">×</button>
      <div className="top">
        <span className="title">{symbol.path}</span>
        <span className={`kchip cls-${cls}`}>{CLASS_LABEL[cls]}</span>
        <span className="kchip faint">{symbol.kind}</span>
        <span className="faint mono" style={{ fontSize: 11.5 }}>L{symbol.start_line}–{symbol.end_line}</span>
      </div>
      {leases.map((l) => (
        <div key={l.target} className="lease" style={{ borderColor: agentColor(l.holder) }}>
          🔒 <b style={{ color: agentColor(l.holder) }}>{l.holder}</b> holds <span className="mono">{l.target}</span> · {leftOf(l)} left
          {l.note && <span className="faint"> — {l.note}</span>}
        </div>
      ))}
      {symbol.signature && <div className="sig">{symbol.signature}</div>}
      {symbol.doc ? <div className="doc">{symbol.doc}</div> : <div className="doc faint">No doc comment.</div>}
      <div className="rels">
        <div>
          <div className="rel-h">Calls →</div>
          {relList(calls, "No outgoing calls found")}
        </div>
        <div>
          <div className="rel-h">← Called by</div>
          {relList(callers, "No callers found")}
        </div>
      </div>
      <div className="last">
        {last === undefined && "Looking up history…"}
        {last === null && "Not in any recorded change yet."}
        {last && (
          <>
            Last {last.status} in <span className="mono">{last.id.slice(0, 12)}</span> · {last.summary} · {authorName(last.author)} · {fmtDate(last.timestamp)}
            {last.intent && <span className="intent"> · intent: {last.intent}</span>}
          </>
        )}
      </div>
    </div>
  );
}
