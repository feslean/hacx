import { Fragment, useEffect, useMemo, useState } from "react";
import { authorName, fmtDate, shortId, type Checkpoints, type Client, type LogEntry } from "../api";
import CheckpointsView from "./CheckpointsView";
import { heatColor, useLens, type Heat, type StackEntry, type Tag, type TagDiff } from "../lens";

interface Props {
  client: Client;
  /** Reload when HEAD moves. */
  revision: string;
  /** Reload tags when they change. */
  tagsRev: number;
  onOpen: (path: string) => void;
}

const SIGIL = { added: "+", modified: "~", removed: "−", renamed: "›" } as const;

type Tab = "changes" | "heat" | "tags" | "checkpoints";

/** History: the change log, a churn heatmap, and tags with their patch stacks. */
export default function HistoryView({ client, revision, tagsRev, onOpen }: Props) {
  const [tab, setTab] = useState<Tab>("changes");
  const [tags, setTags] = useState<Tag[]>([]);
  const [cp, setCp] = useState<Checkpoints | null>(null);

  useEffect(() => {
    client
      .tags()
      .then((r) => setTags(r.tags))
      .catch(() => setTags([]));
  }, [client, tagsRev, revision]);

  useEffect(() => {
    client
      .checkpoints()
      .then(setCp)
      .catch(() => setCp(null));
  }, [client, revision]);

  return (
    <div className="history-wrap">
      <div className="subtabs">
        {(["changes", "heat", "tags", "checkpoints"] as Tab[]).map((t) => (
          <button key={t} className={`tab ${tab === t ? "on" : ""}`} onClick={() => setTab(t)}>
            {t === "changes"
              ? "Changes"
              : t === "heat"
                ? "Heat"
                : t === "tags"
                  ? `Tags${tags.length ? ` (${tags.length})` : ""}`
                  : `Checkpoints${cp?.records.length ? ` (${cp.records.length})` : ""}${cp?.drift ? " ⚠" : ""}`}
          </button>
        ))}
      </div>
      {tab === "changes" && <Changes client={client} revision={revision} tags={tags} onOpen={onOpen} />}
      {tab === "heat" && <HeatTable client={client} revision={revision} onOpen={onOpen} />}
      {tab === "tags" && <Tags client={client} tags={tags} />}
      {tab === "checkpoints" && <CheckpointsView client={client} revision={revision} onState={setCp} />}
    </div>
  );
}

function Changes({ client, revision, tags, onOpen }: { client: Client; revision: string; tags: Tag[]; onOpen: (p: string) => void }) {
  const [log, setLog] = useState<LogEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const tagsAt = useMemo(() => {
    const m = new Map<string, string[]>();
    for (const t of tags) m.set(t.target, [...(m.get(t.target) ?? []), t.name]);
    return m;
  }, [tags]);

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
            <div className="msg">
              {(tagsAt.get(e.id) ?? []).map((t) => (
                <span key={t} className="tagchip">⌂ {t}</span>
              ))}
              {e.change.message.split("\n")[0]}
            </div>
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
                  <span className="fp" onClick={() => onOpen(f.path)}>{f.from ? `${f.from} → ` : ""}{f.path}</span>
                  <span className="faint">+{f.added} −{f.removed}</span>
                  {(f.symbols ?? []).slice(0, 14).map((s) => (
                    <span key={s.path + s.status} className={`schip ${s.status}`} title={`${s.kind} ${s.status}${s.from ? ` (was ${s.from})` : ""}`}>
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

const WINDOWS: { label: string; since?: number }[] = [
  { label: "7 days", since: 7 * 86400 },
  { label: "30 days", since: 30 * 86400 },
  { label: "90 days", since: 90 * 86400 },
  { label: "all" },
];

function HeatTable({ client, revision, onOpen }: { client: Client; revision: string; onOpen: (p: string) => void }) {
  const [win, setWin] = useState(3);
  const [heat, setHeat] = useState<Heat | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setHeat(null);
    client
      .heat(1000, WINDOWS[win].since)
      .then((h) => !cancelled && setHeat(h))
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [client, revision, win]);

  if (error) return <div className="error" style={{ padding: 18 }}>{error}</div>;
  return (
    <div className="history heat">
      <div className="heat-head">
        <span className="faint">window</span>
        {WINDOWS.map((w, i) => (
          <button key={w.label} className={`chip lens ${i === win ? "on" : ""}`} onClick={() => setWin(i)}>
            {w.label}
          </button>
        ))}
        {heat && (
          <span className="faint">
            {heat.scanned} change(s){heat.skipped_merges ? `, ${heat.skipped_merges} merge(s) skipped` : ""} · recency-weighted (half-life 14 days)
          </span>
        )}
      </div>
      {!heat && <div className="empty">Measuring churn…</div>}
      {heat && heat.files.length === 0 && <div className="empty">No changes in this window.</div>}
      {heat && heat.files.length > 0 && (
        <table className="heat-table">
          <thead>
            <tr>
              <th />
              <th>file</th>
              <th>changes</th>
              <th>+ / −</th>
              <th>last</th>
              <th>authors</th>
              <th>hottest symbols</th>
            </tr>
          </thead>
          <tbody>
            {heat.files.slice(0, 200).map((f) => (
              <Fragment key={f.path}>
                <tr onClick={() => setOpen(open === f.path ? null : f.path)} className={open === f.path ? "open" : ""}>
                  <td>
                    <span className="heatcell" style={{ background: heatColor(f.heat) }} title={`score ${f.score}`} />
                  </td>
                  <td className="mono">
                    <span
                      className="fp"
                      onClick={(e) => {
                        e.stopPropagation();
                        onOpen(f.path);
                      }}
                    >
                      {f.path}
                    </span>
                  </td>
                  <td>{f.changes}</td>
                  <td className="faint">+{f.added} −{f.removed}</td>
                  <td className="faint">{fmtDate(f.last)}</td>
                  <td className="faint">
                    {f.authors.slice(0, 3).join(", ")}
                    {f.authors.length > 3 ? ` +${f.authors.length - 3}` : ""}
                  </td>
                  <td>
                    {f.symbols.slice(0, 4).map((s) => (
                      <span key={s.symbol} className="schip" style={{ borderColor: heatColor(s.score / (f.symbols[0]?.score || 1)) }}>
                        {s.symbol}×{s.changes}
                      </span>
                    ))}
                    {f.symbols.length > 4 && <span className="faint"> +{f.symbols.length - 4}</span>}
                  </td>
                </tr>
                {open === f.path && f.symbols.length > 0 && (
                  <tr className="syms">
                    <td />
                    <td colSpan={6}>
                      {f.symbols.map((s) => (
                        <span key={s.symbol} className="schip" title={`${s.kind}, last ${fmtDate(s.last)}`} style={{ borderColor: heatColor(s.score / (f.symbols[0]?.score || 1)) }}>
                          {s.symbol}×{s.changes}
                        </span>
                      ))}
                    </td>
                  </tr>
                )}
              </Fragment>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

function Entry({ e, mark }: { e: StackEntry; mark?: "only-a" | "only-b" | "both" }) {
  return (
    <div className={`stack-entry ${mark ?? ""}`}>
      {mark && <span className="sigil">{mark === "only-a" ? "◀" : mark === "only-b" ? "▶" : "="}</span>}
      <span className="mono faint">{e.change_id.slice(0, 10)}</span>
      <span className="msg">{e.summary}</span>
      {e.picked_from && <span className="pick" title={`picked from ${e.picked_from}`}>⇠ {e.picked_from.slice(0, 10)}</span>}
      {(e.verified_on ?? []).map((v) => (
        <span key={v} className="verified" title="verified on this build profile">✓ {v}</span>
      ))}
      {e.merge && <span className="faint">merge</span>}
      <span className="faint when">{authorName(e.author)} · {fmtDate(e.timestamp)}</span>
    </div>
  );
}

function NewTag({ client }: { client: Client }) {
  const [name, setName] = useState("");
  const [message, setMessage] = useState("");
  const [profile, setProfile] = useState("");
  const [error, setError] = useState<string | null>(null);
  const { profiles } = useLens();
  const create = () => {
    setError(null);
    client
      .tagNew(name.trim(), { message: message.trim() || undefined, profile: profile || undefined })
      .then(() => {
        setName("");
        setMessage("");
      })
      .catch((e) => setError(String(e).replace(/^Error: /, "")));
  };
  return (
    <div className="new-tag">
      <input placeholder="New tag at @ (e.g. v1.2)" value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && name.trim() && create()} />
      <input placeholder="Message" value={message} onChange={(e) => setMessage(e.target.value)} />
      {profiles.length > 0 && (
        <select value={profile} onChange={(e) => setProfile(e.target.value)} title="Build profile it ships with">
          <option value="">no profile</option>
          {profiles.map((p) => (
            <option key={p.name} value={p.name}>{p.name}</option>
          ))}
        </select>
      )}
      <button className="btn small" disabled={!name.trim()} onClick={create}>⌂ Tag</button>
      {error && <div className="error">{error}</div>}
    </div>
  );
}

function Tags({ client, tags }: { client: Client; tags: Tag[] }) {
  const [sel, setSel] = useState<string | null>(null);
  const [other, setOther] = useState<string>("");
  const [diff, setDiff] = useState<TagDiff | null>(null);
  const [error, setError] = useState<string | null>(null);
  const tag = tags.find((t) => t.name === sel) ?? tags[0];

  useEffect(() => {
    setDiff(null);
    setError(null);
    if (!tag || !other) return;
    let cancelled = false;
    client
      .tagdiff(tag.name, other)
      .then((d) => !cancelled && setDiff(d))
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [client, tag, other]);

  if (tags.length === 0) {
    return (
      <div className="empty">
        No tags yet: a tag records the stack of patches since the previous one.
        <NewTag client={client} />
      </div>
    );
  }
  return (
    <div className="tags">
      <div className="tag-list">
        <NewTag client={client} />
        {tags.map((t) => (
          <div
            key={t.name}
            className={`tag-row ${t === tag ? "sel" : ""}`}
            onClick={() => {
              setSel(t.name);
              setOther("");
            }}
          >
            <span className="tagchip">⌂ {t.name}</span>
            <span className="faint">{t.stack.length} patch(es)</span>
            {t.profile && <span className="verified">⚙ {t.profile}</span>}
          </div>
        ))}
      </div>
      {tag && (
        <div className="tag-detail">
          <div className="tag-title">
            <span className="tagchip big">⌂ {tag.name}</span>
            <span className="mono">{shortId(tag.target)}</span>
            {tag.profile && <span className="verified">built with ⚙ {tag.profile}</span>}
            <span className="faint">{authorName(tag.author)} · {fmtDate(tag.created)}</span>
          </div>
          {tag.message && <div className="tag-msg">{tag.message}</div>}
          <div className="tag-compare">
            <span className="faint">compare with</span>
            <select value={other} onChange={(e) => setOther(e.target.value)}>
              <option value="">—</option>
              {tags
                .filter((t) => t.name !== tag.name)
                .map((t) => (
                  <option key={t.name} value={t.name}>
                    {t.name}
                  </option>
                ))}
              <option value="@">current head (@)</option>
            </select>
          </div>
          {error && <div className="error">{error}</div>}
          {diff ? (
            <div className="stack">
              <div className="stack-head">
                since {diff.base ? shortId(diff.base) : "the root"}: {diff.only_a.length} only in {diff.a}, {diff.only_b.length} only in {diff.b}, {diff.both.length} in both
              </div>
              {diff.only_a.map((e) => (
                <Entry key={e.id} e={e} mark="only-a" />
              ))}
              {diff.only_b.map((e) => (
                <Entry key={e.id} e={e} mark="only-b" />
              ))}
              {diff.both.map(([a]) => (
                <Entry key={a.id} e={a} mark="both" />
              ))}
            </div>
          ) : (
            <div className="stack">
              <div className="stack-head">
                {tag.stack.length} patch(es) {tag.base ? `since ⌂ ${tag.base}` : "from the root"}
                {tag.truncated ? " (truncated)" : ""}
              </div>
              {tag.stack.map((e) => (
                <Entry key={e.id} e={e} />
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
