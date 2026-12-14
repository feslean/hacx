import { useEffect, useRef, useState, type ReactNode } from "react";
import { DOCK_LABEL, PANELS, type DockId, type PanelId } from "../layout";

/** Drag data type for a panel tab. */
export const PANEL_MIME = "application/x-hacx-panel";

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

interface DockProps {
  dock: DockId;
  panels: PanelId[];
  active: PanelId | null;
  /** Panels this view can show; the others are listed but greyed. */
  available: (p: PanelId) => boolean;
  render: (p: PanelId) => ReactNode;
  onActivate: (p: PanelId) => void;
  onMove: (p: PanelId, to: DockId, index?: number) => void;
  onHide: (p: PanelId) => void;
  /** Open the panel in its own window. */
  onPopout: (p: PanelId) => void;
  dragging: PanelId | null;
  setDragging: (p: PanelId | null) => void;
}

/** One dock: its panels as tabs (drag a tab to another dock), the active one below. */
export function Dock({ dock, panels, active, available, render, onActivate, onMove, onHide, onPopout, dragging, setDragging }: DockProps) {
  const [menu, setMenu] = useState<PanelId | null>(null);
  const [over, setOver] = useState<number | null>(null);
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [menu]);
  const shown = active && available(active) ? active : panels.find(available);
  const drop = (e: React.DragEvent, index: number) => {
    const id = e.dataTransfer.getData(PANEL_MIME) as PanelId;
    setOver(null);
    setDragging(null);
    if (id) onMove(id, dock, index);
  };
  return (
    <div className={`dock dock-${dock}`}>
      <div
        className={`dock-tabs ${dragging ? "drop-ok" : ""}`}
        onDragOver={(e) => {
          if (!dragging) return;
          e.preventDefault();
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
            title={`${PANELS[p].tip} · drag to another side to move it`}
            onDragStart={(e) => {
              e.dataTransfer.setData(PANEL_MIME, p);
              e.dataTransfer.effectAllowed = "move";
              setDragging(p);
            }}
            onDragEnd={() => {
              setDragging(null);
              setOver(null);
            }}
            onDragOver={(e) => {
              if (!dragging) return;
              e.preventDefault();
              e.stopPropagation();
              setOver(i);
            }}
            onDrop={(e) => {
              e.stopPropagation();
              drop(e, i);
            }}
            onClick={() => onActivate(p)}
          >
            <span>{PANELS[p].title}</span>
            <button
              className="dock-menu-btn"
              title="Move or hide this panel"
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
                {(["left", "right", "bottom"] as DockId[])
                  .filter((d) => d !== dock)
                  .map((d) => (
                    <button
                      key={d}
                      onClick={() => {
                        setMenu(null);
                        onMove(p, d);
                      }}
                    >
                      Dock {DOCK_LABEL[d]}
                    </button>
                  ))}
                <button
                  title="Its own window: drag it to another monitor. It reopens there next time."
                  onClick={() => {
                    setMenu(null);
                    onPopout(p);
                  }}
                >
                  Pop out to a window ⧉
                </button>
                <button
                  onClick={() => {
                    setMenu(null);
                    onHide(p);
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

/** While a panel is dragged: drop zones on the sides of the window, for docks that are empty. */
export function DropZones({ dragging, empty, onDrop, setDragging }: { dragging: PanelId | null; empty: DockId[]; onDrop: (p: PanelId, d: DockId) => void; setDragging: (p: PanelId | null) => void }) {
  const [over, setOver] = useState<DockId | null>(null);
  if (!dragging) return null;
  return (
    <div className="drop-zones">
      {empty.map((d) => (
        <div
          key={d}
          className={`drop-zone drop-${d} ${over === d ? "over" : ""}`}
          onDragOver={(e) => {
            e.preventDefault();
            setOver(d);
          }}
          onDragLeave={() => setOver(null)}
          onDrop={(e) => {
            const id = e.dataTransfer.getData(PANEL_MIME) as PanelId;
            setOver(null);
            setDragging(null);
            if (id) onDrop(id, d);
          }}
        >
          Dock {DOCK_LABEL[d]}
        </div>
      ))}
    </div>
  );
}
