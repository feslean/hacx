import { useEffect, useRef, useState } from "react";
import { monaco, languageFor } from "../monaco";
import { symbolClass, type Client, type FileNode, type Graph } from "../api";
import type { Nav } from "../App";
import Banner from "./Banner";
import OriginPanel from "./OriginPanel";
import { useLens, type Regions } from "../lens";

interface Props {
  client: Client;
  nav: Nav;
  file: FileNode | null;
  graph: Graph | null;
  /** Bumps on every live event; re-fetch when our file was edited. */
  revision: number;
  liveAt?: number;
  onNavigate: (n: Nav) => void;
  onClearSymbol: () => void;
}

/** Lines of `next` that differ from `prev` (cheap positional compare + tail anchoring). */
function changedLines(prev: string, next: string): number[] {
  const a = prev.split("\n");
  const b = next.split("\n");
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head++;
  let ta = a.length - 1;
  let tb = b.length - 1;
  while (ta >= head && tb >= head && a[ta] === b[tb]) {
    ta--;
    tb--;
  }
  const out: number[] = [];
  for (let i = head; i <= tb; i++) out.push(i + 1);
  return out;
}

export default function CodeView({ client, nav, file, graph, revision, liveAt, onNavigate, onClearSymbol }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const editor = useRef<monaco.editor.IStandaloneCodeEditor | null>(null);
  const text = useRef<string>("");
  const symDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const liveDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const selDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const condDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const { profile } = useLens();
  const [regions, setRegions] = useState<Regions | null>(null);
  const [originLine, setOriginLine] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [binary, setBinary] = useState(false);
  // Bumps when a file's text is in the editor, so reveals run after loading.
  const [loaded, setLoaded] = useState(0);

  // One editor for the component's lifetime.
  useEffect(() => {
    if (!box.current) return;
    const ed = monaco.editor.create(box.current, {
      theme: "hacx",
      readOnly: true,
      domReadOnly: true,
      automaticLayout: true,
      minimap: { enabled: true, renderCharacters: false, scale: 1 },
      fontFamily: "JetBrains Mono, Cascadia Code, Consolas, monospace",
      fontSize: 13,
      lineHeight: 20,
      scrollBeyondLastLine: false,
      renderLineHighlight: "all",
      glyphMargin: false,
      lineDecorationsWidth: 10,
      smoothScrolling: true,
      stickyScroll: { enabled: true },
    });
    ed.onMouseDown((e) => {
      const t = e.target.type;
      if (t === monaco.editor.MouseTargetType.GUTTER_LINE_NUMBERS || t === monaco.editor.MouseTargetType.GUTTER_LINE_DECORATIONS) {
        if (e.target.position) setOriginLine(e.target.position.lineNumber);
      }
    });
    symDecor.current = ed.createDecorationsCollection();
    liveDecor.current = ed.createDecorationsCollection();
    selDecor.current = ed.createDecorationsCollection();
    condDecor.current = ed.createDecorationsCollection();
    editor.current = ed;
    return () => {
      ed.getModel()?.dispose();
      ed.dispose();
      editor.current = null;
    };
  }, []);

  // Load the file when the path changes.
  useEffect(() => {
    let cancelled = false;
    setOriginLine(nav.line ?? null);
    client
      .file(nav.path)
      .then((r) => {
        if (cancelled || !editor.current) return;
        setBinary(r.binary);
        setError(null);
        const t = r.text ?? "";
        text.current = t;
        const old = editor.current.getModel();
        editor.current.setModel(monaco.editor.createModel(t, languageFor(nav.path)));
        old?.dispose();
        setLoaded((n) => n + 1);
      })
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client, nav.path]);

  // Live edit of this file: update in place, keep scroll, flash changed lines.
  useEffect(() => {
    if (!liveAt) return;
    let cancelled = false;
    client.file(nav.path).then((r) => {
      const ed = editor.current;
      const model = ed?.getModel();
      if (cancelled || !ed || !model || r.text == null || r.text === text.current) return;
      const lines = changedLines(text.current, r.text);
      text.current = r.text;
      const view = ed.saveViewState();
      model.setValue(r.text);
      if (view) ed.restoreViewState(view);
      liveDecor.current?.set(
        lines.map((l) => ({ range: new monaco.Range(l, 1, l, 1), options: { isWholeLine: true, className: "live-line" } })),
      );
      setTimeout(() => liveDecor.current?.clear(), 2500);
    });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [revision]);

  // Symbol class bars in the gutter.
  useEffect(() => {
    const syms = file?.symbols ?? [];
    symDecor.current?.set(
      syms
        .filter((s) => s.kind !== "prototype")
        .map((s) => {
          const cls = symbolClass(s);
          // Types only mark their header line so methods keep their own color.
          const end = cls === "type" ? s.start_line : s.end_line;
          return {
            range: new monaco.Range(s.start_line, 1, end, 1),
            options: { isWholeLine: true, linesDecorationsClassName: `gut-${cls}`, overviewRuler: { color: `var(--c-${cls})`, position: monaco.editor.OverviewRulerLane.Left } },
          };
        }),
    );
  }, [file, revision, loaded]);

  // Build profile: fetch regions for this file (and again after edits).
  useEffect(() => {
    if (!profile) {
      setRegions(null);
      return;
    }
    let cancelled = false;
    client
      .regions(nav.path, profile)
      .then((r) => !cancelled && setRegions(r))
      .catch(() => !cancelled && setRegions(null));
    return () => {
      cancelled = true;
    };
  }, [client, nav.path, profile, revision]);

  // Dim compiled-out lines; mark each directive with its verdict.
  useEffect(() => {
    if (!regions || regions.regions.length === 0) {
      condDecor.current?.clear();
      return;
    }
    const decos: monaco.editor.IModelDeltaDecoration[] = [];
    for (const r of regions.regions) {
      const verdict = r.active === true ? "on" : r.active === false ? "off" : "unknown";
      const what = verdict === "on" ? "compiled" : verdict === "off" ? "compiled out" : "unknown (the profile doesn't say)";
      decos.push({
        range: new monaco.Range(r.line, 1, r.line, 1),
        options: {
          isWholeLine: true,
          className: `cond-head ${verdict}`,
          hoverMessage: { value: `**${regions.profile}**: \`${r.cond}\` is ${what}${r.names.length ? `\n\nreads: ${r.names.join(", ")}` : ""}` },
          overviewRuler: verdict === "off" ? { color: "#55556a", position: monaco.editor.OverviewRulerLane.Right } : undefined,
        },
      });
      if (r.active === false && r.end >= r.start) {
        decos.push({ range: new monaco.Range(r.start, 1, r.end, 1), options: { isWholeLine: true, className: "dead-code", inlineClassName: "dead-text" } });
      }
    }
    condDecor.current?.set(decos);
  }, [regions, loaded]);

  // Selected symbol: reveal and tint its range.
  const symbol = nav.symbol ? file?.symbols.find((s) => s.path === nav.symbol) : undefined;
  useEffect(() => {
    const ed = editor.current;
    if (!ed) return;
    if (symbol) {
      ed.revealLineNearTop(symbol.start_line, monaco.editor.ScrollType.Smooth);
      selDecor.current?.set([
        { range: new monaco.Range(symbol.start_line, 1, symbol.end_line, 1), options: { isWholeLine: true, className: "origin-line" } },
      ]);
    } else {
      selDecor.current?.clear();
      if (nav.line) ed.revealLineInCenter(nav.line);
    }
  }, [symbol, nav.line, loaded]);

  return (
    <div className="code-wrap">
      <div className="code-title">
        <span className="p">{nav.path}</span>
        {file && <span>{file.language}</span>}
        {regions && regions.regions.length > 0 && (
          <span className="cond-sum" title={regions.macros.map((m) => `${m.name}: ${m.state}${m.value ? ` = ${m.value}` : ""}`).join("\n")}>
            ⚙ {regions.profile}: {regions.inactive.length} line(s) out · {regions.regions.filter((r) => r.active === null).length} unknown
          </span>
        )}
        <span style={{ marginLeft: "auto" }} className="faint">click a line number to see the change that wrote it</span>
      </div>
      {symbol && file && graph && <Banner client={client} file={file} symbol={symbol} graph={graph} onNavigate={onNavigate} onClose={onClearSymbol} />}
      {error && <div className="error" style={{ padding: 14 }}>{error}</div>}
      {binary && <div className="empty">Binary file</div>}
      <div ref={box} className="editor" style={{ display: binary ? "none" : undefined }} />
      {originLine !== null && (
        <OriginPanel client={client} path={nav.path} line={originLine} symbols={file?.symbols ?? []} onClose={() => setOriginLine(null)} onNavigate={onNavigate} />
      )}
    </div>
  );
}
