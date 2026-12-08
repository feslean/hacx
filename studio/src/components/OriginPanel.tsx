import { useEffect, useState } from "react";
import { authorName, fmtDate, shortId, type Client, type Origin, type Symbol, type SymbolEvent } from "../api";
import type { Nav } from "../App";

interface Props {
  client: Client;
  path: string;
  line: number;
  symbols: Symbol[];
  onClose: () => void;
  onNavigate: (n: Nav) => void;
}

/** Line → change: who wrote this line, why, and the history of the symbol around it. */
export default function OriginPanel({ client, path, line, symbols, onClose, onNavigate }: Props) {
  const [origin, setOrigin] = useState<Origin | null>(null);
  const [history, setHistory] = useState<SymbolEvent[]>([]);
  const [error, setError] = useState<string | null>(null);

  const enclosing = symbols
    .filter((s) => s.start_line <= line && line <= s.end_line && s.kind !== "prototype")
    .sort((a, b) => a.end_line - a.start_line - (b.end_line - b.start_line))[0];

  useEffect(() => {
    let cancelled = false;
    setOrigin(null);
    setError(null);
    client
      .origin(path, line)
      .then((o) => !cancelled && setOrigin(o))
      .catch((e) => !cancelled && setError(String(e)));
    setHistory([]);
    if (enclosing) {
      client
        .why(enclosing.path, path, 20)
        .then((r) => !cancelled && setHistory(r.events))
        .catch(() => {});
    }
    return () => {
      cancelled = true;
    };
  }, [client, path, line, enclosing?.path]);

  const l = origin?.lines[0];
  const meta = l?.change ? origin?.changes[l.change] : undefined;

  return (
    <div className="drawer">
      <h4>
        Line {line}
        {enclosing && (
          <>
            in{" "}
            <button className="rel mono" style={{ background: "none", border: 0, color: "var(--c-api)", cursor: "pointer", padding: 0 }} onClick={() => onNavigate({ path, symbol: enclosing.path })}>
              {enclosing.path}
            </button>
          </>
        )}
        <button className="x" onClick={onClose} title="Close">×</button>
      </h4>
      {error && <div className="error">{error}</div>}
      {!origin && !error && <div className="faint">Tracing…</div>}
      {l && !l.change && <div className="muted">Uncommitted: this line exists only in the working copy.</div>}
      {l?.change && meta && (
        <div className="kv">
          <span className="k">change</span>
          <span className="v">{shortId(l.change)} <span className="faint">({meta.change_id.slice(0, 12)})</span></span>
          <span className="k">summary</span>
          <span className="v" style={{ fontFamily: "var(--sans)" }}>{meta.summary}</span>
          {meta.intent && (
            <>
              <span className="k">intent</span>
              <span className="v intent" style={{ fontFamily: "var(--sans)" }}>{meta.intent}</span>
            </>
          )}
          <span className="k">author</span>
          <span className="v">{authorName(meta.author)} · {fmtDate(meta.timestamp)}</span>
          {meta.git && (
            <>
              <span className="k">git</span>
              <span className="v">{meta.git}</span>
            </>
          )}
          {l.orig_line && l.orig_line !== line && (
            <>
              <span className="k">was line</span>
              <span className="v">{l.orig_line}</span>
            </>
          )}
        </div>
      )}
      {history.length > 0 && (
        <>
          <h4 style={{ marginTop: 14 }}>History of {enclosing?.path}</h4>
          <div className="timeline">
            {history.map((h) => (
              <div key={h.id + h.symbol} className={`tl ${h.status}`}>
                <span className="mono">{shortId(h.id)}</span> {h.status} · {h.summary}{" "}
                <span className="faint">· {authorName(h.author)} · {fmtDate(h.timestamp)}</span>
                {h.intent && <div className="intent" style={{ fontSize: 12 }}>intent: {h.intent}</div>}
              </div>
            ))}
          </div>
        </>
      )}
    </div>
  );
}
