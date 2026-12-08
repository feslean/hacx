import { useEffect, useRef } from "react";
import type { Graph } from "../api";
import type { Nav } from "../App";

export interface MenuItem {
  label: string;
  hint?: string;
  run: () => void;
}
export interface Menu {
  x: number;
  y: number;
  title?: string;
  items: MenuItem[];
}

/** A right-click menu at screen coordinates; closes on pick, Esc or a click elsewhere. */
export default function ContextMenu({ menu, onClose }: { menu: Menu; onClose: () => void }) {
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const away = (ev: Event) => {
      if (!box.current?.contains(ev.target as Node)) onClose();
    };
    const esc = (ev: KeyboardEvent) => ev.key === "Escape" && onClose();
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", esc);
    window.addEventListener("wheel", onClose, { passive: true });
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", esc);
      window.removeEventListener("wheel", onClose);
    };
  }, [onClose]);
  const x = Math.min(menu.x, window.innerWidth - 300);
  const y = Math.min(menu.y, window.innerHeight - 40 - 34 * menu.items.length);
  return (
    <div ref={box} className="ctx-menu" style={{ left: x, top: y }} onContextMenu={(e) => e.preventDefault()}>
      {menu.title && <div className="ctx-title">{menu.title}</div>}
      {menu.items.map((it, i) => (
        <button
          key={i}
          onClick={() => {
            onClose();
            it.run();
          }}
        >
          {it.label}
          {it.hint && <em>{it.hint}</em>}
        </button>
      ))}
    </div>
  );
}

const tail = (p: string) => p.split("/").pop() ?? p;

/** Menu items for one symbol (an API): the file locked to that method, or the whole file. */
export function symbolItems(path: string, symbol: string | null | undefined, nav: (n: Nav) => void): MenuItem[] {
  if (!symbol) return [{ label: `Open ${tail(path)}`, hint: path, run: () => nav({ path }) }];
  const name = symbol.split("::").pop();
  return [
    { label: `Open locked in ${name}`, hint: "only this method", run: () => nav({ path, symbol, lock: true }) },
    { label: `Open ${tail(path)} at ${name}`, hint: "whole file", run: () => nav({ path, symbol }) },
  ];
}

export interface Rel {
  kind: "import" | "call";
  from: string;
  to: string;
  fromSymbol?: string | null;
  toSymbol?: string | null;
  line?: number;
}

/** Where a relation's call site is, when the graph knows it. */
export function callLine(graph: Graph | null, r: Rel): number | undefined {
  if (r.line !== undefined) return r.line;
  const e = graph?.edges.find(
    (x) => x.kind === r.kind && x.from === r.from && x.to === r.to && (!r.fromSymbol || x.from_symbol === r.fromSymbol) && (!r.toSymbol || x.to_symbol === r.toSymbol),
  );
  return e?.line;
}

/** Menu items for one relation: caller and callee side by side, or either alone. */
export function relationItems(graph: Graph | null, r: Rel, nav: (n: Nav) => void): MenuItem[] {
  const line = callLine(graph, r);
  const caller: Nav = { path: r.from, symbol: r.fromSymbol ?? undefined, lock: !!r.fromSymbol, line };
  const callee: Nav = { path: r.to, symbol: r.toSymbol ?? undefined, lock: !!r.toSymbol };
  const call = r.kind === "call";
  const a = r.fromSymbol ? r.fromSymbol.split("::").pop() : tail(r.from);
  const b = r.toSymbol ? r.toSymbol.split("::").pop() : tail(r.to);
  return [
    { label: call ? "Caller and callee side by side" : "Importer and imported side by side", hint: `${a} → ${b}`, run: () => nav({ ...caller, pair: callee }) },
    { label: call ? `Open the caller · ${a}` : `Open the importer · ${tail(r.from)}`, hint: line ? `at line ${line}` : r.from, run: () => nav(caller) },
    { label: call ? `Open the callee · ${b}` : `Open the imported · ${tail(r.to)}`, hint: r.to, run: () => nav(callee) },
  ];
}
