import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Client, type FileReport, type Graph, type Info, type LeaseViolation, type MergeInfo, type RemoteUpdated, type Status } from "./api";
import { inTauri, sessionFromUrl, type Session } from "./connect";
import StartScreen from "./components/StartScreen";
import TopBar, { type View } from "./components/TopBar";
import MapView from "./components/MapView";
import type { Target } from "./codeintel";
import HistoryView from "./components/HistoryView";
import { CoordContext, EMPTY_COORD, type Coord } from "./coord";
import { LensContext, type FileHeat, type Lens, type Profile } from "./lens";
import { EMPTY_ORG, OrgContext, type LocalEdit, type Org, type OrgEvent } from "./org";
import OrgView from "./components/OrgView";
import SettingsPanel from "./components/SettingsPanel";
import { Dock, DropZones, Splitter } from "./components/Dock";
import { EditorArea } from "./components/Editor";
import { useEditor } from "./useEditor";
import { renderPanel, type PanelCtx } from "./components/Panels";
import StudioWindow from "./components/StudioWindow";
import Updater from "./components/Updater";
import { ALL_PANELS, apply, DOCKS, loadLayout, PANELS, saveLayout, spotOf, type DockId, type Layout, type Op, type PanelId, type Spot, type Win } from "./layout";
import { channel, forgetPlace, openWindow, tabsKey, windowId, type PopMsg, type Side } from "./popout";

/** How to open a place: in the current code tab (default) or a new one. */
export interface NavHow {
  newTab?: boolean;
}

export interface Nav {
  path: string;
  symbol?: string;
  line?: number;
  /** Show only the symbol's lines (the file "locked" in that method). */
  lock?: boolean;
  /** A second file beside this one: the other end of a relation. */
  pair?: Nav;
  /** On a pair: what it is to the first pane (default: its callee). */
  role?: "caller" | "callee" | "beside";
}

export default function App() {
  const [session, setSession] = useState<Session | null>(() => sessionFromUrl());
  const [win] = useState(windowId);
  if (session && win) return <StudioWindow session={session} id={win} />;
  return (
    <>
      {session ? <Workspace key={`${session.port}:${session.token}`} session={session} onClose={() => setSession(null)} /> : <StartScreen onOpen={setSession} />}
      <Updater />
    </>
  );
}

function Workspace({ session, onClose }: { session: Session; onClose: () => void }) {
  const client = useMemo(() => new Client(session.port, session.token), [session]);
  const [info, setInfo] = useState<Info | null>(null);
  const [graph, setGraph] = useState<Graph | null>(null);
  const [status, setStatus] = useState<Status | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [live, setLive] = useState(false);
  const [view, setView] = useState<View>("map");
  // The main window's editor: code tabs kept per repository.
  const ed = useEditor(`hacx.tabs:${session.root}`);
  const nav = ed.nav;
  // Where every panel is: docks here and any number of other windows.
  const [layout, setLayout] = useState<Layout>(loadLayout);
  const layoutRef = useRef(layout);
  useEffect(() => saveLayout(layout), [layout]);
  // path -> time of last live edit (drives pulses and line flashes)
  const [liveEdits, setLiveEdits] = useState<Map<string, number>>(new Map());
  const [revision, setRevision] = useState(0);
  const [coord, setCoord] = useState<Coord>(EMPTY_COORD);
  const [profiles, setProfiles] = useState<Profile[]>([]);
  const [profile, setProfile] = useState<string | null>(() => localStorage.getItem(`hacx.profile:${session.root}`));
  const [heatOn, setHeatOn] = useState(false);
  const [heat, setHeat] = useState<Map<string, FileHeat> | null>(null);
  const [tagsRev, setTagsRev] = useState(0);
  const [showSettings, setShowSettings] = useState(false);
  // Ctrl+, opens the settings; Esc closes them.
  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key === ",") {
        e.preventDefault();
        setShowSettings((s) => !s);
      } else if (e.key === "Escape") setShowSettings(false);
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, []);
  const [merge, setMerge] = useState<MergeInfo | null>(null);
  const [alerts, setAlerts] = useState<(LeaseViolation & { at: number })[]>([]);
  const [org, setOrg] = useState<Org>(EMPTY_ORG);
  const [skew, setSkew] = useState(0);
  const [feed, setFeed] = useState<OrgEvent[]>([]);
  const [localEdits, setLocalEdits] = useState<Map<string, LocalEdit>>(new Map());
  // Following git: import progress, and the last thing picked up from git.
  const [importing, setImporting] = useState<{ done: number; total: number } | null>(null);
  const [gitNote, setGitNote] = useState<{ text: string; warn: boolean; at: number } | null>(null);
  // Teammates' pushes fetched in the background that couldn't be pulled
  // automatically: shown until pulled or dismissed, with the reason.
  const [incoming, setIncoming] = useState<{ branch: string; remoteBranch: string; count: number; by: string[]; held: string | null } | null>(null);
  // The last automatic pull, shown for a few seconds.
  const [pulled, setPulled] = useState<{ branch: string; count: number; by: string[]; at: number } | null>(null);
  const onRemote = useCallback((e: RemoteUpdated) => {
    const i = e.incoming;
    setIncoming(i && i.count > 0 ? { branch: i.branch, remoteBranch: i.remote_branch, count: i.count, by: e.by ?? [], held: e.held ?? null } : null);
    if (e.pulled) setPulled({ branch: e.pulled.branch, count: e.pulled.count, by: e.by ?? [], at: Date.now() });
  }, []);

  const loadProfiles = useCallback(() => {
    client
      .builds()
      .then((b) => {
        setProfiles(b.profiles);
        // Drop a remembered profile that no longer exists.
        setProfile((p) => (p && b.profiles.some((x) => x.name === p) ? p : null));
      })
      .catch(() => setProfiles([]));
  }, [client]);
  useEffect(loadProfiles, [loadProfiles]);
  useEffect(() => {
    if (profile) localStorage.setItem(`hacx.profile:${session.root}`, profile);
    else localStorage.removeItem(`hacx.profile:${session.root}`);
  }, [profile, session.root]);

  // Heat follows HEAD: recompute when it moves (touches are cached by hxd).
  useEffect(() => {
    if (!heatOn) return;
    let cancelled = false;
    client
      .heat(500)
      .then((h) => !cancelled && setHeat(new Map(h.files.map((f) => [f.path, f]))))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client, heatOn, info?.head]);

  const refresh = useCallback(async () => {
    try {
      // The graph is the slow part on a big repository: the rest of the
      // window doesn't wait for it.
      const g = client.graph().then(setGraph);
      const [i, s, m] = await Promise.all([client.info(), client.status(), client.merge().catch(() => null)]);
      setInfo(i);
      setImporting(i.importing ?? null);
      setStatus(s);
      setMerge(m);
      await g;
      setError(null);
    } catch (e) {
      setError(String(e));
    }
  }, [client]);

  useEffect(() => {
    refresh();
    client.coord().then(setCoord).catch(() => {});
    client
      .org()
      .then((o) => {
        setOrg(o);
        if (o.now) setSkew(o.now - Date.now());
        // Pushes fetched before this window connected, still not pulled.
        if (o.behind) onRemote(o.behind);
      })
      .catch(() => {});
  }, [refresh, client, onRemote]);

  // Live events: debounce refreshes, remember which files were just edited.
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => {
    const dispose = client.events(
      (e) => {
        if (e.type === "files_changed") {
          setLiveEdits((m) => {
            const n = new Map(m);
            for (const c of e.changes) n.set(c.path, Date.now());
            return n;
          });
          if (e.changes.some((c) => c.agent)) {
            setLocalEdits((m) => {
              const n = new Map(m);
              for (const c of e.changes) if (c.agent) n.set(c.path, { agent: c.agent, at: Date.now(), symbols: (c.delta ?? []).map((s) => s.path) });
              return n;
            });
          }
          if (e.changes.some((c) => c.path === "hacx.builds.toml")) loadProfiles();
          setRevision((r) => r + 1);
        }
        if (e.type === "tags_changed") setTagsRev((r) => r + 1);
        if (e.type === "remote_updated") onRemote(e);
        // After a pull (or any move of this branch) the notice may be stale.
        if (e.type === "head_changed") setIncoming(null);
        if (e.type === "git_import") setImporting(e.done < e.total ? { done: e.done, total: e.total } : null);
        if (e.type === "git_synced") {
          setImporting(null);
          if (e.message) setGitNote({ text: e.message, warn: e.diverged, at: Date.now() });
          clearTimeout(timer.current);
          timer.current = setTimeout(refresh, 150);
        }
        if (e.type === "org") {
          const { events, ...o } = e;
          setOrg(o);
          if (o.now) setSkew(o.now - Date.now());
          if (events.length) {
            setFeed((f) => [...f, ...events.filter((x) => x.type !== "session")].slice(-80));
            // Someone else's edit in this repository pulses the file like a local one.
            const theirs = events.filter((x) => x.type === "edit" && x.session !== o.session && x.repo === o.remote?.repo && x.path);
            if (theirs.length) {
              setLiveEdits((m) => {
                const n = new Map(m);
                for (const x of theirs) n.set(x.path!, Date.now());
                return n;
              });
            }
          }
        }
        if (e.type === "coord_changed") setCoord({ leases: e.leases, lanes: e.lanes, marks: e.marks, presence: e.presence });
        if (e.type === "lease_violation") setAlerts((a) => [...a.slice(-4), { ...e, at: Date.now() }]);
        if (e.type === "lagged") client.coord().then(setCoord).catch(() => {});
        if (e.type === "files_changed" || e.type === "head_changed" || e.type === "lagged") {
          clearTimeout(timer.current);
          timer.current = setTimeout(refresh, 350);
        }
      },
      setLive,
    );
    return () => {
      clearTimeout(timer.current);
      dispose();
    };
  }, [client, refresh, loadProfiles, onRemote]);

  // Fade the "live" marker after a while.
  useEffect(() => {
    const t = setInterval(() => {
      setLiveEdits((m) => {
        const now = Date.now();
        const n = new Map([...m].filter(([, at]) => now - at < 8000));
        return n.size === m.size ? m : n;
      });
      setAlerts((a) => {
        const keep = a.filter((x) => Date.now() - x.at < 12000);
        return keep.length === a.length ? a : keep;
      });
      setGitNote((g) => (g && !g.warn && Date.now() - g.at > 10000 ? null : g));
      setPulled((p) => (p && Date.now() - p.at > 10000 ? null : p));
    }, 1000);
    return () => clearInterval(t);
  }, []);

  const statusByPath = useMemo(() => {
    const m = new Map<string, FileReport>();
    for (const f of status?.files ?? []) m.set(f.path, f);
    return m;
  }, [status]);

  /** Show `n` in this window's editor (and switch to Code); `openCode` false: just select it. */
  const navigate = useCallback(
    (n: Nav, openCode = true, newTab = false) => {
      ed.navigate(n, { newTab, quiet: !openCode });
      if (openCode) setView("code");
    },
    [ed],
  );

  // Other windows (any number, on any monitor) share one channel. This
  // window owns the layout; links open in the editor in use: the one last
  // worked in, here or in an editor window.
  const bc = useMemo(() => channel(session.root), [session.root]);
  const post = useCallback((m: PopMsg) => bc.postMessage(m), [bc]);
  const [editorInUse, setEditorInUse] = useState("main");
  const [remote, setRemote] = useState<{ nav: Nav | null; focus: Target | null }>({ nav: null, focus: null });
  const inUse = layout.windows.some((w) => w.id === editorInUse && w.editor) ? editorInUse : "main";
  const shownNav = inUse === "main" ? nav : remote.nav;
  const shownFocus = inUse === "main" ? ed.focus : remote.focus;

  const doOpRef = useRef<(o: Op) => void>(() => {});
  const opened = useCallback(
    (w: Win, x?: number, y?: number) =>
      openWindow(session, w, x, y).then((ok) => {
        if (!ok) doOpRef.current({ k: "close-window", win: w.id });
      }),
    [session],
  );
  /** Change the layout: from this window, or asked by another. */
  const doOp = useCallback(
    (o: Op) => {
      const before = layoutRef.current;
      const next = apply(before, o, opened);
      // Windows that went away: forget their tabs and place.
      for (const w of before.windows)
        if (!next.windows.some((x) => x.id === w.id)) {
          localStorage.removeItem(tabsKey(w.id));
          forgetPlace(w.id);
        }
      layoutRef.current = next;
      setLayout(next);
    },
    [opened],
  );
  doOpRef.current = doOp;

  /** Show a place in the editor in use (beside its file with `side`). */
  const route = useCallback(
    (n: Nav, how?: NavHow, side?: Side) => {
      if (inUse === "main") {
        if (side) {
          ed.openSide(n, side);
          setView("code");
        } else navigate(n, true, !!how?.newTab);
      } else post({ t: "open", win: inUse, nav: n, how, side });
    },
    [inUse, ed, navigate, post],
  );

  const stateRef = useRef<PopMsg>({ t: "state", layout, editor: inUse, nav: shownNav, focus: shownFocus, view });
  stateRef.current = { t: "state", layout, editor: inUse, nav: shownNav, focus: shownFocus, view };
  useEffect(() => post(stateRef.current), [post, layout, inUse, shownNav, shownFocus, view]);
  const handlers = useRef({ route, doOp, ed });
  handlers.current = { route, doOp, ed };
  useEffect(() => {
    bc.onmessage = (e: MessageEvent<PopMsg>) => {
      const m = e.data;
      const h = handlers.current;
      if (m.t === "hello" || m.t === "alive") seen.current.set(m.win, Date.now());
      if (m.t === "hello") bc.postMessage(stateRef.current);
      if (m.t === "op") h.doOp(m.op);
      if (m.t === "navigate") h.route(m.nav, m.how, m.side);
      if (m.t === "editor") {
        setEditorInUse(m.win);
        setRemote({ nav: m.nav, focus: m.focus });
      }
      if (m.t === "tab-taken" && m.win === "main") h.ed.closeTab(m.id);
    };
    const bye = () => bc.postMessage({ t: "bye" } satisfies PopMsg);
    window.addEventListener("beforeunload", bye);
    return () => {
      window.removeEventListener("beforeunload", bye);
      bc.onmessage = null;
    };
  }, [bc]);
  // A window that stops answering (crashed, or closed where no event says
  // so) gives its panels back.
  const seen = useRef(new Map<string, number>());
  useEffect(() => {
    const t = setInterval(() => {
      post({ t: "ping" });
      const now = Date.now();
      for (const w of layoutRef.current.windows) {
        const at = seen.current.get(w.id);
        if (at === undefined) seen.current.set(w.id, now);
        else if (now - at > 20000) {
          seen.current.delete(w.id);
          doOpRef.current({ k: "close-window", win: w.id });
        }
      }
    }, 5000);
    return () => clearInterval(t);
  }, [post]);
  // Reopen the windows that were open when Studio last closed, where they
  // were. (A browser blocks windows nobody clicked for: there they come back
  // into this one.)
  useEffect(() => {
    for (const w of layoutRef.current.windows) {
      if (inTauri()) opened(w);
      else doOpRef.current({ k: "close-window", win: w.id });
    }
  }, [opened]);

  if (error && !graph) {
    return (
      <div className="start">
        <div className="start-card">
          <h1>Can't reach hxd</h1>
          <p className="error">{error}</p>
          <button className="btn" onClick={onClose}>Back</button>
        </div>
      </div>
    );
  }

  const lens: Lens = { profiles, profile, setProfile, heatOn, setHeatOn, heat: heatOn ? heat : null };
  const ctx: PanelCtx = {
    client,
    root: session.root,
    graph,
    status,
    statusByPath,
    merge,
    importing: !!importing,
    refresh,
    liveEdits,
    revision,
    tagsRev,
    head: info?.head ?? "",
    nav: shownNav,
    focus: shownFocus,
    go: route,
    side: (n, role) => route(n, undefined, role ?? "beside"),
    // On the map, a click on a file selects it there.
    pickFile: view === "map" && inUse === "main" ? (path) => navigate({ path }, false) : undefined,
  };
  const dockShown = (d: DockId) => layout.docks[d].length > 0;
  const resize = (d: DockId, delta: number) => doOp({ k: "size", dock: d, size: layoutRef.current.size[d] + delta });
  const dock = (d: DockId) => (
    <Dock here={{ k: "dock", dock: d }} panels={layout.docks[d]} active={layout.active[d]} available={() => true} render={(p) => renderPanel(p, ctx)} layout={layout} op={doOp} />
  );
  const panelsMenu = <PanelsMenu layout={layout} op={doOp} />;
  return (
    <OrgContext.Provider value={{ org, skew, feed, local: localEdits, me: info?.agent ?? "" }}>
    <CoordContext.Provider value={{ ...coord, me: info?.agent }}>
    <LensContext.Provider value={lens}>
    <div className="app">
      <TopBar info={info} root={session.root} live={live} view={view} setView={setView} status={importing ? null : status} onClose={inTauri() ? onClose : undefined} onSettings={() => setShowSettings((s) => !s)} extra={panelsMenu} />
      {showSettings && <SettingsPanel onClose={() => setShowSettings(false)} />}
      <div className="main">
        {dockShown("left") && (
          <>
            <aside className="pane dock-slot side" style={{ width: layout.size.left }}>
              {dock("left")}
            </aside>
            <Splitter axis="x" onResize={(d) => resize("left", d)} />
          </>
        )}
        <div className="center-col">
          <section className={`pane pane-center ${view === "code" && inUse === "main" && layout.windows.some((w) => w.editor) ? "editor-in-use" : ""}`}>
            {view === "map" && !graph && <div className="empty">Building the code map…</div>}
            {view === "map" && graph && (
              <MapView client={client} revision={revision} repo={session.root.split(/[\\/]/).filter(Boolean).pop()} graph={graph} statusByPath={statusByPath} selected={nav?.path ?? null} liveEdits={liveEdits} onSelect={(p) => navigate({ path: p }, false)} onOpen={(p) => route({ path: p })} onNav={(n) => route(n)} />
            )}
            {view === "code" && (
              <EditorArea
                ed={ed}
                win="main"
                client={client}
                graph={graph}
                revision={revision}
                liveEdits={liveEdits}
                localEdits={localEdits}
                head={info?.head ?? undefined}
                op={doOp}
                send={post}
                onActive={() => setEditorInUse("main")}
              />
            )}
            {view === "org" && <OrgView onOpen={(p) => route({ path: p })} />}
            {view === "history" && <HistoryView client={client} revision={info?.head ?? ""} tagsRev={tagsRev} onOpen={(p) => route({ path: p })} />}
          </section>
          {dockShown("bottom") && (
            <>
              <Splitter axis="y" onResize={(d) => resize("bottom", -d)} />
              <aside className="pane dock-slot bottom" style={{ height: layout.size.bottom }}>
                {dock("bottom")}
              </aside>
            </>
          )}
        </div>
        {dockShown("right") && (
          <>
            <Splitter axis="x" onResize={(d) => resize("right", -d)} />
            <aside className="pane dock-slot side" style={{ width: layout.size.right }}>
              {dock("right")}
            </aside>
          </>
        )}
        <DropZones empty={DOCKS.filter((d) => !dockShown(d)).map((d): Spot => ({ k: "dock", dock: d }))} op={doOp} />
      </div>
      {importing && (
        <div className="git-import" role="status">
          <span className="git-import-label">
            Importing git history · {importing.done.toLocaleString()} / {importing.total.toLocaleString()} commits
          </span>
          <span className="git-import-bar">
            <span style={{ width: `${importing.total ? (100 * importing.done) / importing.total : 0}%` }} />
          </span>
        </div>
      )}
      {(alerts.length > 0 || gitNote || incoming || pulled) && (
        <div className="toasts">
          {pulled && (
            <div className="toast" onClick={() => setPulled(null)} title="Fast-forwarded automatically (hx config auto_pull off to stop). Click to dismiss.">
              <span className="hub-mark">hub</span> Pulled {pulled.count} change{pulled.count === 1 ? "" : "s"}
              {pulled.by.length > 0 && (
                <>
                  {" "}by <b>{pulled.by.join(", ")}</b>
                </>
              )}{" "}
              into <span className="mono">{pulled.branch}</span>
            </div>
          )}
          {incoming && (
            <div className={`toast ${incoming.held ? "warn" : ""}`} onClick={() => setIncoming(null)} title="Fetched in the background; nothing was merged. Click to dismiss.">
              <span className="hub-mark">hub</span>{" "}
              {incoming.by.length > 0 ? <b>{incoming.by.join(", ")}</b> : "Teammates"} pushed {incoming.count} change{incoming.count === 1 ? "" : "s"} to{" "}
              <span className="mono">{incoming.branch}</span>: run <span className="mono">hx pull</span> to merge {incoming.count === 1 ? "it" : "them"}
              {incoming.held && <div className="toast-why">Not pulled automatically: {incoming.held}</div>}
            </div>
          )}
          {gitNote && (
            <div className={`toast ${gitNote.warn ? "warn" : ""}`} onClick={() => setGitNote(null)} title="Dismiss">
              <span className="git-mark">git</span> {gitNote.text}
            </div>
          )}
          {alerts.map((a) => (
            <div key={`${a.seq}-${a.at}`} className="toast warn" onClick={() => route({ path: a.path })}>
              🔒 <b>{a.by}</b> edited <span className="mono">{a.target}</span> under <b>{a.holder}</b>'s lease
            </div>
          ))}
        </div>
      )}
    </div>
    </LensContext.Provider>
    </CoordContext.Provider>
    </OrgContext.Provider>
  );
}

/** Top-bar menu: where each panel is; show, hide, or open one in a new window; or start over. */
function PanelsMenu({ layout, op }: { layout: Layout; op: (o: Op) => void }) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (!open) return;
    const close = () => setOpen(false);
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [open]);
  const where = (p: PanelId) => {
    const s = spotOf(layout, p);
    if (!s) return "hidden";
    if (s.k === "dock") return `main window · ${s.dock}`;
    return `window ${layout.windows.findIndex((w) => w.id === s.win) + 2}`;
  };
  return (
    <span className="panels-menu" onPointerDown={(e) => e.stopPropagation()}>
      <button className="chip lens" onClick={() => setOpen((o) => !o)} title="Where each panel is. Drag a panel's tab onto any window's panel bar, or out of every window for a new one">
        ▦ panels
      </button>
      {open && (
        <div className="dock-menu panels-pop">
          {ALL_PANELS.map((p) => {
            const shown = !!spotOf(layout, p);
            return (
              <div key={p} className="panels-row">
                <label title={PANELS[p].tip}>
                  <input type="checkbox" checked={shown} onChange={() => op(shown ? { k: "hide", panel: p } : { k: "activate", panel: p })} /> {PANELS[p].title}
                  <span className="faint"> · {where(p)}</span>
                </label>
                <button
                  className="dock-menu-btn"
                  title="Open in a new window (drag that window to any monitor)"
                  onClick={() => {
                    op({ k: "tear", panel: p });
                    setOpen(false);
                  }}
                >
                  ⧉
                </button>
              </div>
            );
          })}
          <button
            title="A new window with its own code tabs: links open there while it is the editor in use"
            onClick={() => {
              op({ k: "editor" });
              setOpen(false);
            }}
          >
            New editor window ⧉
          </button>
          <button
            onClick={() => {
              op({ k: "reset" });
              setOpen(false);
            }}
          >
            Reset layout (close other windows)
          </button>
        </div>
      )}
    </span>
  );
}
