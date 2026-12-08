import { useEffect, useRef, useState } from "react";
import { monaco, languageFor } from "../monaco";
import { symbolClass, type Client, type FileNode, type Graph } from "../api";
import type { Nav } from "../App";
import Banner from "./Banner";
import OriginPanel from "./OriginPanel";
import { useLens, type Regions } from "../lens";
import { editorsOf, useNow, useOrg, type Editor } from "../org";
import { EditorBadge, LiveCopy, editorColor } from "./Presence";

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
  /** In a side-by-side pair: close this pane. */
  onClose?: () => void;
  side?: "caller" | "callee";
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

export default function CodeView({ client, nav, file, graph, revision, liveAt, onNavigate, onClearSymbol, onClose, side }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const editor = useRef<monaco.editor.IStandaloneCodeEditor | null>(null);
  const text = useRef<string>("");
  const symDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const liveDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const selDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const condDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const ageDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const markDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  // Hash of the file as loaded/saved: saves refuse if it changed on disk since.
  const hash = useRef<string>("");
  const path = useRef(nav.path);
  path.current = nav.path;
  const saveRef = useRef<() => void>(() => {});
  const [editing, setEditing] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [saveMsg, setSaveMsg] = useState<string | null>(null);
  const [stale, setStale] = useState(false);
  const { profile, heatOn } = useLens();
  const [regions, setRegions] = useState<Regions | null>(null);
  const [originLine, setOriginLine] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [binary, setBinary] = useState(false);
  // Bumps when a file's text is in the editor, so reveals run after loading.
  const [loaded, setLoaded] = useState(0);
  const orgState = useOrg();
  const now = useNow();
  const editors = editorsOf(orgState, nav.path, now);
  const hot = editors.find((e) => e.active);
  const [liveCopy, setLiveCopy] = useState<Editor | null>(null);
  useEffect(() => setLiveCopy(null), [nav.path]);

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
    // Ctrl/Cmd+S saves while editing.
    ed.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => saveRef.current());
    ed.onDidChangeModelContent(() => {
      const v = ed.getModel()?.getValue();
      setDirty(v !== undefined && v !== text.current);
    });
    ageDecor.current = ed.createDecorationsCollection();
    markDecor.current = ed.createDecorationsCollection();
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
        setDirty(false);
        setStale(false);
        setSaveMsg(null);
        const t = r.text ?? "";
        text.current = t;
        hash.current = r.hash;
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
      // Never overwrite unsaved edits: flag the file as changed on disk.
      if (model.getValue() !== text.current) {
        setStale(true);
        return;
      }
      const lines = changedLines(text.current, r.text);
      text.current = r.text;
      hash.current = r.hash;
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

  // Editing: read-only unless switched on.
  useEffect(() => {
    editor.current?.updateOptions({ readOnly: !editing, domReadOnly: !editing });
  }, [editing]);

  const save = async () => {
    const ed = editor.current;
    const model = ed?.getModel();
    if (!ed || !model || !editing) return;
    const value = model.getValue();
    try {
      const r = await client.writeFile(path.current, value, stale ? undefined : hash.current);
      text.current = value;
      hash.current = r.hash;
      setDirty(false);
      setStale(false);
      setSaveMsg("saved");
      setTimeout(() => setSaveMsg(null), 2000);
    } catch (e) {
      const m = String(e).replace(/^Error: /, "");
      setSaveMsg(m);
      if (m.includes("changed on disk")) setStale(true);
    }
  };
  saveRef.current = save;
  const revert = () => {
    const model = editor.current?.getModel();
    if (!model) return;
    if (stale) {
      client.file(nav.path).then((r) => {
        text.current = r.text ?? "";
        hash.current = r.hash;
        model.setValue(text.current);
        setStale(false);
      });
    } else model.setValue(text.current);
  };

  // Conflict markers: tint each side so they are easy to resolve by hand.
  useEffect(() => {
    const model = editor.current?.getModel();
    if (!model) return;
    const decos: monaco.editor.IModelDeltaDecoration[] = [];
    let side: "ours" | "base" | "theirs" | null = null;
    for (let i = 1; i <= model.getLineCount(); i++) {
      const l = model.getLineContent(i);
      if (l.startsWith("<<<<<<< ")) side = "ours";
      else if (l.startsWith("||||||| ")) side = "base";
      else if (l.startsWith("=======") && side) side = "theirs";
      else if (l.startsWith(">>>>>>> ")) {
        decos.push({ range: new monaco.Range(i, 1, i, 1), options: { isWholeLine: true, className: "conflict-mark" } });
        side = null;
        continue;
      } else if (side) {
        decos.push({ range: new monaco.Range(i, 1, i, 1), options: { isWholeLine: true, className: `conflict-${side}` } });
        continue;
      } else continue;
      decos.push({ range: new monaco.Range(i, 1, i, 1), options: { isWholeLine: true, className: "conflict-mark", overviewRuler: { color: "#f87171", position: monaco.editor.OverviewRulerLane.Full } } });
    }
    markDecor.current?.set(decos);
  }, [loaded, revision, dirty]);

  // Heat lens: color each line's gutter by how recently it was last changed.
  useEffect(() => {
    if (!heatOn) {
      ageDecor.current?.clear();
      return;
    }
    let cancelled = false;
    client
      .origin(nav.path)
      .then((o) => {
        if (cancelled) return;
        const times = [...new Set(Object.values(o.changes).map((c) => c.timestamp))].sort((a, b) => a - b);
        const rank = (t: number) => (times.length <= 1 ? 1 : times.indexOf(t) / (times.length - 1));
        ageDecor.current?.set(
          o.lines.map((l) => {
            const c = l.change ? o.changes[l.change] : null;
            const bucket = c ? Math.min(4, Math.floor(rank(c.timestamp) * 4.999)) : 5;
            return {
              range: new monaco.Range(l.line, 1, l.line, 1),
              options: {
                isWholeLine: false,
                linesDecorationsClassName: `age age-${bucket}`,
                hoverMessage: c ? { value: `${c.summary} · ${c.author.split(" <")[0]} · ${new Date(c.timestamp * 1000).toISOString().slice(0, 10)}` } : { value: "uncommitted" },
              },
            };
          }),
        );
      })
      .catch(() => ageDecor.current?.clear());
    return () => {
      cancelled = true;
    };
  }, [client, nav.path, heatOn, loaded, revision]);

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
      if (r.active === false && r.end >= r.start && !r.soft) {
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
    // The call site inside the caller.
    if (symbol && nav.line) {
      selDecor.current?.append([{ range: new monaco.Range(nav.line, 1, nav.line, 1), options: { isWholeLine: true, className: "call-site-line" } }]);
    }
  }, [symbol, nav.line, loaded]);

  // Locked in a method: every line outside the symbol is folded away.
  const [locked, setLocked] = useState(!!nav.lock);
  useEffect(() => setLocked(!!nav.lock), [nav.path, nav.symbol, nav.lock]);
  useEffect(() => {
    const ed = editor.current;
    const n = ed?.getModel()?.getLineCount() ?? 0;
    if (!ed || !n) return;
    const hide: monaco.IRange[] = [];
    if (locked && symbol) {
      if (symbol.start_line > 1) hide.push(new monaco.Range(1, 1, symbol.start_line - 1, 1));
      if (symbol.end_line < n) hide.push(new monaco.Range(symbol.end_line + 1, 1, n, 1));
    }
    (ed as unknown as { setHiddenAreas(r: monaco.IRange[]): void }).setHiddenAreas(hide);
    if (symbol) ed.revealLineNearTop(locked ? symbol.start_line : symbol.start_line);
    if (symbol && nav.line) ed.revealLineInCenterIfOutsideViewport(nav.line);
  }, [locked, symbol, nav.line, loaded]);

  return (
    <div className="code-wrap">
      <div className="code-title">
        {side && <span className={`pane-side ${side}`}>{side}</span>}
        <span className="p">{nav.path}</span>
        {symbol && (
          <button className={`btn small ${locked ? "on" : ""}`} onClick={() => setLocked((v) => !v)} title={locked ? "Show the whole file" : "Show only this method"}>
            {locked ? `🔒 ${symbol.name} · show file` : `🔒 lock to ${symbol.name}`}
          </button>
        )}
        {file && <span>{file.language}</span>}
        {regions && regions.regions.length > 0 && (
          <span className="cond-sum" title={regions.macros.map((m) => `${m.name}: ${m.state}${m.value ? ` = ${m.value}` : ""}`).join("\n")}>
            ⚙ {regions.profile}: {regions.inactive.length} line(s) out · {regions.regions.filter((r) => r.active === null).length} unknown
          </span>
        )}
        {editors.length > 0 && (
          <span className="ed-badges">
            {editors.map((e) => (
              <EditorBadge key={e.key} e={e} onClick={!e.mine && e.hasText ? () => setLiveCopy(e) : undefined} />
            ))}
          </span>
        )}
        <span style={{ marginLeft: "auto" }} className="faint">{editing ? "editing · Ctrl+S saves" : "click a line number to see the change that wrote it"}</span>
        {!binary && (
          <span className="edit-bar">
            {stale && <span className="bad" title="The file changed on disk while you were editing">changed on disk</span>}
            {saveMsg && <span className={saveMsg === "saved" ? "good" : "bad"}>{saveMsg}</span>}
            {editing && dirty && <button className="btn small" onClick={revert}>{stale ? "Reload" : "Revert"}</button>}
            {editing && (
              <button className="btn small primary" disabled={!dirty} onClick={save}>
                {stale ? "Save anyway" : "Save"}
              </button>
            )}
            <button className={`btn small ${editing ? "on" : ""}`} onClick={() => setEditing((v) => !v)} title={editing ? "Back to read-only" : "Edit this file in the working copy"}>
              {editing ? "Done" : "✎ Edit"}
            </button>
          </span>
        )}
        {onClose && (
          <button className="btn small" onClick={onClose} title="Close this pane">
            ✕
          </button>
        )}
      </div>
      {symbol && file && graph && <Banner client={client} file={file} symbol={symbol} graph={graph} onNavigate={onNavigate} onClose={onClearSymbol} />}
      {error && <div className="error" style={{ padding: 14 }}>{error}</div>}
      {binary && <div className="empty">Binary file</div>}
      <div
        className={`editor-frame ${hot ? "being-edited" : editors.length ? "has-editors" : ""}`}
        style={{ display: binary ? "none" : undefined, ...(editors.length ? ({ "--ed": editorColor(hot ?? editors[0]) } as React.CSSProperties) : {}) }}
      >
        {hot && (
          <div className="frame-badge">
            <EditorBadge e={hot} onClick={!hot.mine && hot.hasText ? () => setLiveCopy(hot) : undefined} />
            {hot.symbols.length > 0 && <span className="faint">in {hot.symbols.slice(0, 3).join(", ")}</span>}
            {!hot.mine && hot.hasText && <span className="faint">· click to view their live copy</span>}
          </div>
        )}
        <div ref={box} className="editor" />
      </div>
      {liveCopy && <LiveCopy client={client} path={nav.path} editor={liveCopy} ours={editor.current?.getModel()?.getValue() ?? text.current} onClose={() => setLiveCopy(null)} />}
      {originLine !== null && (
        <OriginPanel client={client} path={nav.path} line={originLine} symbols={file?.symbols ?? []} onClose={() => setOriginLine(null)} onNavigate={onNavigate} />
      )}
    </div>
  );
}
