import { useEffect, useRef, useState } from "react";
import { monaco, languageFor } from "../monaco";
import type { Client } from "../api";
import { agentColor } from "../coord";
import { editorLabel, editorTitle, type Editor } from "../org";

/** The "AI" mark shown before agent badges. */
export function AiMark({ size = 12 }: { size?: number }) {
  return (
    <svg className="ai-mark" width={size} height={size} viewBox="0 0 24 24" aria-label="AI agent" role="img">
      <path d="M12 2.5l2.1 6.2 6.4 2.3-6.4 2.3L12 19.5l-2.1-6.2-6.4-2.3 6.4-2.3z" fill="currentColor" />
      <path d="M19 15.5l.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8z" fill="currentColor" opacity=".75" />
    </svg>
  );
}

export function editorColor(e: Editor): string {
  return agentColor(e.agent ? `${e.user}:${e.agent}` : e.user);
}

/** `(AI) [user]:agent-id` for agents, `[user]` for people. */
export function EditorBadge({ e, compact = false, onClick }: { e: Editor; compact?: boolean; onClick?: () => void }) {
  return (
    <span
      className={`ed-badge ${e.active ? "active" : "idle"} ${compact ? "compact" : ""} ${onClick ? "clickable" : ""}`}
      style={{ "--ed": editorColor(e) } as React.CSSProperties}
      title={editorTitle(e)}
      onClick={
        onClick &&
        ((ev) => {
          ev.stopPropagation();
          onClick();
        })
      }
    >
      {e.agent && <AiMark />}
      <span className="ed-label">{compact && e.agent ? e.agent : editorLabel(e)}</span>
    </span>
  );
}

/** Read-only diff of our text against another session's live copy. */
export function LiveCopy({ client, path, editor, ours, onClose }: { client: Client; path: string; editor: Editor; ours: string; onClose: () => void }) {
  const box = useRef<HTMLDivElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [theirs, setTheirs] = useState<string | null>(null);

  // Follow their edits while open.
  useEffect(() => {
    let cancelled = false;
    const load = () =>
      client
        .orgFile(editor.session ?? "", path)
        .then((r) => {
          if (cancelled) return;
          if (r.text === null) setError("Their copy is too large or not text.");
          else setTheirs(r.text);
        })
        .catch((e) => !cancelled && setError(String(e)));
    load();
    const t = setInterval(load, 2000);
    return () => {
      cancelled = true;
      clearInterval(t);
    };
  }, [client, editor.session, path]);

  const diff = useRef<monaco.editor.IStandaloneDiffEditor | null>(null);
  useEffect(() => {
    if (!box.current) return;
    const d = monaco.editor.createDiffEditor(box.current, {
      theme: "hacx",
      readOnly: true,
      originalEditable: false,
      automaticLayout: true,
      renderSideBySide: true,
      fontFamily: "JetBrains Mono, Cascadia Code, Consolas, monospace",
      fontSize: 13,
      minimap: { enabled: false },
      scrollBeyondLastLine: false,
    });
    diff.current = d;
    return () => {
      const m = d.getModel();
      d.dispose();
      m?.original.dispose();
      m?.modified.dispose();
      diff.current = null;
    };
  }, []);

  useEffect(() => {
    const d = diff.current;
    if (!d || theirs === null) return;
    const m = d.getModel();
    if (m) {
      if (m.original.getValue() !== ours) m.original.setValue(ours);
      if (m.modified.getValue() !== theirs) m.modified.setValue(theirs);
      return;
    }
    const lang = languageFor(path);
    d.setModel({ original: monaco.editor.createModel(ours, lang), modified: monaco.editor.createModel(theirs, lang) });
  }, [ours, theirs, path]);

  return (
    <div className="live-copy" onClick={onClose}>
      <div className="live-copy-card" onClick={(e) => e.stopPropagation()}>
        <div className="live-copy-head">
          <span>Yours</span>
          <span className="faint">vs</span>
          <EditorBadge e={editor} />
          <span className="faint">{editor.machine && `on ${editor.machine}`} · live, read-only</span>
          <button className="btn small" style={{ marginLeft: "auto" }} onClick={onClose}>Close</button>
        </div>
        {error && <div className="error" style={{ padding: 10 }}>{error}</div>}
        <div ref={box} className="live-copy-diff" />
      </div>
    </div>
  );
}
