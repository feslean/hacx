import { useEffect, useMemo, useState } from "react";
import { baseName, CLASS_LABEL, symbolClass, type Calls, type Client, type Graph } from "../api";
import type { Nav, NavHow } from "../App";
import { copyText, exitLabel, exitsText, isFunction, returnsOf, symbolOf, textOf, usesOf, usesText, wantsNewTab, type Exits, type Place, type Target, type Use } from "../codeintel";

interface Props {
  client: Client;
  graph: Graph | null;
  /** The function the cursor is in (or the selected one). */
  focus: Target | null;
  revision: number;
  /** Show a place in the current code tab, or (`newTab`) in a new one. */
  onNavigate: (n: Nav, how?: NavHow) => void;
  /** Open a place beside the current file, as its caller or callee. */
  onSide: (n: Nav, role?: "caller" | "callee") => void;
}

interface Rel {
  name: string;
  path: string;
  /** Qualified symbol, when the graph knows it. */
  symbol?: string;
  /** Definition line (callees) or call-site line (callers). */
  line?: number;
  /** Call-site lines inside the focused function (callees). */
  sites: number[];
  guess: boolean;
}

/** A small button that copies `text()` and says so for a moment. */
function Copy({ text, title }: { text: () => string; title: string }) {
  const [done, setDone] = useState<boolean | null>(null);
  useEffect(() => {
    if (done === null) return;
    const t = setTimeout(() => setDone(null), 1400);
    return () => clearTimeout(t);
  }, [done]);
  return (
    <button className={`ins-copy ${done ? "ok" : ""}`} title={title} onClick={() => copyText(text()).then(setDone)}>
      {done === null ? "copy" : done ? "copied" : "failed"}
    </button>
  );
}

/** A link: click shows it in this tab, Ctrl+click (or middle click) in a new tab, Shift+click beside. */
function Link({ n, role, onNavigate, onSide, children, title }: { n: Nav; role?: "caller" | "callee"; onNavigate: Props["onNavigate"]; onSide: Props["onSide"]; children: React.ReactNode; title?: string }) {
  return (
    <button
      className="ins-link"
      title={`${title ?? `${n.path}${n.line ? `:${n.line}` : ""}`}\nClick: show here · Ctrl+click: new tab · Shift+click: beside`}
      onClick={(e) => (wantsNewTab(e) ? onNavigate(n, { newTab: true }) : e.shiftKey ? onSide(n, role) : onNavigate(n))}
      onAuxClick={(e) => {
        if (e.button === 1) {
          e.preventDefault();
          onNavigate(n, { newTab: true });
        }
      }}
    >
      {children}
    </button>
  );
}

function ExitList({ ex, path, onNavigate, onSide }: { ex: Exits; path: string; onNavigate: Props["onNavigate"]; onSide: Props["onSide"] }) {
  return (
    <div className="ins-exits">
      {ex.exits.length === 0 && <div className="faint">{ex.falls_through ? "Returns nothing: runs to the end." : "No exits found."}</div>}
      {ex.exits.map((e, i) => (
        <Link key={i} n={{ path, symbol: ex.symbol, line: e.line }} onNavigate={onNavigate} onSide={onSide}>
          <span className={`ex-k ex-${e.kind}`} title={e.kind === "macro" ? `${e.via} returns early here` : undefined}>{exitLabel(e)}</span>
          <span className="ex-v">{e.value || "(nothing)"}</span>
          <span className="ex-l">L{e.line}</span>
        </Link>
      ))}
      {ex.exits.length > 0 && ex.falls_through && <div className="faint ex-fall">…or runs to the end without a value</div>}
    </div>
  );
}

/** A callee row that unfolds to show what that function can return. */
function Callee({ r, from, client, graph, onNavigate, onSide }: { r: Rel; from: Target; client: Client; graph: Graph | null; onNavigate: Props["onNavigate"]; onSide: Props["onSide"] }) {
  const [open, setOpen] = useState(false);
  const [ex, setEx] = useState<Exits | null | "loading">(null);
  const sym = r.symbol ? symbolOf(graph, { path: r.path, symbol: r.symbol }) : undefined;
  const toggle = () => {
    setOpen((o) => !o);
    if (!ex && r.symbol) {
      setEx("loading");
      returnsOf(client, r.path, r.symbol).then(setEx);
    }
  };
  return (
    <div className="ins-rel">
      <div className="ins-row">
        <button className="ins-twisty" onClick={toggle} disabled={!r.symbol} title="What it can return">
          {open ? "▾" : "▸"}
        </button>
        <Link n={{ path: r.path, symbol: r.symbol, line: r.symbol ? undefined : r.line }} role="callee" onNavigate={onNavigate} onSide={onSide} title={sym?.signature ?? r.path}>
          <span className="nm">{r.symbol ?? r.name}</span>
          <span className="f">
            {baseName(r.path)}
            {r.guess ? " ?" : ""}
          </span>
        </Link>
        {r.sites.slice(0, 3).map((l) => (
          <button key={l} className="ins-site" title="The call, in this function (Ctrl+click: new tab)" onClick={(e) => onNavigate({ path: from.path, symbol: from.symbol, line: l }, { newTab: wantsNewTab(e) })}>
            L{l}
          </button>
        ))}
      </div>
      {open && (
        <div className="ins-sub">
          {sym?.signature && <div className="ins-sig">{sym.signature}</div>}
          {ex === "loading" && <div className="faint">Reading…</div>}
          {ex && ex !== "loading" && <ExitList ex={ex} path={r.path} onNavigate={onNavigate} onSide={onSide} />}
          {ex === null && open && r.symbol && <div className="faint">Not readable.</div>}
        </div>
      )}
    </div>
  );
}

/**
 * The side panel for the function at the cursor: what it returns, who calls
 * it, what it calls (each unfolding to its own returns), and its references.
 */
export default function Inspector({ client, graph, focus, revision, onNavigate, onSide }: Props) {
  const sym = focus ? symbolOf(graph, focus) : undefined;
  const key = focus ? `${focus.path}::${focus.symbol}` : "";
  const [ex, setEx] = useState<Exits | null | "loading">(null);
  const [exact, setExact] = useState<{ calls: Calls; note: string | null } | "loading" | null>(null);
  const [refs, setRefs] = useState<{ server: string; refs: Place[]; note: string | null; total?: number } | "loading" | null>(null);
  const [byName, setByName] = useState(false);
  const [uses, setUses] = useState<Use[] | null>(null);

  // Definitions the function's body names.
  useEffect(() => {
    setUses(null);
    if (!focus || !sym || !graph) return;
    let cancelled = false;
    textOf(client, focus.path).then((t) => !cancelled && setUses(t === null ? [] : usesOf(graph, focus.path, sym, t)));
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client, key, revision, graph, !!sym]);

  // Returns of the focused function.
  useEffect(() => {
    setEx(null);
    if (!focus || !sym || !isFunction(sym)) return;
    let cancelled = false;
    setEx("loading");
    returnsOf(client, focus.path, focus.symbol).then((r) => !cancelled && setEx(r));
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client, key, revision, !!sym]);

  // Exact callers/callees (language server when installed, kept running by hxd).
  useEffect(() => {
    setExact(null);
    setRefs(null);
    if (!focus || !sym) return;
    let cancelled = false;
    const t = setTimeout(() => {
      setExact("loading");
      client
        .calls(focus.path, focus.symbol, byName)
        .then((r) => !cancelled && setExact({ calls: r.calls, note: r.note }))
        .catch(() => !cancelled && setExact(null));
    }, 250);
    return () => {
      cancelled = true;
      clearTimeout(t);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client, key, byName, revision]);

  const findRefs = () => {
    if (!focus) return;
    setRefs("loading");
    client
      .refs(focus.path, focus.symbol, byName)
      .then(setRefs)
      .catch((e) => setRefs({ server: "error", refs: [], note: String(e) }));
  };

  const { callers, callees } = useMemo(() => {
    const callers: Rel[] = [];
    const callees: Rel[] = [];
    if (!focus || !graph) return { callers, callees };
    // Call sites inside the focused function, by callee, from the graph.
    const sites = new Map<string, number[]>();
    for (const e of graph.edges) {
      if (e.kind !== "call" || e.from !== focus.path || e.from_symbol !== focus.symbol || !e.line) continue;
      const k = `${e.to}::${e.to_symbol}`;
      sites.set(k, [...(sites.get(k) ?? []), e.line]);
    }
    const resolve = (path: string, name: string, line: number) => {
      // A server names `parse` or `Parser::parse`: find the definition at that line.
      const f = graph.files.find((x) => x.path === path);
      const s = f?.symbols.find((s) => s.start_line <= line && line <= s.end_line && (s.path === name || s.path.endsWith(name) || s.name === name.split(/::|\./).pop()));
      return s?.path;
    };
    if (exact && exact !== "loading") {
      for (const c of exact.calls.callers) callers.push({ name: c.name, path: c.path, symbol: resolve(c.path, c.name, c.line), line: c.line, sites: [], guess: c.detail === "name match" });
      for (const c of exact.calls.callees) {
        const s = resolve(c.path, c.name, c.line);
        callees.push({ name: c.name, path: c.path, symbol: s, line: c.line, sites: sites.get(`${c.path}::${s}`) ?? [], guess: c.detail === "name match" });
      }
    } else {
      for (const e of graph.edges) {
        if (e.kind !== "call") continue;
        if (e.to === focus.path && e.to_symbol === focus.symbol)
          callers.push({ name: e.from_symbol ?? "(top level)", path: e.from, symbol: e.from_symbol, line: e.line, sites: [], guess: e.confidence === "name" });
        if (e.from === focus.path && e.from_symbol === focus.symbol && e.to_symbol) {
          const k = `${e.to}::${e.to_symbol}`;
          if (!callees.some((c) => `${c.path}::${c.symbol}` === k)) callees.push({ name: e.to_symbol, path: e.to, symbol: e.to_symbol, sites: sites.get(k) ?? [], guess: e.confidence === "name" });
        }
      }
    }
    return { callers, callees };
  }, [graph, focus, exact]);

  const refGroups = useMemo(() => {
    const g = new Map<string, Place[]>();
    if (refs && refs !== "loading") for (const r of refs.refs) g.set(r.path, [...(g.get(r.path) ?? []), r]);
    return [...g.entries()];
  }, [refs]);

  if (!focus || !sym) return <div className="empty">Put the cursor in a function to see what it returns, who calls it and what it calls.</div>;
  const cls = symbolClass(sym);
  const source = exact === "loading" ? "asking…" : exact ? (exact.calls.server === "names" ? "by name" : `via ${exact.calls.server}`) : "from the map";

  return (
    <div className="inspector">
      <div className={`ins-head cls-${cls}`}>
        <div className="ins-title">
          <Link n={{ path: focus.path, symbol: focus.symbol }} onNavigate={onNavigate} onSide={onSide}>
            {sym.path}
          </Link>
        </div>
        <div className="ins-meta">
          <span className={`kchip cls-${cls}`}>{CLASS_LABEL[cls]}</span> <span className="faint">{sym.kind} · {baseName(focus.path)}:{sym.start_line}</span>
        </div>
        {sym.signature && <div className="ins-sig">{sym.signature}</div>}
        {sym.doc && <div className="ins-doc">{sym.doc}</div>}
        <div className="ins-actions">
          <Copy
            title="Copy everything shown here (signature, doc, returns, callers, calls, uses) as plain text"
            text={() =>
              [
                `${sym.path}  (${focus.path}:${sym.start_line})`,
                sym.signature,
                sym.doc ?? "",
                ex && ex !== "loading" ? exitsText(ex, sym.path).split("\n").slice(sym.signature ? 2 : 1).join("\n") : "",
                callers.length ? ["called by:", ...callers.map((r) => `  ${r.symbol ?? r.name}  ${r.path}${r.line ? `:${r.line}` : ""}`)].join("\n") : "",
                callees.length ? ["calls:", ...callees.map((r) => `  ${r.symbol ?? r.name}  ${r.path}${r.sites.length ? `  (L${r.sites.join(", L")})` : ""}`)].join("\n") : "",
                uses?.length ? usesText(uses, sym.path, focus.path).replace(/^Used by .*\n/, "uses:\n") : "",
              ]
                .filter(Boolean)
                .join("\n\n")
            }
          />
          <span className="faint">all as text</span>
        </div>
      </div>
      <div className="scroll">
        {isFunction(sym) && (
          <section className="ins-sec">
            <div className="ins-h">
              Returns {ex && ex !== "loading" && ex.returns && <code className="ins-type">{ex.returns}</code>}
              {ex && ex !== "loading" && <Copy title="Copy the returns as plain text" text={() => exitsText(ex, sym.path)} />}
            </div>
            {ex === "loading" && <div className="faint">Reading…</div>}
            {ex === null && <div className="faint">Not readable for this language.</div>}
            {ex && ex !== "loading" && <ExitList ex={ex} path={focus.path} onNavigate={onNavigate} onSide={onSide} />}
          </section>
        )}
        <section className="ins-sec">
          <div className="ins-h">
            ← Called by <span className="n">{callers.length}</span>
            <span className="ins-src" title={exact && exact !== "loading" && exact.note ? exact.note : undefined}>{source}</span>
          </div>
          {callers.length === 0 && <div className="faint">No callers found.</div>}
          {callers.map((r, i) => (
            <div key={i} className="ins-row">
              <Link n={{ path: r.path, symbol: r.symbol, line: r.line }} role="caller" onNavigate={onNavigate} onSide={onSide}>
                <span className="nm">{r.symbol ?? r.name}</span>
                <span className="f">
                  {baseName(r.path)}
                  {r.line ? `:${r.line}` : ""}
                  {r.guess ? " ?" : ""}
                </span>
              </Link>
            </div>
          ))}
        </section>
        <section className="ins-sec">
          <div className="ins-h">
            Calls → <span className="n">{callees.length}</span>
            <span className="faint ins-tip">▸ shows what each returns</span>
          </div>
          {callees.length === 0 && <div className="faint">No outgoing calls found.</div>}
          {callees.map((r, i) => (
            <Callee key={`${r.path}::${r.symbol ?? r.name}:${i}`} r={r} from={focus} client={client} graph={graph} onNavigate={onNavigate} onSide={onSide} />
          ))}
        </section>
        <section className="ins-sec">
          <div className="ins-h">
            Uses <span className="n">{uses?.length ?? ""}</span>
            <span className="faint ins-tip">macros, types, constants, functions</span>
            {uses && uses.length > 0 && <Copy title="Copy the symbols this function uses as plain text" text={() => usesText(uses, sym.path, focus.path)} />}
          </div>
          {uses === null && <div className="faint">Reading…</div>}
          {uses && uses.length === 0 && <div className="faint">Uses nothing defined in this repository.</div>}
          {uses && uses.length > 0 && (
            <div className="ins-uses">
              {uses.map((u) => (
                <Link key={`${u.path}::${u.sym.path}`} n={{ path: u.path, symbol: u.sym.path }} onNavigate={onNavigate} onSide={onSide} title={u.sym.signature || `${u.path}:${u.sym.start_line}`}>
                  <span className={`kchip cls-${symbolClass(u.sym)}`}>{u.sym.kind}</span>
                  <span className="nm">{u.sym.name}</span>
                  <span className="f">
                    {baseName(u.path)}
                    {u.guess ? " ?" : ""}
                  </span>
                </Link>
              ))}
            </div>
          )}
        </section>
        <section className="ins-sec">
          <div className="ins-h">
            References {refs && refs !== "loading" && <span className="n">{refs.refs.length}</span>}
            {refs && refs !== "loading" && <span className="ins-src" title={refs.note ?? undefined}>{refs.server === "names" ? "by name" : `via ${refs.server}`}</span>}
          </div>
          {!refs && (
            <button className="btn small" onClick={findRefs} title="Shift+F12 in the editor shows them in a peek view">
              Find references
            </button>
          )}
          {refs === "loading" && <div className="faint">Searching…</div>}
          {refs && refs !== "loading" && refs.refs.length === 0 && <div className="faint">No references found.</div>}
          {refGroups.map(([path, rs]) => (
            <div key={path} className="ins-refs">
              <div className="ins-file">
                {path} <span className="n">{rs.length}</span>
              </div>
              {rs.map((r, i) => (
                <Link key={i} n={{ path: r.path, symbol: r.in ?? undefined, line: r.line }} onNavigate={onNavigate} onSide={onSide}>
                  <span className="ex-l">L{r.line}</span>
                  <span className="ex-v">{r.text}</span>
                </Link>
              ))}
            </div>
          ))}
        </section>
        <label className="ins-opt faint" title="Skip the language server and match by name only (instant, may be ambiguous)">
          <input type="checkbox" checked={byName} onChange={(e) => setByName(e.target.checked)} /> match by name only
        </label>
      </div>
    </div>
  );
}
