import { useRef, useState } from "react";
import type { Client, Graph } from "../api";
import type { Nav } from "../App";
import type { LocalEdit } from "../org";
import type { Op } from "../layout";
import { newWinId } from "../layout";
import { tabsKey, type PopMsg } from "../popout";
import CodeTabs, { type CodeTab } from "./CodeTabs";
import CodeView from "./CodeView";
import { Splitter } from "./Dock";
import { TAB_MIME, useDragOver } from "../drag";
import type { EditorState } from "../useEditor";

/** The label on each of a pair of panes, from what the second is to the first. */
function paneSide(role: Nav["role"], i: number): "caller" | "callee" | undefined {
  if (role === "beside") return undefined;
  if (role === "caller") return i === 0 ? "callee" : "caller";
  return i === 0 ? "caller" : "callee";
}

interface AreaProps {
  ed: EditorState;
  /** This window: "main" or an extra window's id. */
  win: string;
  client: Client;
  graph: Graph | null;
  revision: number;
  liveEdits: Map<string, number>;
  localEdits: Map<string, LocalEdit>;
  head?: string;
  /** Change the layout (opens an editor window for a torn-off tab). */
  op: (o: Op) => void;
  send: (m: PopMsg) => void;
  /** The user is working in this editor (it becomes the one links open in). */
  onActive: () => void;
  empty?: string;
}

/**
 * Code tabs over one file, or two side by side. Drag a tab onto another
 * window's tabs to move it there, or out of every window to open it in a
 * new editor window on that spot.
 */
export function EditorArea({ ed, win, client, graph, revision, liveEdits, localEdits, head, op, send, onActive, empty }: AreaProps) {
  const [split, setSplit] = useState(0.5);
  const splitBox = useRef<HTMLDivElement>(null);
  const draggingTab = useDragOver(TAB_MIME);
  const nav = ed.nav;
  const tear = (t: CodeTab, x?: number, y?: number) => {
    const id = newWinId();
    localStorage.setItem(tabsKey(id), JSON.stringify({ tabs: [t], active: t.id }));
    op({ k: "editor", id, x, y });
    ed.closeTab(t.id);
  };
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
      head={head}
      onNavigate={(to) => ed.navigate(to)}
      onClearSymbol={() =>
        nav && ed.setNav(i === null ? { path: nav.path } : i === 0 ? { path: nav.path, line: nav.line, pair: nav.pair } : { ...nav, pair: { path: nav.pair!.path } })
      }
      onClose={i === null || !nav ? undefined : () => ed.setNav(i === 0 ? nav.pair! : { ...nav, pair: undefined })}
      side={i === null || !nav?.pair ? undefined : paneSide(nav.pair.role, i)}
      onFocus={ed.setFocus}
      onBack={ed.back}
      onForward={ed.forward}
    />
  );
  return (
    <div className="code-area" onPointerDownCapture={onActive}>
      {(ed.tabs.length > 0 || draggingTab) && (
        <CodeTabs
          tabs={ed.tabs}
          active={ed.active}
          win={win}
          onSelect={ed.select}
          onClose={ed.closeTab}
          onDrop={(d, index) => {
            onActive();
            if (d.win === win) ed.moveTab(d.id, index);
            else {
              ed.addTab(d.nav, index);
              send({ t: "tab-taken", win: d.win, id: d.id });
            }
          }}
          onTear={tear}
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
        <div className="empty">{empty ?? "Pick a file in the Files panel or on the map. Ctrl+click anything to open it in a new tab."}</div>
      )}
    </div>
  );
}
