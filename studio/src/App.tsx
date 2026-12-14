import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Client, type FileReport, type Graph, type Info, type LeaseViolation, type MergeInfo, type RemoteUpdated, type Status } from "./api";
import { inTauri, sessionFromUrl, type Session } from "./connect";
import StartScreen from "./components/StartScreen";
import TopBar, { type View } from "./components/TopBar";
import FileList from "./components/FileList";
import MapView from "./components/MapView";
import CodeView from "./components/CodeView";
import SymbolPanel from "./components/SymbolPanel";
import Inspector from "./components/Inspector";
import type { Target } from "./codeintel";
import HistoryView from "./components/HistoryView";
import CommitBox from "./components/CommitBox";
import { CoordContext, EMPTY_COORD, type Coord } from "./coord";
import { LensContext, type FileHeat, type Lens, type Profile } from "./lens";
import { EMPTY_ORG, OrgContext, type LocalEdit, type Org, type OrgEvent } from "./org";
import OrgView from "./components/OrgView";
import SettingsPanel from "./components/SettingsPanel";
import CodeTabs, { type CodeTab } from "./components/CodeTabs";
import { Dock, DropZones, Splitter } from "./components/Dock";
import { defaultLayout, dockOf, floatPanel, hidePanel, loadLayout, movePanel, PANELS, saveLayout, showPanel, type DockId, type Layout, type PanelId } from "./layout";
import PanelWindow from "./components/PanelWindow";
import { channel, openPopout, popoutPanel, type PopMsg } from "./popout";

/** How to open a place: in the current code tab (default) or a new one. */
export interface NavHow {
  newTab?: boolean;
}

const newTabId = () => `t${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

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

/** The label on each of a pair of panes, from what the second is to the first. */
function paneSide(role: Nav["role"], i: number): "caller" | "callee" | undefined {
  if (role === "beside") return undefined;
  if (role === "caller") return i === 0 ? "callee" : "caller";
  return i === 0 ? "caller" : "callee";
}

export default function App() {
  const [session, setSession] = useState<Session | null>(() => sessionFromUrl());
  const [panel] = useState(popoutPanel);
  if (session && panel) return <PanelWindow session={session} panel={panel} />;
  if (!session) return <StartScreen onOpen={setSession} />;
  return <Workspace key={`${session.port}:${session.token}`} session={session} onClose={() => setSession(null)} />;
}

function Workspace({ session, onClose }: { session: Session; onClose: () => void }) {
  const client = useMemo(() => new Client(session.port, session.token), [session]);
  const [info, setInfo] = useState<Info | null>(null);
  const [graph, setGraph] = useState<Graph | null>(null);
  const [status, setStatus] = useState<Status | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [live, setLive] = useState(false);
  const [view, setView] = useState<View>("map");
  // Open code tabs, kept per repository; `nav` is the active tab's place.
  const tabsKey = `hacx.tabs:${session.root}`;
  const [tabs, setTabs] = useState<CodeTab[]>(() => {
    try {
      const t = JSON.parse(localStorage.getItem(tabsKey) ?? "") as { tabs: CodeTab[]; active: string };
      return Array.isArray(t.tabs) ? t.tabs.filter((x) => x && typeof x.id === "string" && x.nav?.path) : [];
    } catch {
      return [];
    }
  });
  const [activeTab, setActiveTab] = useState<string>(() => {
    try {
      return (JSON.parse(localStorage.getItem(tabsKey) ?? "") as { active: string }).active ?? "";
    } catch {
      return "";
    }
  });
  useEffect(() => localStorage.setItem(tabsKey, JSON.stringify({ tabs, active: activeTab })), [tabs, activeTab, tabsKey]);
  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;
  const activeRef = useRef(activeTab);
  activeRef.current = activeTab;
  const nav = tabs.find((t) => t.id === activeTab)?.nav ?? null;
  /** Show `n` in tab `id` (the active tab by default; a new one if there is none). */
  const setNav = useCallback((n: Nav, id = activeRef.current) => {
    if (id && tabsRef.current.some((t) => t.id === id)) {
      setTabs((ts) => ts.map((t) => (t.id === id ? { ...t, nav: n } : t)));
      return;
    }
    const t = { id: newTabId(), nav: n };
    tabsRef.current = [...tabsRef.current, t];
    activeRef.current = t.id;
    setTabs((ts) => [...ts, t]);
    setActiveTab(t.id);
  }, []);
  /** Open `n` in a new tab right of the active one, and switch to it. */
  const openTab = useCallback((n: Nav) => {
    const t = { id: newTabId(), nav: n };
    const after = activeRef.current;
    const ts = [...tabsRef.current];
    const i = ts.findIndex((x) => x.id === after);
    ts.splice(i < 0 ? ts.length : i + 1, 0, t);
    tabsRef.current = ts;
    activeRef.current = t.id;
    setTabs(ts);
    setActiveTab(t.id);
  }, []);
  const closeTab = useCallback((id: string) => {
    const ts = tabsRef.current;
    const i = ts.findIndex((t) => t.id === id);
    if (i < 0) return;
    const rest = ts.filter((t) => t.id !== id);
    tabsRef.current = rest;
    setTabs(rest);
    if (activeRef.current === id) {
      const next = rest[Math.min(i, rest.length - 1)]?.id ?? "";
      activeRef.current = next;
      setActiveTab(next);
    }
  }, []);
  // Where you have been, for back/forward (Alt+←/→, mouse side buttons): a tab and its place.
  const navRef = useRef<Nav | null>(null);
  navRef.current = nav;
  const [past, setPast] = useState<{ tab: string; nav: Nav }[]>([]);
  const [future, setFuture] = useState<{ tab: string; nav: Nav }[]>([]);
  // The function the inspector shows: the selected one, then the cursor's.
  const [focus, setFocus] = useState<Target | null>(null);
  // Docked panels around the main view.
  const [layout, setLayout] = useState<Layout>(loadLayout);
  useEffect(() => saveLayout(layout), [layout]);
  const [dragging, setDragging] = useState<PanelId | null>(null);
  const [split, setSplit] = useState(0.5);
  const splitBox = useRef<HTMLDivElement>(null);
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

  const navigate = useCallback(
    (n: Nav, openCode = true, newTab = false) => {
      const cur = navRef.current;
      if (cur && openCode && (newTab || cur.path !== n.path || cur.symbol !== n.symbol || cur.line !== n.line)) {
        setPast((p) => [...p.slice(-99), { tab: activeRef.current, nav: cur }]);
        setFuture([]);
      }
      if (newTab) openTab(n);
      else setNav(n);
      if (openCode) setView("code");
    },
    [openTab, setNav],
  );
  /** For panels: show `n` in the current tab, or in a new one. */
  const go = useCallback((n: Nav, how?: NavHow) => navigate(n, true, !!how?.newTab), [navigate]);
  /** Go back to a remembered place: its own tab if still open, else the current one. */
  const restore = (to: { tab: string; nav: Nav }) => {
    if (tabsRef.current.some((t) => t.id === to.tab)) {
      activeRef.current = to.tab;
      setActiveTab(to.tab);
      setNav(to.nav, to.tab);
    } else setNav(to.nav);
    setView("code");
  };
  const here = () => (navRef.current ? [{ tab: activeRef.current, nav: navRef.current }] : []);
  const back = past.length
    ? () => {
        const to = past[past.length - 1];
        setPast((p) => p.slice(0, -1));
        setFuture((f) => [...here(), ...f]);
        restore(to);
      }
    : undefined;
  const forward = future.length
    ? () => {
        const to = future[0];
        setFuture((f) => f.slice(1));
        setPast((p) => [...p, ...here()]);
        restore(to);
      }
    : undefined;
  const historyRef = useRef({ back, forward });
  historyRef.current = { back, forward };
  useEffect(() => {
    // Mouse side buttons (3: back, 4: forward).
    const up = (e: MouseEvent) => {
      if (e.button === 3) historyRef.current.back?.();
      else if (e.button === 4) historyRef.current.forward?.();
    };
    window.addEventListener("mouseup", up);
    return () => window.removeEventListener("mouseup", up);
  }, []);
  /** Open `n` beside the current file (replacing the second pane). */
  const openSide = useCallback((n: Nav, role: "caller" | "callee" | "beside" = "beside") => {
    const cur = navRef.current;
    if (!cur) return navigate(n);
    navigate({ path: cur.path, symbol: cur.symbol, line: cur.line, pair: { ...n, role } });
  }, [navigate]);

  const file = graph?.files.find((f) => f.path === nav?.path) ?? null;

  // Panels popped out into their own windows (other monitors): they follow
  // this window and navigate it.
  const bc = useMemo(() => channel(session.root), [session.root]);
  const stateRef = useRef<PopMsg>({ t: "state", nav: null, focus: null, view: "map" });
  stateRef.current = { t: "state", nav, focus, view };
  const popRef = useRef({ go, openSide });
  popRef.current = { go, openSide };
  useEffect(() => {
    bc.onmessage = (e: MessageEvent<PopMsg>) => {
      const m = e.data;
      if (m.t === "hello") bc.postMessage(stateRef.current);
      if (m.t === "navigate") popRef.current.go(m.nav, m.how);
      if (m.t === "side") popRef.current.openSide(m.nav, m.role);
      if (m.t === "closed") setLayout((l) => (l.floating.includes(m.panel) ? showPanel({ ...l, floating: l.floating.filter((p) => p !== m.panel) }, m.panel) : l));
    };
    const bye = () => bc.postMessage({ t: "bye" } satisfies PopMsg);
    window.addEventListener("beforeunload", bye);
    return () => {
      window.removeEventListener("beforeunload", bye);
      bc.onmessage = null;
    };
  }, [bc]);
  useEffect(() => bc.postMessage({ t: "state", nav, focus, view } satisfies PopMsg), [bc, nav, focus, view]);
  const popout = useCallback(
    (p: PanelId) => {
      setLayout((l) => floatPanel(l, p));
      openPopout(session, p).then((ok) => {
        if (!ok) setLayout((l) => showPanel({ ...l, floating: l.floating.filter((x) => x !== p) }, p));
      });
    },
    [session],
  );
  // Reopen the windows that were out when Studio last closed, where they were.
  useEffect(() => {
    for (const p of loadLayout().floating)
      openPopout(session, p).then((ok) => {
        if (!ok) setLayout((l) => showPanel({ ...l, floating: l.floating.filter((x) => x !== p) }, p));
      });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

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
  // Which panels this view has something to show in.
  const available = (p: PanelId) => p === "files" || (p === "inspector" ? view === "code" : view === "code" || view === "map");
  const dockShown = (d: DockId) => layout.docks[d].some(available);
  const resize = (d: DockId, delta: number) =>
    setLayout((l) => ({ ...l, size: { ...l.size, [d]: Math.max(160, Math.min(d === "bottom" ? 800 : 900, l.size[d] + delta)) } }));
  const renderPanel = (p: PanelId) => {
    if (p === "files")
      return (
        <>
          {!importing && <CommitBox client={client} status={status} merge={merge} onChanged={refresh} onOpen={(path) => navigate({ path })} />}
          <FileList graph={graph} statusByPath={statusByPath} selected={nav?.path ?? null} liveEdits={liveEdits} onSelect={(path, newTab) => navigate({ path }, view !== "map" || newTab, newTab)} />
        </>
      );
    if (p === "inspector") return <Inspector client={client} graph={graph} focus={focus} revision={revision} onNavigate={go} onSide={openSide} />;
    return (
      <SymbolPanel
        file={file}
        report={nav ? statusByPath.get(nav.path) : undefined}
        selected={focus && focus.path === nav?.path ? focus.symbol : nav?.symbol}
        onSelect={(sym, newTab) => nav && navigate({ path: nav.path, symbol: sym }, true, newTab)}
      />
    );
  };
  const dock = (d: DockId) => (
    <Dock
      dock={d}
      panels={layout.docks[d]}
      active={layout.active[d]}
      available={available}
      render={renderPanel}
      onActivate={(p) => setLayout((l) => showPanel(l, p))}
      onMove={(p, to, i) => setLayout((l) => movePanel(l, p, to, i))}
      onHide={(p) => setLayout((l) => hidePanel(l, p))}
      onPopout={popout}
      dragging={dragging}
      setDragging={setDragging}
    />
  );
  const codePane = (n: Nav, i: number | null) => (
    <CodeView
      key={i ?? "one"}
      client={client}
      nav={n}
      file={graph?.files.find((f) => f.path === n.path) ?? null}
      graph={graph}
      revision={revision}
      liveAt={liveEdits.get(n.path)}
      liveAgent={localEdits.get(n.path)?.agent}
      head={info?.head}
      onNavigate={go}
      onClearSymbol={() =>
        nav && setNav(i === null ? { path: nav.path } : i === 0 ? { path: nav.path, line: nav.line, pair: nav.pair } : { ...nav, pair: { path: nav.pair!.path } })
      }
      onClose={i === null || !nav ? undefined : () => setNav(i === 0 ? nav.pair! : { ...nav, pair: undefined })}
      side={i === null || !nav?.pair ? undefined : paneSide(nav.pair.role, i)}
      onFocus={setFocus}
      onBack={back}
      onForward={forward}
    />
  );
  const panelsMenu = (
    <PanelsMenu
      layout={layout}
      onToggle={(p) => {
        if (layout.floating.includes(p)) {
          bc.postMessage({ t: "bye", panel: p } satisfies PopMsg);
          setLayout((l) => showPanel({ ...l, floating: l.floating.filter((x) => x !== p) }, p));
        } else setLayout((l) => (dockOf(l, p) ? hidePanel(l, p) : showPanel(l, p)));
      }}
      onPopout={popout}
      onReset={() => {
        bc.postMessage({ t: "bye" } satisfies PopMsg);
        setLayout(defaultLayout());
      }}
    />
  );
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
          <section className="pane pane-center">
            {view === "map" && !graph && <div className="empty">Building the code map…</div>}
            {view === "map" && graph && (
              <MapView client={client} revision={revision} repo={session.root.split(/[\\/]/).filter(Boolean).pop()} graph={graph} statusByPath={statusByPath} selected={nav?.path ?? null} liveEdits={liveEdits} onSelect={(p) => navigate({ path: p }, false)} onOpen={(p) => navigate({ path: p })} onNav={navigate} />
            )}
            {view === "code" && (
              <div className="code-area">
                {tabs.length > 0 && (
                  <CodeTabs
                    tabs={tabs}
                    active={activeTab}
                    onSelect={(id) => {
                      activeRef.current = id;
                      setActiveTab(id);
                    }}
                    onClose={closeTab}
                  />
                )}
                {nav ? (
                  nav.pair ? (
                    <div className="code-split" ref={splitBox} style={{ gridTemplateColumns: `${split}fr 5px ${1 - split}fr` }}>
                      {codePane(nav, 0)}
                      <Splitter axis="x" onResize={(d) => setSplit((s) => Math.max(0.15, Math.min(0.85, s + d / (splitBox.current?.clientWidth || 1000))))} />
                      {codePane(nav.pair, 1)}
                    </div>
                  ) : (
                    codePane(nav, null)
                  )
                ) : (
                  <div className="empty">Pick a file in the Files panel or on the map. Ctrl+click anything to open it in a new tab.</div>
                )}
              </div>
            )}
            {view === "org" && <OrgView onOpen={(p) => navigate({ path: p })} />}
            {view === "history" && <HistoryView client={client} revision={info?.head ?? ""} tagsRev={tagsRev} onOpen={(p) => navigate({ path: p })} />}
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
        <DropZones dragging={dragging} empty={(["left", "right", "bottom"] as DockId[]).filter((d) => !dockShown(d))} onDrop={(p, d) => setLayout((l) => movePanel(l, p, d))} setDragging={setDragging} />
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
            <div key={`${a.seq}-${a.at}`} className="toast warn" onClick={() => navigate({ path: a.path })}>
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


/** Top-bar menu: show or hide each panel, or put them all back. */
function PanelsMenu({ layout, onToggle, onPopout, onReset }: { layout: Layout; onToggle: (p: PanelId) => void; onPopout: (p: PanelId) => void; onReset: () => void }) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (!open) return;
    const close = () => setOpen(false);
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [open]);
  return (
    <span className="panels-menu" onPointerDown={(e) => e.stopPropagation()}>
      <button className="chip lens" onClick={() => setOpen((o) => !o)} title="Show, hide or reset the docked panels (drag a panel's tab to dock it elsewhere)">
        ▦ panels
      </button>
      {open && (
        <div className="dock-menu panels-pop">
          {(Object.keys(PANELS) as PanelId[]).map((p) => {
            const d = dockOf(layout, p);
            const out = layout.floating.includes(p);
            return (
              <div key={p} className="panels-row">
                <label title={out ? "Uncheck to put it back in this window" : undefined}>
                  <input type="checkbox" checked={!!d || out} onChange={() => onToggle(p)} /> {PANELS[p].title}
                  <span className="faint">{out ? " · own window" : d ? ` · ${d}` : " · hidden"}</span>
                </label>
                {!out && (
                  <button
                    className="dock-menu-btn"
                    title="Pop out to its own window (for another monitor)"
                    onClick={() => {
                      onPopout(p);
                      setOpen(false);
                    }}
                  >
                    ⧉
                  </button>
                )}
              </div>
            );
          })}
          <button
            onClick={() => {
              onReset();
              setOpen(false);
            }}
          >
            Reset layout
          </button>
        </div>
      )}
    </span>
  );
}
