import { useCallback, useEffect, useState } from "react";
import { authorName, fmtDate, shortId, type CheckpointOut, type Checkpoints, type Client } from "../api";

/**
 * Checkpoints: the states published to GitHub or GitLab, one commit each, newest first;
 * a Publish box; and a banner when the remote has work that has to be merged
 * before the next checkpoint.
 */
export default function CheckpointsView({ client, revision, onState }: { client: Client; revision: string; onState?: (s: Checkpoints | null) => void }) {
  const [state, setState] = useState<Checkpoints | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [message, setMessage] = useState("");
  const [tag, setTag] = useState("");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<CheckpointOut | null>(null);

  const load = useCallback(() => {
    client
      .checkpoints()
      .then((s) => {
        setState(s);
        onState?.(s);
        setError(null);
      })
      .catch((e) => {
        setError(String(e).replace(/^Error: /, ""));
        onState?.(null);
      });
  }, [client, onState]);

  useEffect(load, [load, revision]);

  const run = (dry_run: boolean) => {
    setBusy(true);
    setError(null);
    setResult(null);
    client
      .checkpoint(message.trim(), { tag: tag.trim() || undefined, dry_run })
      .then((r) => {
        setResult(r);
        if (r.status === "published") {
          setMessage("");
          setTag("");
        }
        load();
      })
      .catch((e) => setError(String(e).replace(/^Error: /, "")))
      .finally(() => setBusy(false));
  };

  const mirror = state?.mirror;
  const canPublish = state?.publisher !== false;
  const drift = state?.drift ?? (result?.status === "drift" ? { branch: result.branch, imported: result.imported } : null);

  return (
    <div className="checkpoints">
      <div className="cp-target">
        {mirror ? (
          <>
            <span className="faint">{mirror.source}</span> → <span className="mono">{mirror.url}</span> <span className="faint">{mirror.branch}</span>
            <span className="faint"> · {mirror.history === "full" ? "full history" : "one commit per checkpoint"} · published by {state?.via}</span>
          </>
        ) : (
          <span className="faint">No checkpoint target yet. Publishing uses this project's git remote “origin”, or set one with <code>hx checkpoint config --url …</code>.</span>
        )}
      </div>

      {drift && (
        <div className="cp-drift">
          <b>The remote has work that isn't here yet</b> ({drift.imported || "some"} commit{drift.imported === 1 ? "" : "s"}, now on branch <code>{drift.branch}</code>). Merge it, then publish:
          <code className="cmd">hx merge {drift.branch}</code>
          Nothing on the remote is overwritten while this is pending.
        </div>
      )}

      {(state?.requests?.length ?? 0) > 0 && (
        <div className="cp-requests">
          <div className="cp-requests-h">
            Open pull/merge requests
            <span className="faint">
              {state?.closes_requests ? " · merge one and publish; the hub then closes it" : " · merge one and publish, then close it there"}
            </span>
          </div>
          {state!.requests!.map((r) => (
            <div key={r.n} className="cp-request">
              <a href={r.url} target="_blank" rel="noreferrer" className="mono">#{r.n}</a>
              <span className="msg">{r.title}</span>
              <span className="faint">{r.author}</span>
              {r.merged_in ? (
                <span className="tagchip">published in #{r.merged_in}: close it by hand</span>
              ) : (
                <code className="cmd">hx merge {r.branch}</code>
              )}
            </div>
          ))}
        </div>
      )}

      <div className="new-tag cp-publish">
        <input
          placeholder={canPublish ? "What this checkpoint is" : "You may not publish on this hub (preview only)"}
          value={message}
          onChange={(e) => setMessage(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && message.trim() && canPublish && !busy && run(false)}
        />
        <input className="cp-tag" placeholder="Tag (optional, e.g. v1.0)" value={tag} onChange={(e) => setTag(e.target.value)} />
        <button className="btn small" disabled={busy} onClick={() => run(true)} title="Show what would be published">Preview</button>
        <button className="btn small primary" disabled={busy || !message.trim() || !canPublish} onClick={() => run(false)} title="Publish: one commit, fast-forward only, never forced">
          {busy ? "Publishing…" : "⇪ Publish"}
        </button>
      </div>

      {error && <div className="error">{error}</div>}
      {result?.status === "dry_run" && (
        <div className="cp-result">
          Checkpoint {result.n} would carry {result.changes.length} change{result.changes.length === 1 ? "" : "s"}
          {result.parent ? <> on top of <span className="mono">{shortId(result.parent)}</span></> : " (the first one)"}:
          <ul>
            {[...result.changes].reverse().slice(0, 30).map((c, i) => (
              <li key={i}>{c}</li>
            ))}
          </ul>
        </div>
      )}
      {result?.status === "nothing_new" && <div className="cp-result faint">Nothing new: the remote already has this state.</div>}
      {result?.status === "published" && (
        <div className="cp-result">
          Published checkpoint {result.record.n}: <span className="mono">{shortId(result.record.sha)}</span>
          {result.web && (
            <>
              {" "}
              · <a href={result.web} target="_blank" rel="noreferrer">{result.web}</a>
            </>
          )}
        </div>
      )}

      <div className="cp-list">
        {state && state.records.length === 0 && <div className="empty">No checkpoints yet.</div>}
        {[...(state?.records ?? [])].reverse().map((r) => {
          const web = r.web;
          return (
            <div key={r.n} className="stack-entry cp-entry">
              <span className="cp-n">#{r.n}</span>
              {r.tag && <span className="tagchip">⌂ {r.tag}</span>}
              <span className="msg">{r.message}</span>
              <span className="faint">{r.changes} change{r.changes === 1 ? "" : "s"}</span>
              {web ? (
                <a className="mono" href={web} target="_blank" rel="noreferrer">{shortId(r.sha)}</a>
              ) : (
                <span className="mono">{shortId(r.sha)}</span>
              )}
              <span className="faint when">{authorName(r.by)} · {fmtDate(r.at)}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
}
