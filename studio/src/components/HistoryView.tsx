import { useEffect, useState } from "react";
import { authorName, fmtDate, shortId, type Client, type LogEntry } from "../api";

interface Props {
  client: Client;
  /** Reload when HEAD moves. */
  revision: string;
  onOpen: (path: string) => void;
}

const SIGIL = { added: "+", modified: "~", removed: "−" } as const;

/** Changes with the files and symbols each one touched, colored by what happened. */
export default function HistoryView({ client, revision, onOpen }: Props) {
  const [log, setLog] = useState<LogEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    client
      .log(100)
      .then((r) => !cancelled && setLog(r.changes))
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [client, revision]);

  if (error) return <div className="error" style={{ padding: 18 }}>{error}</div>;
  if (!log) return <div className="empty">Loading history…</div>;
  if (log.length === 0) return <div className="empty">No changes yet.</div>;

  return (
    <div className="history">
      {log.map((e) => (
        <div key={e.id} className="commit">
          <div className="rail" />
          <div>
            <div className="msg">{e.change.message.split("\n")[0]}</div>
            <div className="meta">
              <span className="mono">{shortId(e.id)}</span>
              <span className="mono faint">{e.change.change_id.slice(0, 12)}</span>
              <span>{authorName(e.change.author)}</span>
              <span>{fmtDate(e.change.timestamp)}</span>
              {e.change.intent && <span className="intent">intent: {e.change.intent}</span>}
            </div>
            <div className="files">
              {(e.files ?? []).map((f) => (
                <div key={f.path} className="fl">
                  <span className={`st ${f.status}`} style={{ fontWeight: 700, width: 12 }}>{f.status[0].toUpperCase()}</span>
                  <span className="fp" onClick={() => onOpen(f.path)}>{f.path}</span>
                  <span className="faint">+{f.added} −{f.removed}</span>
                  {(f.symbols ?? []).slice(0, 14).map((s) => (
                    <span key={s.path + s.status} className={`schip ${s.status}`} title={`${s.kind} ${s.status}`}>
                      {SIGIL[s.status]}{s.path}
                    </span>
                  ))}
                  {(f.symbols?.length ?? 0) > 14 && <span className="faint">+{f.symbols!.length - 14} more</span>}
                </div>
              ))}
            </div>
          </div>
        </div>
      ))}
    </div>
  );
}
