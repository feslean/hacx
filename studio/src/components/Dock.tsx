import { useEffect, useRef, useState, type ReactNode } from "react";
import { PANEL_MIME, useDragOver } from "../drag";
import { DOCK_LABEL, DOCKS, PANELS, type Layout, type Op, type PanelId, type Spot } from "../layout";
import { endedOutside } from "../popout";

/**
 * A bar between two areas: drag it to resize. `axis` "x" resizes a width,
 * "y" a height; `onResize` gets the pointer's movement since the last call.
 */
export function Splitter({ axis, onResize, onDone }: { axis: "x" | "y"; onResize: (delta: number) => void; onDone?: () => void }) {
  const last = useRef<number | null>(null);
  return (
    <div
      className={`splitter splitter-${axis}`}
      role="separator"
      aria-orientation={axis === "x" ? "vertical" : "horizontal"}
      title="Drag to resize"
      onPointerDown={(e) => {
        e.preventDefault();
        (e.target as Element).setPointerCapture(e.pointerId);
        last.current = axis === "x" ? e.clientX : e.clientY;
        document.body.classList.add(axis === "x" ? "resizing-x" : "resizing-y");
      }}
      onPointerMove={(e) => {
        if (last.current === null) return;
        const p = axis === "x" ? e.clientX : e.clientY;
        if (p !== last.current) onResize(p - last.current);
        last.current = p;
      }}
      onPointerUp={(e) => {
        if (last.current === null) return;
        (e.target as Element).releasePointerCapture(e.pointerId);
        last.current = null;
        document.body.classList.remove("resizing-x", "resizing-y");
        onDone?.();
      }}
    />
  );
}

const sameSpot = (a: Spot, b: Spot) => (a.k === "dock" && b.k === "dock" ? a.dock === b.dock : a.k === "win" && b.k === "win" && a.win === b.win);

/** Menu entries: every place a panel can go but where it is. */
function targets(layout: Layout, here: Spot): { label: string; to: Spot }[] {
  const out: { label: string; to: Spot }[] = DOCKS.map((d) => ({ label: `Main window · ${DOCK_LABEL[d]}`, to: { k: "dock", dock: d } as Spot }));
  layout.windows.forEach((w, i) => {
    const names = [...(w.editor ? ["Code"] : []), ...w.panels.map((p) => PANELS[p].title)].join(", ");
    out.push({ label: `Window ${i + 2}${names ? ` (${names})` : ""}`, to: { k: "win", win: w.id } });
  });
  return out.filter((t) => !sameSpot(t.to, here));
}

interface DockProps {
  /** Where this dock is: a dock of the main window, or an extra window. */
  here: Spot;
  panels: PanelId[];
  active: PanelId | null;
  /** Panels this place can show now; the others are listed but greyed. */
  available: (p: PanelId) => boolean;
  render: (p: PanelId) => ReactNode;
  layout: Layout;
  op: (o: Op) => void;
}

/**
 * Panels as tabs, the active one below. Drag a tab onto any dock of any
 * Studio window to move it there, or let go outside every window to put it
 * in a new window on that spot (another monitor, say). Its ⋯ menu does the same.
 */
export function Dock({ here, panels, active, available, render, layout, op }: DockProps) {
  const [menu, setMenu] = useState<PanelId | null>(null);
  const [over, setOver] = useState<number | null>(null);
  const dragging = useDragOver(PANEL_MIME);
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [menu]);
  const shown = active && available(active) ? active : panels.find(available);
  const accepts = (e: React.DragEvent) => [...e.dataTransfer.types].includes(PANEL_MIME);
  const drop = (e: React.DragEvent, index: number) => {
    const id = e.dataTransfer.getData(PANEL_MIME) as PanelId;
    setOver(null);
    if (id && id in PANELS) {
      e.preventDefault();
      op({ k: "move", panel: id, to: here, index });
    }
  };
  return (
    <div className="dock">
      <div
        className={`dock-tabs ${dragging ? "drop-ok" : ""}`}
        onDragOver={(e) => {
          if (!accepts(e)) return;
          e.preventDefault();
          e.dataTransfer.dropEffect = "move";
          setOver(panels.length);
        }}
        onDragLeave={() => setOver(null)}
        onDrop={(e) => drop(e, over ?? panels.length)}
      >
        {panels.map((p, i) => (
          <div
            key={p}
            className={`dock-tab ${p === shown ? "on" : ""} ${available(p) ? "" : "off"} ${over === i ? "drop-before" : ""}`}
            draggable
            title={`${PANELS[p].tip}\nDrag onto any panel bar to move it there, or out of the window to open it in a new window there`}
            onDragStart={(e) => {
              e.dataTransfer.setData(PANEL_MIME, p);
              e.dataTransfer.setData("text/plain", PANELS[p].title);
              e.dataTransfer.effectAllowed = "move";
            }}
            onDragEnd={(e) => {
              setOver(null);
              if (endedOutside(e)) op({ k: "tear", panel: p, x: e.screenX, y: e.screenY });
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
            onClick={() => op({ k: "activate", panel: p })}
          >
            <span>{PANELS[p].title}</span>
            <button
              className="dock-menu-btn"
              title="Move this panel to another place or window"
              onPointerDown={(e) => e.stopPropagation()}
              onClick={(e) => {
                e.stopPropagation();
                setMenu(menu === p ? null : p);
              }}
            >
              ⋯
            </button>
            {menu === p && (
              <div className="dock-menu" onPointerDown={(e) => e.stopPropagation()}>
                {targets(layout, here).map((t) => (
                  <button
                    key={t.to.k === "dock" ? t.to.dock : t.to.win}
                    onClick={() => {
                      setMenu(null);
                      op({ k: "move", panel: p, to: t.to });
                    }}
                  >
                    {t.label}
                  </button>
                ))}
                <button
                  title="Its own window: drag it to any monitor. It reopens there next time."
                  onClick={() => {
                    setMenu(null);
                    op({ k: "tear", panel: p });
                  }}
                >
                  New window ⧉
                </button>
                <button
                  onClick={() => {
                    setMenu(null);
                    op({ k: "hide", panel: p });
                  }}
                >
                  Hide
                </button>
              </div>
            )}
          </div>
        ))}
      </div>
      <div className="dock-body">{shown ? render(shown) : <div className="empty">Nothing to show here in this view.</div>}</div>
    </div>
  );
}

/** While a panel is dragged over this window: drop zones for the main window's empty docks. */
export function DropZones({ empty, op }: { empty: Spot[]; op: (o: Op) => void }) {
  const dragging = useDragOver(PANEL_MIME);
  const [over, setOver] = useState<string | null>(null);
  if (!dragging || !empty.length) return null;
  const key = (s: Spot) => (s.k === "dock" ? s.dock : s.win);
  return (
    <div className="drop-zones">
      {empty.map((s) => (
        <div
          key={key(s)}
          className={`drop-zone drop-${s.k === "dock" ? s.dock : "right"} ${over === key(s) ? "over" : ""}`}
          onDragOver={(e) => {
            e.preventDefault();
            e.dataTransfer.dropEffect = "move";
            setOver(key(s));
          }}
          onDragLeave={() => setOver(null)}
          onDrop={(e) => {
            const id = e.dataTransfer.getData(PANEL_MIME) as PanelId;
            setOver(null);
            if (id && id in PANELS) {
              e.preventDefault();
              op({ k: "move", panel: id, to: s });
            }
          }}
        >
          {s.k === "dock" ? `Dock ${DOCK_LABEL[s.dock]}` : "Dock here"}
        </div>
      ))}
    </div>
  );
}
