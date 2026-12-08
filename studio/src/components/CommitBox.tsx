import { useState } from "react";
import { baseName, type Client, type MergeInfo, type Status } from "../api";

interface Props {
  client: Client;
  status: Status | null;
  merge: MergeInfo | null;
  /** After a commit or an abort. */
  onChanged: () => void;
  onOpen: (path: string) => void;
}

/** Record the working copy from Studio; shows an unfinished merge first. */
export default function CommitBox({ client, status, merge, onChanged, onOpen }: Props) {
  const [message, setMessage] = useState("");
  const [intent, setIntent] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const changed = status?.files.length ?? 0;
  const merging = merge?.merging ? merge : null;
  const unresolved = merging?.unresolved ?? [];
  if (!changed && !merging && !done) return null;

  const run = async (f: () => Promise<string>) => {
    setBusy(true);
    setError(null);
    try {
      setDone(await f());
      onChanged();
    } catch (e) {
      setError(String(e).replace(/^Error: /, ""));
    } finally {
      setBusy(false);
    }
  };
  const commit = () =>
    run(async () => {
      const r = await client.commit(message, intent || undefined);
      setMessage("");
      setIntent("");
      return `committed ${r.id.slice(0, 12)} · ${r.files} file(s)${r.lease_warnings.length ? ` · ${r.lease_warnings.length} lease warning(s)` : ""}`;
    });
  const abort = () =>
    run(async () => {
      const r = await client.mergeAbort();
      return `merge aborted · ${r.restored.length} file(s) restored`;
    });

  return (
    <div className="commit-box">
      {merging && (
        <div className="merging">
          <div>
            ⑃ merging <b>{merging.label}</b>
            {unresolved.length > 0 ? <span className="bad"> · {unresolved.length} unresolved</span> : <span className="good"> · all resolved</span>}
          </div>
          {unresolved.map((p) => (
            <button key={p} className="rel" onClick={() => onOpen(p)} title="Edit the marked regions, save, then commit">
              ✎ {baseName(p)} <span className="f">· {p}</span>
            </button>
          ))}
          <button className="btn small" disabled={busy} onClick={abort}>Abort merge</button>
        </div>
      )}
      {(changed > 0 || merging) && (
        <>
          <textarea
            placeholder={merging ? "Merge message" : `Commit ${changed} changed file(s)…`}
            value={message}
            onChange={(e) => setMessage(e.target.value)}
            rows={2}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && message.trim() && !unresolved.length) commit();
            }}
          />
          <input placeholder="Intent: what is it for? (optional)" value={intent} onChange={(e) => setIntent(e.target.value)} />
          <button className="btn primary small" disabled={busy || !message.trim() || unresolved.length > 0} onClick={commit} title="Ctrl+Enter">
            Commit
          </button>
        </>
      )}
      {error && <div className="error">{error}</div>}
      {done && !error && <div className="faint ok">{done}</div>}
    </div>
  );
}
