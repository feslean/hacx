import { useEffect, useRef, useState } from "react";
import { monaco, languageFor } from "../monaco";
import { authorName, baseName, symbolClass, type Client, type FileNode, type Graph } from "../api";
import { attachPane, chainAt, focusAt, syncCaches, type Target } from "../codeintel";
import { diffLines, mapLine, type Hunk } from "../lineDiff";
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
  /** Agent behind the last live edit of this file, if known. */
  liveAgent?: string;
  /** HEAD change id: the base for the uncommitted-change marks. */
  head?: string | null;
  onNavigate: (n: Nav) => void;
  onClearSymbol: () => void;
  /** In a side-by-side pair: close this pane. */
  onClose?: () => void;
  side?: "caller" | "callee";
  /** The function at the cursor changed (drives the inspector). */
  onFocus?: (t: Target | null) => void;
  /** Navigation history: Alt+← / Alt+→. */
  onBack?: () => void;
  onForward?: () => void;
}

/** Live edits stay marked this long (matches the live feed). */
const RECENT_MS = 5 * 60_000;

interface RecentMark {
  line: number;
  at: number;
  by?: string;
  /** Lines were removed just below this one. */
  del?: boolean;
}

/** Recent live edits per file, kept across visits; `text` is what the marks' lines refer to. */
const recentStore = new Map<string, { text: string; marks: RecentMark[] }>();

/** Carry a file's recent marks onto `next`; with `by`, mark what changed as a new edit. */
function noteRecent(path: string, next: string, edit?: { prev: string; by?: string }) {
  const s = recentStore.get(path);
  const prev = edit?.prev ?? s?.text;
  if (prev === undefined || prev === next) return;
  const hunks = diffLines(prev.split("\n"), next.split("\n"));
  const at = Date.now();
  const marks = (s?.marks ?? []).flatMap((m) => {
    const l = mapLine(hunks, m.line);
    return l === null || at - m.at > RECENT_MS ? [] : [{ ...m, line: l }];
  });
  if (edit) {
    for (const h of hunks) {
      if (h.bEnd > h.bStart) for (let i = h.bStart; i < h.bEnd; i++) marks.push({ line: i + 1, at, by: edit.by });
      else marks.push({ line: Math.max(1, h.bStart), at, by: edit.by, del: true });
    }
  }
  recentStore.set(path, { text: next, marks });
}

function ago(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

/** Scroll at once (a smooth scroll stops halfway when the editor resizes). */
function scrollTo(ed: monaco.editor.IStandaloneCodeEditor, line: number, center: boolean) {
  if (center) ed.revealLineInCenter(line, monaco.editor.ScrollType.Immediate);
  else ed.revealLineNearTop(line, monaco.editor.ScrollType.Immediate);
}

const fence = (lines: string[]) => "```\n" + (lines.length > 14 ? [...lines.slice(0, 14), "…"] : lines).join("\n") + "\n```";

export default function CodeView({ client, nav, file, graph, revision, liveAt, liveAgent, head, onNavigate, onClearSymbol, onClose, side, onFocus, onBack, onForward }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const editor = useRef<monaco.editor.IStandaloneCodeEditor | null>(null);
  const text = useRef<string>("");
  const symDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const liveDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const selDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const condDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const ageDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const markDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const dirtyDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const lastDecor = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  // The file at HEAD (null: not in HEAD), for the uncommitted-change marks.
  const [base, setBase] = useState<{ path: string; text: string | null } | null>(null);
  const [hunks, setHunks] = useState<Hunk[]>([]);
  const [showDiff, setShowDiff] = useState(false);
  // Bumps whenever the editor's text changes (load, live edit, typing).
  const [textRev, setTextRev] = useState(0);
  const typing = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const [lastChange, setLastChange] = useState<{ summary: string; author: string; timestamp: number; lines: number[]; tip: string } | null>(null);
  // Hash of the file as loaded/saved: saves refuse if it changed on disk since.
  const hash = useRef<string>("");
  const path = useRef(nav.path);
  // Path whose text is in the editor right now.
  const shown = useRef<string | null>(null);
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
  // This pane's models get their own URIs (hx://<pane>/<path>), so hovers and
  // definitions know which file they are in.
  const paneId = useRef(`p${Math.random().toString(36).slice(2, 10)}`);
  const graphRef = useRef(graph);
  graphRef.current = graph;
  const fileRef = useRef(file);
  fileRef.current = file;
  const navigateRef = useRef(onNavigate);
  navigateRef.current = onNavigate;
  const focusRef = useRef(onFocus);
  focusRef.current = onFocus;
  const historyRef = useRef({ onBack, onForward });
  historyRef.current = { onBack, onForward };
  const [cursor, setCursor] = useState<{ line: number; user: boolean } | null>(null);
  // The last jump (a symbol's first line at the top, or a line centered), redone on layout changes for a moment.
  const pendingJump = useRef<{ line: number; center: boolean; until: number } | null>(null);
  const goTo = (ed: monaco.editor.IStandaloneCodeEditor, line: number, center: boolean) => {
    pendingJump.current = { line, center, until: Date.now() + 800 };
    scrollTo(ed, line, center);
    requestAnimationFrame(() => scrollTo(ed, line, center));
  };
  useEffect(() => syncCaches(revision), [revision]);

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
    // A jump keeps its place while the layout settles (the banner above
    // appearing resizes the editor and would stop a scroll halfway).
    ed.onDidLayoutChange(() => {
      const r = pendingJump.current;
      if (r && Date.now() < r.until) scrollTo(ed, r.line, r.center);
    });
    ed.onMouseDown((e) => {
      const t = e.target.type;
      if (t === monaco.editor.MouseTargetType.GUTTER_LINE_NUMBERS || t === monaco.editor.MouseTargetType.GUTTER_LINE_DECORATIONS) {
        if (e.target.position) setOriginLine(e.target.position.lineNumber);
      }
    });
    // Ctrl/Cmd+S saves while editing.
    ed.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => saveRef.current());
    // Back and forward through where you have been (also the mouse's side buttons).
    ed.addCommand(monaco.KeyMod.Alt | monaco.KeyCode.LeftArrow, () => historyRef.current.onBack?.());
    ed.addCommand(monaco.KeyMod.Alt | monaco.KeyCode.RightArrow, () => historyRef.current.onForward?.());
    // The function at the cursor: the inspector follows it when you move.
    let moved: ReturnType<typeof setTimeout> | undefined;
    ed.onDidChangeCursorPosition((e) => {
      clearTimeout(moved);
      const user = e.source === "mouse" || e.source === "keyboard";
      moved = setTimeout(() => setCursor({ line: e.position.lineNumber, user }), 120);
    });
    ed.onDidChangeModelContent(() => {
      const v = ed.getModel()?.getValue();
      setDirty(v !== undefined && v !== text.current);
      clearTimeout(typing.current);
      typing.current = setTimeout(() => setTextRev((n) => n + 1), 250);
    });
    ageDecor.current = ed.createDecorationsCollection();
    markDecor.current = ed.createDecorationsCollection();
    dirtyDecor.current = ed.createDecorationsCollection();
    lastDecor.current = ed.createDecorationsCollection();
    symDecor.current = ed.createDecorationsCollection();
    liveDecor.current = ed.createDecorationsCollection();
    selDecor.current = ed.createDecorationsCollection();
    condDecor.current = ed.createDecorationsCollection();
    editor.current = ed;
    return () => {
      clearTimeout(typing.current);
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
        const uri = monaco.Uri.from({ scheme: "hx", authority: paneId.current, path: "/" + nav.path });
        if (old && old.uri.toString() === uri.toString()) {
          editor.current.setModel(null);
          old.dispose();
        }
        editor.current.setModel(monaco.editor.createModel(t, languageFor(nav.path), uri));
        if (!old?.isDisposed()) old?.dispose();
        setCursor(null);
        shown.current = nav.path;
        noteRecent(nav.path, t);
        setLoaded((n) => n + 1);
        setTextRev((n) => n + 1);
      })
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client, nav.path]);

  // Hovers, Ctrl+click / F12, Alt+F12 peek and Shift+F12 references for this file.
  useEffect(() => {
    const m = editor.current?.getModel();
    if (!m) return;
    return attachPane(m, {
      path: nav.path,
      client,
      graph: () => graphRef.current,
      file: () => fileRef.current,
      navigate: (n) => navigateRef.current(n),
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client, loaded]);

  // The inspector follows the selected symbol, then the cursor.
  useEffect(() => {
    focusRef.current?.(nav.symbol ? { path: nav.path, symbol: nav.symbol } : null);
    setCursor(null);
  }, [nav.path, nav.symbol, nav.line]);
  useEffect(() => {
    if (!cursor?.user) return;
    const s = focusAt(fileRef.current, cursor.line);
    if (s) focusRef.current?.({ path: path.current, symbol: s.path });
  }, [cursor]);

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
      noteRecent(nav.path, r.text, { prev: text.current, by: liveAgent });
      text.current = r.text;
      hash.current = r.hash;
      const view = ed.saveViewState();
      model.setValue(r.text);
      if (view) ed.restoreViewState(view);
      setTextRev((n) => n + 1);
    });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [revision]);

  // The file as HEAD has it; again whenever HEAD moves (a commit clears the marks).
  useEffect(() => {
    let cancelled = false;
    client
      .file(nav.path, "@")
      .then((r) => !cancelled && setBase({ path: nav.path, text: r.binary ? null : (r.text ?? null) }))
      .catch(() => !cancelled && setBase({ path: nav.path, text: null }));
    return () => {
      cancelled = true;
    };
  }, [client, nav.path, head]);

  // Uncommitted changes: gutter, ruler and minimap marks against HEAD.
  useEffect(() => {
    const model = editor.current?.getModel();
    if (!model || binary || !base || base.path !== path.current || shown.current !== base.path) {
      dirtyDecor.current?.clear();
      setHunks([]);
      return;
    }
    const old = (base.text ?? "").split("\n");
    const cur = model.getValue().split("\n");
    const hs = base.text === null ? [{ aStart: 0, aEnd: 0, bStart: 0, bEnd: cur.length }] : diffLines(old, cur);
    const decos: monaco.editor.IModelDeltaDecoration[] = [];
    // On the line itself (tint + line number), apart from the symbol-class bars in the gutter.
    const mark = (kind: "add" | "mod", from: number, to: number, tint: boolean, color: string) =>
      decos.push({
        range: new monaco.Range(from, 1, to, 1),
        options: {
          isWholeLine: true,
          className: tint ? `chg-${kind}` : undefined,
          lineNumberClassName: `ln-${kind}`,
          overviewRuler: { color, position: monaco.editor.OverviewRulerLane.Left },
          minimap: { color, position: monaco.editor.MinimapPosition.Gutter },
        },
      });
    for (const h of hs) {
      const was = old.slice(h.aStart, h.aEnd);
      if (h.bEnd === h.bStart) {
        const at = Math.max(1, h.bStart);
        decos.push({
          range: new monaco.Range(at, 1, at, 1),
          options: {
            isWholeLine: true,
            className: `chg-del${h.bStart === 0 ? " top" : ""}`,
            lineNumberClassName: "ln-del",
            hoverMessage: { value: `**${was.length} line(s) removed** since HEAD:\n\n${fence(was)}` },
            overviewRuler: { color: "#f87171", position: monaco.editor.OverviewRulerLane.Left },
            minimap: { color: "#f87171", position: monaco.editor.MinimapPosition.Gutter },
          },
        });
      } else if (h.aEnd === h.aStart) {
        mark("add", h.bStart + 1, h.bEnd, base.text !== null, "#4ade80");
      } else {
        mark("mod", h.bStart + 1, h.bEnd, true, "#60a5fa");
        decos.push({ range: new monaco.Range(h.bStart + 1, 1, h.bStart + 1, 1), options: { hoverMessage: { value: `**HEAD had:**\n\n${fence(was)}` } } });
      }
    }
    dirtyDecor.current?.set(decos);
    setHunks(hs);
  }, [base, textRev, binary]);

  // Recent live edits: tinted lines fading over five minutes, with who and when.
  const tick = Math.floor(now / 5000);
  const recent = recentStore.get(nav.path)?.marks.filter((m) => now - m.at < RECENT_MS) ?? [];
  const newest = recent.reduce<RecentMark | null>((a, m) => (!a || m.at > a.at ? m : a), null);
  useEffect(() => {
    const t = Date.now();
    const marks = recentStore.get(nav.path)?.marks.filter((m) => t - m.at < RECENT_MS) ?? [];
    liveDecor.current?.set(
      marks.map((m) => {
        const age = t - m.at;
        const cls = age < 10_000 ? "live-line" : age < 60_000 ? "recent-1" : "recent-2";
        return {
          range: new monaco.Range(m.line, 1, m.line, 1),
          options: {
            isWholeLine: true,
            className: m.del ? `${cls} recent-del` : cls,
            hoverMessage: { value: `${m.del ? "lines removed below" : "edited"} live ${ago(age)}${m.by ? ` by **${m.by}**` : ""}` },
            overviewRuler: { color: "#fb923c", position: monaco.editor.OverviewRulerLane.Center },
          },
        };
      }),
    );
  }, [nav.path, textRev, tick]);

  // The newest commit that wrote lines of this file, marked in the gutter.
  useEffect(() => {
    let cancelled = false;
    client
      .origin(nav.path)
      .then((o) => {
        if (cancelled) return;
        let id: string | null = null;
        for (const l of o.lines) if (l.change && (!id || o.changes[l.change].timestamp > o.changes[id].timestamp)) id = l.change;
        if (!id) {
          setLastChange(null);
          return;
        }
        const c = o.changes[id];
        const lines = o.lines.filter((l) => l.change === id);
        const tip = `Last change to this file: ${c.summary} · ${authorName(c.author)} · ${new Date(c.timestamp * 1000).toISOString().slice(0, 16).replace("T", " ")}`;
        setLastChange({ summary: c.summary, author: c.author, timestamp: c.timestamp, lines: lines.map((l) => l.line), tip });
      })
      .catch(() => !cancelled && setLastChange(null));
    return () => {
      cancelled = true;
    };
  }, [client, nav.path, head, loaded, revision]);
  // Its lines are marked only while the file has no uncommitted change (and the heat lens is off).
  useEffect(() => {
    if (!lastChange || hunks.length || heatOn) {
      lastDecor.current?.clear();
      return;
    }
    lastDecor.current?.set(
      lastChange.lines.map((l) => ({
        range: new monaco.Range(l, 1, l, 1),
        options: { lineNumberClassName: "ln-last", overviewRuler: { color: "#a78bfa", position: monaco.editor.OverviewRulerLane.Left } },
      })),
    );
  }, [lastChange, hunks.length, heatOn]);

  /** Move to the next (1) or previous (-1) uncommitted change, wrapping around. */
  const jump = (dir: 1 | -1) => {
    const ed = editor.current;
    if (!ed || !hunks.length) return;
    const starts = hunks.map((h) => Math.max(1, h.bStart + 1));
    const cur = ed.getPosition()?.lineNumber ?? 0;
    const to = dir > 0 ? (starts.find((l) => l > cur) ?? starts[0]) : ([...starts].reverse().find((l) => l < cur) ?? starts[starts.length - 1]);
    ed.setPosition({ lineNumber: to, column: 1 });
    ed.revealLineInCenter(to, monaco.editor.ScrollType.Smooth);
  };
  const reveal = (line: number) => {
    const ed = editor.current;
    if (!ed) return;
    ed.setPosition({ lineNumber: line, column: 1 });
    ed.revealLineInCenter(line, monaco.editor.ScrollType.Smooth);
  };
  const added = hunks.reduce((n, h) => n + (h.bEnd - h.bStart), 0);
  const removed = base?.text == null ? 0 : hunks.reduce((n, h) => n + (h.aEnd - h.aStart), 0);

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
      setTextRev((n) => n + 1);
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
      goTo(ed, symbol.start_line, false);
      selDecor.current?.set([
        { range: new monaco.Range(symbol.start_line, 1, symbol.end_line, 1), options: { isWholeLine: true, className: "origin-line" } },
      ]);
    } else {
      selDecor.current?.clear();
      if (nav.line) goTo(ed, nav.line, true);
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
    // The symbol's first line at the top, or a line inside it (a call site, an exit) centered.
    if (symbol) goTo(ed, nav.line && nav.line >= symbol.start_line && nav.line <= symbol.end_line ? nav.line : symbol.start_line, !!nav.line);
  }, [locked, symbol, nav.line, loaded]);

  const crumbs = chainAt(file, cursor?.line ?? nav.line ?? symbol?.start_line ?? 0);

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
        {hunks.length > 0 ? (
          <span className="chg-sum">
            <button className="btn small" onClick={() => setShowDiff(true)} title="Show this file's uncommitted diff against HEAD">
              {base?.text == null ? "new file" : "uncommitted"} <span className="good">+{added}</span> {removed > 0 && <span className="bad">−{removed}</span>}
            </button>
            <button className="btn small" onClick={() => jump(-1)} title="Previous change">▲</button>
            <button className="btn small" onClick={() => jump(1)} title="Next change">▼</button>
          </span>
        ) : (
          lastChange && (
            <span className="last-chg" title={`${lastChange.tip}
Its lines have violet line numbers${heatOn ? " (hidden while the heat lens is on)" : ""}.`}>
              last: {lastChange.summary} · {authorName(lastChange.author)} · {ago(now - lastChange.timestamp * 1000)}
            </span>
          )
        )}
        {newest && (
          <button className="btn small live-chip" onClick={() => reveal(newest.line)} title="Jump to the latest live edit">
            ⚡ {recent.length} line(s) edited live · {ago(now - newest.at)}
            {newest.by ? ` · ${newest.by}` : ""}
          </button>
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
      <div className="crumbs">
        {(onBack || onForward) && (
          <span className="crumb-nav">
            <button className="btn small" disabled={!onBack} onClick={onBack} title="Back (Alt+←)">←</button>
            <button className="btn small" disabled={!onForward} onClick={onForward} title="Forward (Alt+→)">→</button>
          </span>
        )}
        <button className="crumb" onClick={() => onNavigate({ path: nav.path })} title={nav.path}>
          {baseName(nav.path)}
        </button>
        {crumbs.map((s) => (
          <span key={`${s.path}:${s.start_line}`} className="crumb-wrap">
            <span className="crumb-sep">›</span>
            <button className={`crumb cls-${symbolClass(s)}`} onClick={() => onNavigate({ path: nav.path, symbol: s.path })} title={s.signature}>
              {s.name}
            </button>
          </span>
        ))}
        <span className="crumb-help faint">Ctrl+click or F12: definition · Alt+F12: peek · Shift+F12: references · hover a call for its returns</span>
      </div>
      {symbol && file && <Banner client={client} file={file} symbol={symbol} onClose={onClearSymbol} />}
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
      {showDiff && base && (
        <HeadDiff path={nav.path} base={base.text ?? ""} ours={editor.current?.getModel()?.getValue() ?? text.current} onClose={() => setShowDiff(false)} />
      )}
      {liveCopy && <LiveCopy client={client} path={nav.path} editor={liveCopy} ours={editor.current?.getModel()?.getValue() ?? text.current} onClose={() => setLiveCopy(null)} />}
      {originLine !== null && (
        <OriginPanel client={client} path={nav.path} line={originLine} symbols={file?.symbols ?? []} onClose={() => setOriginLine(null)} onNavigate={onNavigate} />
      )}
    </div>
  );
}

/** This file's uncommitted diff against HEAD, inline or side by side. */
function HeadDiff({ path, base, ours, onClose }: { path: string; base: string; ours: string; onClose: () => void }) {
  const box = useRef<HTMLDivElement>(null);
  const [split, setSplit] = useState(false);
  const diff = useRef<monaco.editor.IStandaloneDiffEditor | null>(null);
  useEffect(() => {
    if (!box.current) return;
    const lang = languageFor(path);
    const d = monaco.editor.createDiffEditor(box.current, {
      theme: "hacx",
      readOnly: true,
      originalEditable: false,
      automaticLayout: true,
      renderSideBySide: false,
      fontFamily: "JetBrains Mono, Cascadia Code, Consolas, monospace",
      fontSize: 13,
      minimap: { enabled: false },
      scrollBeyondLastLine: false,
      hideUnchangedRegions: { enabled: true },
    });
    d.setModel({ original: monaco.editor.createModel(base, lang), modified: monaco.editor.createModel(ours, lang) });
    diff.current = d;
    return () => {
      const m = d.getModel();
      d.dispose();
      m?.original.dispose();
      m?.modified.dispose();
      diff.current = null;
    };
  }, [path, base, ours]);
  useEffect(() => diff.current?.updateOptions({ renderSideBySide: split }), [split]);
  useEffect(() => {
    const k = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [onClose]);
  return (
    <div className="live-copy" onClick={onClose}>
      <div className="live-copy-card" onClick={(e) => e.stopPropagation()}>
        <div className="live-copy-head">
          <span>HEAD</span>
          <span className="faint">vs</span>
          <span>working copy</span>
          <span className="faint">{path}</span>
          <button className={`btn small ${split ? "on" : ""}`} style={{ marginLeft: "auto" }} onClick={() => setSplit((v) => !v)}>
            {split ? "Inline" : "Side by side"}
          </button>
          <button className="btn small" onClick={onClose}>Close</button>
        </div>
        <div ref={box} className="live-copy-diff" />
      </div>
    </div>
  );
}
