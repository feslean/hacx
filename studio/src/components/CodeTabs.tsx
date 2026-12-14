import { useState } from "react";
import type { Nav } from "../App";
import { endedOutside } from "../popout";
import { TAB_MIME } from "../drag";

export interface CodeTab {
  id: string;
  nav: Nav;
}

/** What a dragged code tab carries: the window it is from, its id and place. */
export interface TabDrag {
  win: string;
  id: string;
  nav: Nav;
}

const base = (p: string) => p.split("/").pop() ?? p;
const last = (s: string) => s.split(/::|\./).pop() ?? s;

/** A tab's label: the function it shows, else the file. */
const tabLabel = (n: Nav) => (n.symbol ? last(n.symbol) : base(n.path));

interface Props {
  tabs: CodeTab[];
  active: string;
  /** This window ("main" or an extra window's id). */
  win: string;
  onSelect: (id: string) => void;
  onClose: (id: string) => void;
  /** A tab dropped on this bar at `index`, from this window or another. */
  onDrop: (d: TabDrag, index: number) => void;
  /** A tab dragged out of every window (screen x, y), or sent to a new window. */
  onTear: (t: CodeTab, x?: number, y?: number) => void;
}

/**
 * The open code tabs. Middle-click or × closes one; drag one to reorder it,
 * onto another window's tabs to move it there, or out of the window to open
 * it in a new window there.
 */
export default function CodeTabs({ tabs, active, win, onSelect, onClose, onDrop, onTear }: Props) {
  const [over, setOver] = useState<number | null>(null);
  const accepts = (e: React.DragEvent) => [...e.dataTransfer.types].includes(TAB_MIME);
  const drop = (e: React.DragEvent, index: number) => {
    setOver(null);
    try {
      const d = JSON.parse(e.dataTransfer.getData(TAB_MIME)) as TabDrag;
      if (d && typeof d.id === "string" && d.nav?.path) {
        e.preventDefault();
        onDrop(d, index);
      }
    } catch {
      /* not a tab */
    }
  };
  const cur = tabs.find((t) => t.id === active);
  return (
    <div
      className={`code-tabs ${over !== null ? "drop-ok" : ""}`}
      role="tablist"
      onDragOver={(e) => {
        if (!accepts(e)) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = "move";
        setOver(tabs.length);
      }}
      onDragLeave={() => setOver(null)}
      onDrop={(e) => drop(e, over ?? tabs.length)}
    >
      {tabs.map((t, i) => (
        <div
          key={t.id}
          role="tab"
          aria-selected={t.id === active}
          className={`code-tab ${t.id === active ? "on" : ""} ${over === i ? "drop-before" : ""}`}
          title={`${t.nav.path}${t.nav.symbol ? ` · ${t.nav.symbol}` : ""}${t.nav.pair ? ` | ${t.nav.pair.path}` : ""}\nDrag to another window's tabs, or out of the window for a new one · middle-click to close`}
          draggable
          onDragStart={(e) => {
            e.dataTransfer.setData(TAB_MIME, JSON.stringify({ win, id: t.id, nav: t.nav } satisfies TabDrag));
            e.dataTransfer.setData("text/plain", t.nav.path);
            e.dataTransfer.effectAllowed = "move";
          }}
          onDragEnd={(e) => {
            setOver(null);
            if (endedOutside(e)) onTear(t, e.screenX, e.screenY);
          }}
          onDragOver={(e) => {
            if (!accepts(e)) return;
            e.preventDefault();
            e.stopPropagation();
            e.dataTransfer.dropEffect = "move";
            setOver(i);
          }}
          onDrop={(e) => {
            e.stopPropagation();
            drop(e, i);
          }}
          onClick={() => onSelect(t.id)}
          onAuxClick={(e) => {
            if (e.button === 1) {
              e.preventDefault();
              onClose(t.id);
            }
          }}
        >
          <span className="code-tab-name">{tabLabel(t.nav)}</span>
          {t.nav.symbol && <span className="code-tab-file">{base(t.nav.path)}</span>}
          {t.nav.pair && <span className="code-tab-file">| {tabLabel(t.nav.pair)}</span>}
          <button
            className="code-tab-x"
            title="Close"
            onClick={(e) => {
              e.stopPropagation();
              onClose(t.id);
            }}
          >
            ×
          </button>
        </div>
      ))}
      <span className="code-tabs-fill" />
      {cur && (
        <button className="code-tab-win" title="Move this tab to a new window (for another monitor). You can also drag a tab out of the window." onClick={() => onTear(cur)}>
          ⧉
        </button>
      )}
    </div>
  );
}
