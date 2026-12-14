import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Client, type FileReport, type Graph, type MergeInfo, type Status } from "../api";
import type { Nav, NavHow } from "../App";
import type { Target } from "../codeintel";
import type { Session } from "../connect";
import { CoordContext, EMPTY_COORD, type Coord } from "../coord";
import { PANELS, type PanelId } from "../layout";
import { channel, closeSelf, watchPopout, type PopMsg } from "../popout";
import CommitBox from "./CommitBox";
import FileList from "./FileList";
import Inspector from "./Inspector";
import SymbolPanel from "./SymbolPanel";
import type { View } from "./TopBar";

/**
 * A panel in a window of its own (on another monitor, say): it reads from
 * hxd itself and follows the main window; its links navigate the main window.
 */
export default function PanelWindow({ session, panel }: { session: Session; panel: PanelId }) {
  const client = useMemo(() => new Client(session.port, session.token), [session]);
  const [graph, setGraph] = useState<Graph | null>(null);
  const [status, setStatus] = useState<Status | null>(null);
  const [merge, setMerge] = useState<MergeInfo | null>(null);
  const [coord, setCoord] = useState<Coord>(EMPTY_COORD);
  const [revision, setRevision] = useState(0);
  const [liveEdits, setLiveEdits] = useState<Map<string, number>>(new Map());
  const [state, setState] = useState<{ nav: Nav | null; focus: Target | null; view: View } | null>(null);
  const [mainGone, setMainGone] = useState(false);
  const bc = useMemo(() => channel(session.root), [session.root]);
  const leaving = useRef(false);
  const send = useCallback((m: PopMsg) => bc.postMessage(m), [bc]);

  useEffect(() => {
    document.title = `${PANELS[panel].title} · hacx Studio`;
    bc.onmessage = (e: MessageEvent<PopMsg>) => {
      const m = e.data;
      if (m.t === "state") {
        setState({ nav: m.nav, focus: m.focus, view: m.view });
        setMainGone(false);
      }
      if (m.t === "bye" && (!m.panel || m.panel === panel)) {
        leaving.current = true;
        closeSelf();
      }
    };
    send({ t: "hello", panel });
    let undo: (() => void) | undefined;
    watchPopout(panel, send, () => leaving.current).then((f) => (undo = f));
    return () => {
      bc.onmessage = null;
      undo?.();
    };
  }, [bc, panel, send]);

  // No answer from a main window: say so (it may have been closed).
  useEffect(() => {
    if (state) return;
    const t = setTimeout(() => setMainGone(true), 2500);
    return () => clearTimeout(t);
  }, [state]);

  const refresh = useCallback(async () => {
    client.graph().then(setGraph).catch(() => {});
    if (panel === "files") {
      client.status().then(setStatus).catch(() => {});
      client.merge().then(setMerge).catch(() => setMerge(null));
    }
  }, [client, panel]);
  useEffect(() => {
    refresh();
    client.coord().then(setCoord).catch(() => {});
  }, [client, refresh]);

  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => {
    const dispose = client.events(
      (e) => {
        if (e.type === "files_changed") {
          setRevision((r) => r + 1);
          setLiveEdits((m) => {
            const n = new Map(m);
            for (const c of e.changes) n.set(c.path, Date.now());
            return n;
          });
        }
        if (e.type === "coord_changed") setCoord({ leases: e.leases, lanes: e.lanes, marks: e.marks, presence: e.presence });
        if (e.type === "files_changed" || e.type === "head_changed" || e.type === "git_synced" || e.type === "lagged") {
          clearTimeout(timer.current);
          timer.current = setTimeout(refresh, 350);
        }
      },
      () => {},
    );
    return () => {
      clearTimeout(timer.current);
      dispose();
    };
  }, [client, refresh]);

  const statusByPath = useMemo(() => {
    const m = new Map<string, FileReport>();
    for (const f of status?.files ?? []) m.set(f.path, f);
    return m;
  }, [status]);

  const nav = state?.nav ?? null;
  const focus = state?.focus ?? null;
  const go = (n: Nav, how?: NavHow) => send({ t: "navigate", nav: n, how });
  const file = graph?.files.find((f) => f.path === nav?.path) ?? null;

  let body: React.ReactNode;
  if (panel === "files")
    body = (
      <>
        <CommitBox client={client} status={status} merge={merge} onChanged={refresh} onOpen={(path) => go({ path })} />
        <FileList graph={graph} statusByPath={statusByPath} selected={nav?.path ?? null} liveEdits={liveEdits} onSelect={(path, newTab) => go({ path }, { newTab })} />
      </>
    );
  else if (panel === "inspector")
    body = <Inspector client={client} graph={graph} focus={focus} revision={revision} onNavigate={go} onSide={(n, role) => send({ t: "side", nav: n, role })} />;
  else
    body = (
      <SymbolPanel
        file={file}
        report={nav ? statusByPath.get(nav.path) : undefined}
        selected={focus && focus.path === nav?.path ? focus.symbol : nav?.symbol}
        onSelect={(sym, newTab) => nav && go({ path: nav.path, symbol: sym }, { newTab })}
      />
    );

  return (
    <CoordContext.Provider value={coord}>
      <div className="panel-window">
        <div className="panel-window-bar">
          <span className="panel-window-title">{PANELS[panel].title}</span>
          {mainGone && <span className="faint">waiting for the main window…</span>}
          <button
            className="btn small"
            title="Put this panel back in the main window"
            onClick={() => {
              send({ t: "closed", panel });
              leaving.current = true;
              closeSelf();
            }}
          >
            ⇲ dock back
          </button>
        </div>
        <div className="panel-window-body">{body}</div>
      </div>
    </CoordContext.Provider>
  );
}
