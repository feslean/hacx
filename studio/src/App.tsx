import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Client, type FileReport, type Graph, type Info, type Status } from "./api";
import { inTauri, sessionFromUrl, type Session } from "./connect";
import StartScreen from "./components/StartScreen";
import TopBar, { type View } from "./components/TopBar";
import FileList from "./components/FileList";
import MapView from "./components/MapView";
import CodeView from "./components/CodeView";
import SymbolPanel from "./components/SymbolPanel";
import HistoryView from "./components/HistoryView";
import { CoordContext, EMPTY_COORD, type Coord } from "./coord";

export interface Nav {
  path: string;
  symbol?: string;
  line?: number;
}

export default function App() {
  const [session, setSession] = useState<Session | null>(() => sessionFromUrl());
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
  const [nav, setNav] = useState<Nav | null>(null);
  // path -> time of last live edit (drives pulses and line flashes)
  const [liveEdits, setLiveEdits] = useState<Map<string, number>>(new Map());
  const [revision, setRevision] = useState(0);
  const [coord, setCoord] = useState<Coord>(EMPTY_COORD);

  const refresh = useCallback(async () => {
    try {
      const [i, g, s] = await Promise.all([client.info(), client.graph(), client.status()]);
      setInfo(i);
      setGraph(g);
      setStatus(s);
      setError(null);
    } catch (e) {
      setError(String(e));
    }
  }, [client]);

  useEffect(() => {
    refresh();
    client.coord().then(setCoord).catch(() => {});
  }, [refresh, client]);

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
          setRevision((r) => r + 1);
        }
        if (e.type === "coord_changed") setCoord({ leases: e.leases, lanes: e.lanes, marks: e.marks });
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
  }, [client, refresh]);

  // Fade the "live" marker after a while.
  useEffect(() => {
    const t = setInterval(() => {
      setLiveEdits((m) => {
        const now = Date.now();
        const n = new Map([...m].filter(([, at]) => now - at < 8000));
        return n.size === m.size ? m : n;
      });
    }, 1000);
    return () => clearInterval(t);
  }, []);

  const statusByPath = useMemo(() => {
    const m = new Map<string, FileReport>();
    for (const f of status?.files ?? []) m.set(f.path, f);
    return m;
  }, [status]);

  const navigate = useCallback((n: Nav, openCode = true) => {
    setNav(n);
    if (openCode) setView("code");
  }, []);

  const file = graph?.files.find((f) => f.path === nav?.path) ?? null;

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

  const showRight = view !== "history";
  return (
    <CoordContext.Provider value={coord}>
    <div className="app">
      <TopBar info={info} root={session.root} live={live} view={view} setView={setView} status={status} onClose={inTauri() ? onClose : undefined} />
      <div className={`main ${showRight ? "" : "no-right"}`}>
        <aside className="pane pane-left">
          <FileList graph={graph} statusByPath={statusByPath} selected={nav?.path ?? null} liveEdits={liveEdits} onSelect={(p) => navigate({ path: p }, view !== "map")} />
        </aside>
        <section className="pane pane-center">
          {view === "map" && graph && (
            <MapView graph={graph} statusByPath={statusByPath} selected={nav?.path ?? null} liveEdits={liveEdits} onSelect={(p) => navigate({ path: p }, false)} onOpen={(p) => navigate({ path: p })} />
          )}
          {view === "code" &&
            (nav ? (
              <CodeView client={client} nav={nav} file={file} graph={graph} revision={revision} liveAt={liveEdits.get(nav.path)} onNavigate={navigate} onClearSymbol={() => setNav({ path: nav.path })} />
            ) : (
              <div className="empty">Pick a file on the left or on the map.</div>
            ))}
          {view === "history" && <HistoryView client={client} revision={info?.head ?? ""} onOpen={(p) => navigate({ path: p })} />}
        </section>
        {showRight && (
          <aside className="pane pane-right">
            <SymbolPanel file={file} report={nav ? statusByPath.get(nav.path) : undefined} selected={nav?.symbol} onSelect={(sym) => nav && navigate({ path: nav.path, symbol: sym })} />
          </aside>
        )}
      </div>
    </div>
    </CoordContext.Provider>
  );
}

