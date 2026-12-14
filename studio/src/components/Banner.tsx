import { useEffect, useState } from "react";
import { authorName, CLASS_LABEL, fmtDate, symbolClass, type Client, type FileNode, type Symbol, type SymbolEvent } from "../api";
import { agentColor, leasesOn, leftOf, useCoord } from "../coord";

interface Props {
  client: Client;
  file: FileNode;
  symbol: Symbol;
  onClose: () => void;
}

/** Function header banner: what the selected API is, its lease and last change (calls are in the inspector). */
export default function Banner({ client, file, symbol, onClose }: Props) {
  const cls = symbolClass(symbol);
  const coord = useCoord();
  const target = `${file.path}::${symbol.path}`;
  const leases = leasesOn(coord, target);
  const mine = leases.find((l) => l.holder === coord.me && l.target === target);
  const others = leases.filter((l) => l.holder !== coord.me);
  const [last, setLast] = useState<SymbolEvent | null | undefined>(undefined);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => setNote(null), [file.path, symbol.path]);

  const act = (p: Promise<unknown>) => p.then(() => setNote(null)).catch((e) => setNote(String(e).replace(/^Error: /, "")));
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
          {l.holder === coord.me && (
            <button className="btn small" onClick={() => act(client.release(l.target))}>Release</button>
          )}
        </div>
      ))}
      <div className="actions">
        {!mine && others.length === 0 && (
          <button className="btn small" onClick={() => act(client.claim(target))} title="Lease this symbol for 30 minutes so agents keep off it">🔒 Claim</button>
        )}
        {!mine && others.length > 0 && (
          <button className="btn small" onClick={() => act(client.claim(target, "30m", undefined, true))} title="Take the lease over">🔒 Claim anyway</button>
        )}
        {mine && <button className="btn small" onClick={() => act(client.claim(target))} title="Renew for 30 minutes">↻ Renew</button>}
        {note && <span className="faint note">{note}</span>}
      </div>
      {symbol.signature && <div className="sig">{symbol.signature}</div>}
      {symbol.doc ? <div className="doc">{symbol.doc}</div> : <div className="doc faint">No doc comment.</div>}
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
