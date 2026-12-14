import { useMemo, useState } from "react";
import { CLASS_LABEL, CLASS_ORDER, symbolClass, type FileNode, type FileReport, type Symbol, type SymbolClass } from "../api";

interface Props {
  file: FileNode | null;
  report?: FileReport;
  selected?: string;
  /** `newTab`: Ctrl/Cmd+click or middle click. */
  onSelect: (symbolPath: string, newTab: boolean) => void;
}

const SIGIL = { added: "+", modified: "~", removed: "−", renamed: "›" } as const;

export default function SymbolPanel({ file, report, selected, onSelect }: Props) {
  const [q, setQ] = useState("");
  const changed = useMemo(() => {
    const m = new Map<string, "added" | "modified" | "removed" | "renamed">();
    for (const s of report?.symbols ?? []) m.set(s.path, s.status);
    return m;
  }, [report]);

  const groups = useMemo(() => {
    const g = new Map<SymbolClass, Symbol[]>();
    const needle = q.trim().toLowerCase();
    for (const s of file?.symbols ?? []) {
      if (needle && !s.path.toLowerCase().includes(needle)) continue;
      const c = symbolClass(s);
      if (!g.has(c)) g.set(c, []);
      g.get(c)!.push(s);
    }
    return CLASS_ORDER.filter((c) => g.has(c)).map((c) => [c, g.get(c)!] as const);
  }, [file, q]);

  if (!file) return <div className="empty">Select a file to list its symbols.</div>;
  return (
    <>
      <div className="head">
        <span>Symbols</span>
        <span className="faint">{file.language}</span>
      </div>
      <input className="search" placeholder="Filter symbols…" value={q} onChange={(e) => setQ(e.target.value)} />
      <div className="scroll">
        {groups.map(([cls, syms]) => (
          <div key={cls}>
            <div className="group-h">
              <span className={`bar bg-${cls}`} />
              {CLASS_LABEL[cls]}
              <span className="n">{syms.length}</span>
            </div>
            {syms.map((s) => {
              const dot = s.path.lastIndexOf(s.name);
              const qual = dot > 0 ? s.path.slice(0, dot) : "";
              const ch = changed.get(s.path);
              return (
                <div key={`${s.kind}:${s.path}:${s.start_line}`} className={`sym cls-${cls} ${selected === s.path ? "sel" : ""}`} onClick={(e) => onSelect(s.path, e.ctrlKey || e.metaKey)} onAuxClick={(e) => e.button === 1 && onSelect(s.path, true)} title={s.signature}>
                  <span className={`sw bg-${cls}`} />
                  <span className="nm">
                    {ch && <span className={`chg st ${ch}`}>{SIGIL[ch]}</span>}
                    <span className="q">{qual}</span>
                    {s.name}
                  </span>
                  <span className="k">{s.kind === "prototype" ? "decl" : s.kind} · {s.start_line}</span>
                </div>
              );
            })}
          </div>
        ))}
        {groups.length === 0 && <div className="empty">No symbols</div>}
        {(report?.symbols ?? []).some((s) => s.status === "removed") && (
          <div>
            <div className="group-h">Removed since last change</div>
            {report!.symbols!.filter((s) => s.status === "removed").map((s) => (
              <div key={s.path} className="sym">
                <span className="sw" style={{ background: "var(--c-removed)" }} />
                <span className="nm" style={{ textDecoration: "line-through", color: "var(--muted)" }}>{s.path}</span>
                <span className="k">{s.kind}</span>
              </div>
            ))}
          </div>
        )}
      </div>
    </>
  );
}
