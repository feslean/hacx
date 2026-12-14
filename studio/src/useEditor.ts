import { useCallback, useEffect, useRef, useState } from "react";
import type { Nav, NavHow } from "./App";
import type { Target } from "./codeintel";
import type { CodeTab } from "./components/CodeTabs";

const newTabId = () => `t${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

function loadTabs(key: string): { tabs: CodeTab[]; active: string } {
  try {
    const t = JSON.parse(localStorage.getItem(key) ?? "") as { tabs: CodeTab[]; active: string };
    const tabs = Array.isArray(t.tabs) ? t.tabs.filter((x) => x && typeof x.id === "string" && x.nav?.path) : [];
    return { tabs, active: tabs.some((x) => x.id === t.active) ? t.active : (tabs[0]?.id ?? "") };
  } catch {
    return { tabs: [], active: "" };
  }
}

/**
 * An editor's state: its code tabs (saved under `storeKey`), the place each
 * shows, where you have been (back/forward), and the function in focus.
 */
export function useEditor(storeKey: string) {
  const [tabs, setTabs] = useState<CodeTab[]>(() => loadTabs(storeKey).tabs);
  const [active, setActive] = useState<string>(() => loadTabs(storeKey).active);
  useEffect(() => localStorage.setItem(storeKey, JSON.stringify({ tabs, active })), [tabs, active, storeKey]);
  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;
  const activeRef = useRef(active);
  activeRef.current = active;
  const nav = tabs.find((t) => t.id === active)?.nav ?? null;
  const navRef = useRef<Nav | null>(nav);
  navRef.current = nav;
  const [focus, setFocus] = useState<Target | null>(null);

  const put = (ts: CodeTab[], act: string) => {
    tabsRef.current = ts;
    activeRef.current = act;
    setTabs(ts);
    setActive(act);
  };
  /** Show `n` in tab `id` (the active tab by default; a new one if there is none). */
  const setNav = useCallback((n: Nav, id = activeRef.current) => {
    if (id && tabsRef.current.some((t) => t.id === id)) {
      put(
        tabsRef.current.map((t) => (t.id === id ? { ...t, nav: n } : t)),
        id,
      );
      return;
    }
    const t = { id: newTabId(), nav: n };
    put([...tabsRef.current, t], t.id);
  }, []);
  /** Add a tab at `index` (default: right of the active one) and switch to it. */
  const addTab = useCallback((n: Nav, index?: number) => {
    const t = { id: newTabId(), nav: n };
    const ts = [...tabsRef.current];
    const i = index ?? ts.findIndex((x) => x.id === activeRef.current) + 1;
    ts.splice(i <= 0 && index === undefined ? ts.length : i, 0, t);
    put(ts, t.id);
    return t.id;
  }, []);
  const closeTab = useCallback((id: string) => {
    const ts = tabsRef.current;
    const i = ts.findIndex((t) => t.id === id);
    if (i < 0) return;
    const rest = ts.filter((t) => t.id !== id);
    put(rest, activeRef.current === id ? (rest[Math.min(i, rest.length - 1)]?.id ?? "") : activeRef.current);
  }, []);
  const moveTab = useCallback((id: string, index: number) => {
    const ts = [...tabsRef.current];
    const i = ts.findIndex((t) => t.id === id);
    if (i < 0) return;
    const [t] = ts.splice(i, 1);
    ts.splice(index > i ? index - 1 : index, 0, t);
    put(ts, id);
  }, []);
  const select = useCallback((id: string) => put(tabsRef.current, id), []);

  // Where you have been, for back/forward (Alt+←/→, mouse side buttons): a tab and its place.
  const [past, setPast] = useState<{ tab: string; nav: Nav }[]>([]);
  const [future, setFuture] = useState<{ tab: string; nav: Nav }[]>([]);
  /** Show `n`: in the current tab, or a new one. `quiet`: not a step of history. */
  const navigate = useCallback(
    (n: Nav, how?: NavHow & { quiet?: boolean }) => {
      const cur = navRef.current;
      if (cur && !how?.quiet && (how?.newTab || cur.path !== n.path || cur.symbol !== n.symbol || cur.line !== n.line)) {
        setPast((p) => [...p.slice(-99), { tab: activeRef.current, nav: cur }]);
        setFuture([]);
      }
      if (how?.newTab) addTab(n);
      else setNav(n);
    },
    [addTab, setNav],
  );
  const restore = (to: { tab: string; nav: Nav }) => (tabsRef.current.some((t) => t.id === to.tab) ? setNav(to.nav, to.tab) : setNav(to.nav));
  const here = () => (navRef.current ? [{ tab: activeRef.current, nav: navRef.current }] : []);
  const back = past.length
    ? () => {
        const to = past[past.length - 1];
        setPast((p) => p.slice(0, -1));
        setFuture((f) => [...here(), ...f]);
        restore(to);
      }
    : undefined;
  const forward = future.length
    ? () => {
        const to = future[0];
        setFuture((f) => f.slice(1));
        setPast((p) => [...p, ...here()]);
        restore(to);
      }
    : undefined;
  const historyRef = useRef({ back, forward });
  historyRef.current = { back, forward };
  useEffect(() => {
    // Mouse side buttons (3: back, 4: forward).
    const up = (e: MouseEvent) => {
      if (e.button === 3) historyRef.current.back?.();
      else if (e.button === 4) historyRef.current.forward?.();
    };
    window.addEventListener("mouseup", up);
    return () => window.removeEventListener("mouseup", up);
  }, []);
  /** Open `n` beside the current file (replacing the second pane). */
  const openSide = useCallback(
    (n: Nav, role: "caller" | "callee" | "beside" = "beside") => {
      const cur = navRef.current;
      if (!cur) return navigate(n);
      navigate({ path: cur.path, symbol: cur.symbol, line: cur.line, pair: { ...n, role } });
    },
    [navigate],
  );
  return { tabs, active, nav, focus, setFocus, setNav, addTab, closeTab, moveTab, select, navigate, openSide, back, forward };
}
export type EditorState = ReturnType<typeof useEditor>;
