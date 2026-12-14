import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Client, type FileReport, type Graph, type Info, type MergeInfo, type Status } from "../api";
import type { Nav } from "../App";
import type { Target } from "../codeintel";
import type { Session } from "../connect";
import { CoordContext, EMPTY_COORD, type Coord } from "../coord";
import type { Layout, Op } from "../layout";
import { EMPTY_ORG, OrgContext, type LocalEdit, type Org, type OrgEvent } from "../org";
import { channel, closeSelf, setWindowTitle, tabsKey, watchWindow, type PopMsg } from "../popout";
import type { View } from "./TopBar";
import { Dock, DropZones, Splitter } from "./Dock";
import { EditorArea } from "./Editor";
import { useEditor } from "../useEditor";
import { renderPanel } from "./Panels";

/**
 * An extra Studio window (on another monitor, say): panels, an editor, or
 * both. It reads from hxd itself; the main window tells it which panels it
 * holds and what the editor in use shows, and takes its layout changes.
 */
export default function StudioWindow({ session, id }: { session: Session; id: string }) {
  const client = useMemo(() => new Client(session.port, session.token), [session]);
  const bc = useMemo(() => channel(session.root), [session.root]);
  const send = useCallback((m: PopMsg) => bc.postMessage(m), [bc]);
  const op = useCallback((o: Op) => send({ t: "op", op: o }), [send]);
  const leaving = useRef(false);

  // From the main window.
  const [main, setMain] = useState<{ layout: Layout; editor: string; nav: Nav | null; focus: Target | null; view: View } | null>(null);
  const [mainGone, setMainGone] = useState(false);

  // From hxd.
  const [info, setInfo] = useState<Info | null>(null);
  const [graph, setGraph] = useState<Graph | null>(null);
  const [status, setStatus] = useState<Status | null>(null);
  const [merge, setMerge] = useState<MergeInfo | null>(null);
  const [coord, setCoord] = useState<Coord>(EMPTY_COORD);
  const [org, setOrg] = useState<Org>(EMPTY_ORG);
  const [skew, setSkew] = useState(0);
  const [feed, setFeed] = useState<OrgEvent[]>([]);
  const [revision, setRevision] = useState(0);
  const [tagsRev, setTagsRev] = useState(0);
  const [liveEdits, setLiveEdits] = useState<Map<string, number>>(new Map());
  const [localEdits, setLocalEdits] = useState<Map<string, LocalEdit>>(new Map());

  const ed = useEditor(tabsKey(id));
  const edRef = useRef(ed);
  edRef.current = ed;
  const me = main?.layout.windows.find((w) => w.id === id) ?? null;
  const inUse = main?.editor === id;

  useEffect(() => {
    bc.onmessage = (e: MessageEvent<PopMsg>) => {
      const m = e.data;
      if (m.t === "state") {
        setMain({ layout: m.layout, editor: m.editor, nav: m.nav, focus: m.focus, view: m.view });
        setMainGone(false);
        // Not in the layout any more (its last panel moved away): close.
        if (!m.layout.windows.some((w) => w.id === id)) {
          leaving.current = true;
          closeSelf();
        }
      }
      if (m.t === "open" && m.win === id) {
        if (m.side) edRef.current.openSide(m.nav, m.side);
        else edRef.current.navigate(m.nav, m.how);
      }
      if (m.t === "tab-taken" && m.win === id) edRef.current.closeTab(m.id);
      if (m.t === "ping" && !leaving.current) send({ t: "alive", win: id });
      if (m.t === "bye") {
        leaving.current = true;
        closeSelf();
      }
    };
    send({ t: "hello", win: id });
    let undo: (() => void) | undefined;
    watchWindow(id, () => {
      if (!leaving.current) op({ k: "close-window", win: id });
    }).then((f) => (undo = f));
    return () => {
      bc.onmessage = null;
      undo?.();
    };
  }, [bc, id, send, op]);

  useEffect(() => {
    if (main) return;
    const t = setTimeout(() => setMainGone(true), 2500);
    return () => clearTimeout(t);
  }, [main]);

  useEffect(() => {
    if (me) setWindowTitle(me);
  }, [me]);

  // While this is the editor in use, the main window (and every panel) follows it.
  const report = useCallback(() => send({ t: "editor", win: id, nav: edRef.current.nav, focus: edRef.current.focus }), [send, id]);
  useEffect(() => {
    if (inUse) report();
  }, [inUse, ed.nav, ed.focus, report]);

  const refresh = useCallback(async () => {
    client.graph().then(setGraph).catch(() => {});
    client.info().then(setInfo).catch(() => {});
    client.status().then(setStatus).catch(() => {});
    client.merge().then(setMerge).catch(() => setMerge(null));
  }, [client]);
  useEffect(() => {
    refresh();
    client.coord().then(setCoord).catch(() => {});
    client
      .org()
      .then((o) => {
        setOrg(o);
        if (o.now) setSkew(o.now - Date.now());
      })
      .catch(() => {});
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
          if (e.changes.some((c) => c.agent))
            setLocalEdits((m) => {
              const n = new Map(m);
              for (const c of e.changes) if (c.agent) n.set(c.path, { agent: c.agent, at: Date.now(), symbols: (c.delta ?? []).map((s) => s.path) });
              return n;
            });
        }
        if (e.type === "tags_changed") setTagsRev((r) => r + 1);
        if (e.type === "org") {
          const { events, ...o } = e;
          setOrg(o);
          if (o.now) setSkew(o.now - Date.now());
          if (events.length) setFeed((f) => [...f, ...events.filter((x) => x.type !== "session")].slice(-80));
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

  // Fade the "live" marks.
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

  if (!main || !me) {
    return (
      <div className="studio-window">
        <div className="empty">{mainGone ? "Waiting for the main hacx Studio window…" : "Connecting…"}</div>
      </div>
    );
  }

  const ctx = {
    client,
    root: session.root,
    graph,
    status,
    statusByPath,
    merge,
    importing: false,
    refresh,
    liveEdits,
    revision,
    tagsRev,
    head: info?.head ?? "",
    nav: main.nav,
    focus: main.focus,
    go: (nav: Nav, how?: { newTab?: boolean }) => send({ t: "navigate", nav, how }),
    side: (nav: Nav, side?: "caller" | "callee" | "beside") => send({ t: "navigate", nav, side: side ?? "beside" }),
  };
  const dock = me.panels.length > 0 && (
    <Dock here={{ k: "win", win: id }} panels={me.panels} active={me.active} available={() => true} render={(p) => renderPanel(p, ctx)} layout={main.layout} op={op} />
  );

  return (
    <OrgContext.Provider value={{ org, skew, feed, local: localEdits, me: info?.agent ?? "" }}>
      <CoordContext.Provider value={{ ...coord, me: info?.agent }}>
        <div className="studio-window">
          {me.editor ? (
            <div className="main">
              <div className="center-col">
                <section className={`pane pane-center ${inUse ? "editor-in-use" : ""}`}>
                  <EditorArea
                    ed={ed}
                    win={id}
                    client={client}
                    graph={graph}
                    revision={revision}
                    liveEdits={liveEdits}
                    localEdits={localEdits}
                    head={info?.head ?? undefined}
                    op={op}
                    send={send}
                    onActive={report}
                    empty="Drag code tabs here from any Studio window. Links clicked anywhere open here while this editor is the one in use."
                  />
                </section>
              </div>
              {dock && (
                <>
                  <Splitter axis="x" onResize={(d) => op({ k: "side", win: id, width: me.side - d })} />
                  <aside className="pane dock-slot side" style={{ width: me.side }}>
                    {dock}
                  </aside>
                </>
              )}
              <DropZones empty={dock ? [] : [{ k: "win", win: id }]} op={op} />
            </div>
          ) : (
            <div className="main">
              <aside className="pane dock-slot whole">{dock}</aside>
            </div>
          )}
        </div>
      </CoordContext.Provider>
    </OrgContext.Provider>
  );
}
