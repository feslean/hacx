import { shortId } from "../api";
import { ACTIVE_MS, fmtAgo, useNow, useOrg, type Editor, type OrgEvent, type OrgSession } from "../org";
import { AiMark, EditorBadge } from "./Presence";

interface Props {
  onOpen: (path: string) => void;
}

/** Every repository on the hub → each branch (tree) → who is on it, editing what. */
export default function OrgView({ onOpen }: Props) {
  const st = useOrg();
  const { org, skew, feed } = st;
  const now = useNow();

  if (!org.remote) {
    return (
      <div className="org-empty">
        <h2>Not connected to a hub</h2>
        <p>Link this repository to your organization's hub and Studio shows everyone working on it, live:</p>
        <pre className="mono">hx remote add origin https://hub.example:7420/acme/app --token hxt_…{"\n"}hx push</pre>
        <p className="faint">Run a hub with <span className="mono">hxhub serve</span>; create users with <span className="mono">hxhub user add &lt;name&gt;</span>.</p>
      </div>
    );
  }

  const repos = new Map<string, Map<string, OrgSession[]>>();
  for (const s of org.sessions) {
    if (!repos.has(s.repo)) repos.set(s.repo, new Map());
    const b = repos.get(s.repo)!;
    const key = s.branch ?? "(detached)";
    if (!b.has(key)) b.set(key, []);
    b.get(key)!.push(s);
  }
  const order = [...repos.keys()].sort((a, b) => Number(b === org.remote!.repo) - Number(a === org.remote!.repo) || a.localeCompare(b));
  const machines = new Set(org.sessions.map((s) => `${s.user}@${s.machine}`)).size;

  return (
    <div className="org">
      <div className="org-head">
        <span className={`dot ${org.connected ? "on" : ""}`} />
        <b>{org.remote.url.replace(/\/[^/]+\/[^/]+$|\/[^/]+$/, "")}</b>
        <span className="faint">signed in as</span> <b>{org.user ?? "?"}</b>
        <span className="faint">· {org.sessions.length} session(s) on {machines} machine(s) · {repos.size} repo(s)</span>
        {org.error && <span className="bad" title={org.error}>· {org.error.slice(0, 90)}</span>}
      </div>
      <div className="org-body">
        <div className="org-repos">
          {order.map((repo) => (
            <section key={repo} className={`org-repo ${repo === org.remote!.repo ? "here" : ""}`}>
              <h3>
                {repo}
                {repo === org.remote!.repo && <span className="chip">this repository</span>}
              </h3>
              {[...repos.get(repo)!.entries()].sort().map(([branch, sessions]) => (
                <div key={branch} className="org-branch">
                  <div className="org-branch-name">⎇ {branch}</div>
                  <div className="org-sessions">
                    {sessions.map((s) => (
                      <SessionCard key={s.id} s={s} mine={s.id === org.session} here={repo === org.remote!.repo} now={now} skew={skew} onOpen={onOpen} />
                    ))}
                  </div>
                </div>
              ))}
            </section>
          ))}
          {order.length === 0 && <div className="empty">Nobody is connected yet.</div>}
        </div>
        <aside className="org-feed">
          <div className="head"><span>Activity</span></div>
          {collapse(feed).map(({ e, n }) => (
            <FeedRow key={e.seq} e={e} n={n} now={now} skew={skew} here={e.repo === org.remote!.repo} onOpen={onOpen} />
          ))}
          {feed.length === 0 && <div className="empty">Quiet so far.</div>}
        </aside>
      </div>
    </div>
  );
}

function SessionCard({ s, mine, here, now, skew, onOpen }: { s: OrgSession; mine: boolean; here: boolean; now: number; skew: number; onOpen: (p: string) => void }) {
  const files = Object.entries(s.files).sort(([, a], [, b]) => (b.last_edit ?? 0) - (a.last_edit ?? 0));
  const activeAny = files.some(([, f]) => f.last_edit && now + skew - f.last_edit < ACTIVE_MS);
  return (
    <div className={`org-session ${activeAny ? "active" : ""} ${mine ? "mine" : ""}`}>
      <div className="org-who">
        <b>{s.user}</b>
        <span className="faint">on {s.machine}</span>
        {mine && <span className="chip">you</span>}
        <span className="chip mono" title="head">{shortId(s.head)}</span>
      </div>
      {s.agents.length > 0 && (
        <div className="org-agents">
          {s.agents.map((a) => (
            <span key={a} className="org-agent">
              <AiMark /> {a}
            </span>
          ))}
        </div>
      )}
      {s.leases.length > 0 && <div className="faint org-leases">🔒 {s.leases.map((l) => `${l.target} (${l.holder})`).join(", ")}</div>}
      {files.length === 0 && <div className="faint">no uncommitted edits</div>}
      {files.map(([path, f]) => {
        const ago = f.last_edit ? Math.max(0, now + skew - f.last_edit) : null;
        const e: Editor = {
          key: `${s.id}:${path}`,
          user: s.user,
          agent: f.agent,
          machine: s.machine,
          session: s.id,
          branch: s.branch,
          mine,
          active: ago !== null && ago < ACTIVE_MS,
          ago,
          symbols: f.symbols,
          hasText: f.has_text,
        };
        return (
          <div key={path} className={`org-file ${e.active ? "active" : ""} ${here ? "clickable" : ""}`} onClick={here ? () => onOpen(path) : undefined} title={here ? "Open" : undefined}>
            <span className="mono">{path}</span>
            <span className={`st ${f.status}`}>{f.status[0]?.toUpperCase()}</span>
            <span className="faint">+{f.added} −{f.removed}</span>
            {(f.last_edit || f.agent) && <EditorBadge e={e} compact />}
            {f.symbols.length > 0 && <span className="faint org-syms">{f.symbols.slice(0, 4).join(", ")}</span>}
            {ago !== null && <span className="faint org-ago">{fmtAgo(ago)}</span>}
          </div>
        );
      })}
    </div>
  );
}

/** Newest first; a run of edits by the same editor to the same file is one row. */
function collapse(feed: OrgEvent[]): { e: OrgEvent; n: number }[] {
  const out: { e: OrgEvent; n: number }[] = [];
  for (const e of [...feed].reverse()) {
    const last = out[out.length - 1];
    if (last && e.type === "edit" && last.e.type === "edit" && last.e.session === e.session && last.e.agent === e.agent && last.e.path === e.path) {
      last.n += 1;
      continue;
    }
    out.push({ e, n: 1 });
  }
  return out;
}

function FeedRow({ e, n, now, skew, here, onOpen }: { e: OrgEvent; n: number; now: number; skew: number; here: boolean; onOpen: (p: string) => void }) {
  const ago = fmtAgo(Math.max(0, now + skew - e.at));
  const who = (
    <>
      {e.agent && <AiMark />}
      <b>{e.user}</b>
      {e.agent && <span>:{e.agent}</span>}
    </>
  );
  let what: React.ReactNode;
  switch (e.type) {
    case "edit":
      what = (
        <>
          edited <span className={`mono ${here ? "link" : ""}`} onClick={here && e.path ? () => onOpen(e.path!) : undefined}>{e.path}</span>
          {e.symbols && e.symbols.length > 0 && <span className="faint"> · {e.symbols.slice(0, 3).join(", ")}</span>}
          {n > 1 && <span className="faint"> ×{n}</span>}
        </>
      );
      break;
    case "joined":
      what = <>joined on {e.machine} ({e.branch ?? "detached"})</>;
      break;
    case "left":
      what = <>left ({e.machine})</>;
      break;
    case "ref":
      what = (
        <>
          pushed <span className="mono">{e.branch}</span> → <span className="mono">{shortId(e.id)}</span>
        </>
      );
      break;
    default:
      return null;
  }
  return (
    <div className="feed-row">
      <span className="faint feed-repo">{e.repo}</span>
      <span>
        {who} {what}
      </span>
      <span className="faint feed-ago">{ago}</span>
    </div>
  );
}
