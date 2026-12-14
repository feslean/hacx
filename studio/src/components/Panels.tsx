import type { ReactNode } from "react";
import type { Client, FileReport, Graph, MergeInfo, Status } from "../api";
import type { Nav, NavHow } from "../App";
import type { Target } from "../codeintel";
import type { PanelId } from "../layout";
import type { Side } from "../popout";
import CommitBox from "./CommitBox";
import FileList from "./FileList";
import HistoryView from "./HistoryView";
import Inspector from "./Inspector";
import MapView from "./MapView";
import OrgView from "./OrgView";
import SymbolPanel from "./SymbolPanel";

/** What a panel needs, in whichever window it is. */
export interface PanelCtx {
  client: Client;
  root: string;
  graph: Graph | null;
  status: Status | null;
  statusByPath: Map<string, FileReport>;
  merge: MergeInfo | null;
  /** Git history still importing: no commit box yet. */
  importing: boolean;
  refresh: () => void;
  liveEdits: Map<string, number>;
  revision: number;
  tagsRev: number;
  head: string;
  /** What the editor in use shows, and its function in focus. */
  nav: Nav | null;
  focus: Target | null;
  /** Show a place in the editor in use (a new tab with `newTab`). */
  go: (n: Nav, how?: NavHow) => void;
  /** Show a place beside the editor's file. */
  side: (n: Nav, role?: Side) => void;
  /** A plain click on a file in Files (default: open it). */
  pickFile?: (path: string) => void;
}

export function renderPanel(p: PanelId, c: PanelCtx): ReactNode {
  switch (p) {
    case "files":
      return (
        <>
          {!c.importing && <CommitBox client={c.client} status={c.status} merge={c.merge} onChanged={c.refresh} onOpen={(path) => c.go({ path })} />}
          <FileList
            graph={c.graph}
            statusByPath={c.statusByPath}
            selected={c.nav?.path ?? null}
            liveEdits={c.liveEdits}
            onSelect={(path, newTab) => (!newTab && c.pickFile ? c.pickFile(path) : c.go({ path }, { newTab }))}
          />
        </>
      );
    case "inspector":
      return <Inspector client={c.client} graph={c.graph} focus={c.focus} revision={c.revision} onNavigate={c.go} onSide={c.side} />;
    case "symbols": {
      const nav = c.nav;
      return (
        <SymbolPanel
          file={c.graph?.files.find((f) => f.path === nav?.path) ?? null}
          report={nav ? c.statusByPath.get(nav.path) : undefined}
          selected={c.focus && c.focus.path === nav?.path ? c.focus.symbol : nav?.symbol}
          onSelect={(sym, newTab) => nav && c.go({ path: nav.path, symbol: sym }, { newTab })}
        />
      );
    }
    case "map":
      return c.graph ? (
        <div className="panel-view">
          <MapView
            client={c.client}
            revision={c.revision}
            repo={c.root.split(/[\\/]/).filter(Boolean).pop()}
            graph={c.graph}
            statusByPath={c.statusByPath}
            selected={c.nav?.path ?? null}
            liveEdits={c.liveEdits}
            onSelect={() => {}}
            onOpen={(path) => c.go({ path })}
            onNav={(n) => c.go(n)}
          />
        </div>
      ) : (
        <div className="empty">Building the code map…</div>
      );
    case "history":
      return (
        <div className="panel-view">
          <HistoryView client={c.client} revision={c.head} tagsRev={c.tagsRev} onOpen={(path) => c.go({ path })} />
        </div>
      );
    case "org":
      return (
        <div className="panel-view">
          <OrgView onOpen={(path) => c.go({ path })} />
        </div>
      );
  }
}
