import { useState } from "react";
import { DEFS, SECTIONS, settings, useSettings, type Def, type Section } from "../settings";

/** Every setting, drawn from the list in settings.ts; changes apply live. */
export default function SettingsPanel({ onClose }: { onClose: () => void }) {
  const v = useSettings();
  const [q, setQ] = useState("");
  const [open, setOpen] = useState<Set<Section>>(() => new Set<Section>(["Transparency"]));
  const [io, setIo] = useState<string | null>(null);
  const [ioErr, setIoErr] = useState<string | null>(null);
  const needle = q.trim().toLowerCase();
  const match = (d: Def) => !needle || `${d.label} ${d.section} ${d.hint ?? ""}`.toLowerCase().includes(needle);
  const toggle = (s: Section) =>
    setOpen((o) => {
      const n = new Set(o);
      if (n.has(s)) n.delete(s);
      else n.add(s);
      return n;
    });

  const control = (d: Def) => {
    const x = v[d.key];
    switch (d.type) {
      case "color":
        return (
          <span className="set-color">
            <input type="color" value={String(x)} onChange={(e) => settings.set(d.key, e.target.value)} />
            <code>{String(x)}</code>
          </span>
        );
      case "number":
        return (
          <span className="set-num">
            <input type="range" min={d.min} max={d.max} step={d.step} value={Number(x)} onChange={(e) => settings.set(d.key, Number(e.target.value))} />
            <input
              type="number"
              min={d.min}
              max={d.max}
              step={d.step}
              value={Number(x)}
              onChange={(e) => e.target.value !== "" && settings.set(d.key, Math.min(d.max, Math.max(d.min, Number(e.target.value))))}
            />
            {d.unit && <em>{d.unit}</em>}
          </span>
        );
      case "bool":
        return (
          <label className="set-switch">
            <input type="checkbox" checked={x === true} onChange={(e) => settings.set(d.key, e.target.checked)} />
            <span />
          </label>
        );
      case "select":
        return (
          <select value={String(x)} onChange={(e) => settings.set(d.key, e.target.value)}>
            {d.options.map(([k, l]) => (
              <option key={k} value={k}>
                {l}
              </option>
            ))}
          </select>
        );
      case "text":
        return <input className="set-text" type="text" value={String(x)} onChange={(e) => settings.set(d.key, e.target.value)} spellCheck={false} />;
    }
  };

  return (
    <div className="settings" role="dialog" aria-label="Settings">
      <div className="set-head">
        <b>Settings</b>
        <input className="set-search" placeholder="Find a setting…" value={q} onChange={(e) => setQ(e.target.value)} autoFocus />
        <button className="small" onClick={onClose} title="Close (Esc)">
          ×
        </button>
      </div>
      <div className="set-body">
        {SECTIONS.map((s) => {
          const defs = DEFS.filter((d) => d.section === s && match(d));
          if (!defs.length) return null;
          const shown = needle !== "" || open.has(s);
          const changed = DEFS.filter((d) => d.section === s && !settings.isDefault(d.key)).length;
          return (
            <section key={s} className="set-sec">
              <header onClick={() => toggle(s)}>
                <span>{shown ? "▾" : "▸"}</span>
                <b>{s}</b>
                {changed > 0 && <em>{changed} changed</em>}
                {changed > 0 && (
                  <button
                    className="small"
                    onClick={(e) => {
                      e.stopPropagation();
                      settings.reset(s);
                    }}
                  >
                    reset
                  </button>
                )}
              </header>
              {shown &&
                defs.map((d) => (
                  <div key={d.key} className={`set-row${settings.isDefault(d.key) ? "" : " changed"}`} title={d.hint}>
                    <span className="set-label">
                      {d.label}
                      {d.hint && <i>{d.hint}</i>}
                    </span>
                    {control(d)}
                    <button className="set-undo" disabled={settings.isDefault(d.key)} onClick={() => settings.set(d.key, d.def)} title="back to the default">
                      ↺
                    </button>
                  </div>
                ))}
            </section>
          );
        })}
      </div>
      <div className="set-foot">
        <button onClick={() => settings.reset()}>Reset everything</button>
        <button
          onClick={() => {
            setIoErr(null);
            setIo(io === null ? settings.export() : null);
          }}
        >
          {io === null ? "Export / import" : "Hide JSON"}
        </button>
      </div>
      {io !== null && (
        <div className="set-io">
          <textarea value={io} onChange={(e) => setIo(e.target.value)} spellCheck={false} />
          <div>
            <button onClick={() => navigator.clipboard?.writeText(io)}>Copy</button>
            <button
              onClick={() => {
                try {
                  settings.import(io || "{}");
                  setIoErr(null);
                } catch (e) {
                  setIoErr(String(e));
                }
              }}
            >
              Apply this JSON
            </button>
            {ioErr && <span className="set-err">{ioErr}</span>}
          </div>
        </div>
      )}
    </div>
  );
}
