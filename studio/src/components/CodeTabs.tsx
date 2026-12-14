import type { Nav } from "../App";

export interface CodeTab {
  id: string;
  nav: Nav;
}

const base = (p: string) => p.split("/").pop() ?? p;
const last = (s: string) => s.split(/::|\./).pop() ?? s;

/** A tab's label: the function it shows, else the file. */
const tabLabel = (n: Nav) => (n.symbol ? last(n.symbol) : base(n.path));

/** The open code tabs. Middle-click or × closes one. */
export default function CodeTabs({ tabs, active, onSelect, onClose }: { tabs: CodeTab[]; active: string; onSelect: (id: string) => void; onClose: (id: string) => void }) {
  return (
    <div className="code-tabs" role="tablist">
      {tabs.map((t) => (
        <div
          key={t.id}
          role="tab"
          aria-selected={t.id === active}
          className={`code-tab ${t.id === active ? "on" : ""}`}
          title={`${t.nav.path}${t.nav.symbol ? ` · ${t.nav.symbol}` : ""}${t.nav.pair ? ` | ${t.nav.pair.path}` : ""}\nMiddle-click to close`}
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
    </div>
  );
}
