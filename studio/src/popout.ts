// Extra Studio windows, to spread Studio over any number of monitors.
//
// Each extra window is the same page opened at `?win=<id>&port=…&token=…`:
// it talks to hxd itself and to the other windows over a BroadcastChannel.
// The main window owns the layout (which panel is in which window) and
// sends it with the place shown; the others ask it for changes. Each window
// remembers where it was on screen, so Studio reopens across the same
// monitors.

import type { Nav, NavHow } from "./App";
import type { Target } from "./codeintel";
import { inTauri, type Session } from "./connect";
import { PANELS, type Layout, type Op, type Win } from "./layout";
import type { View } from "./components/TopBar";

export type Side = "caller" | "callee" | "beside";

export type PopMsg =
  /** A window just opened: send the state. */
  | { t: "hello"; win: string }
  /** Main → all: the layout, the editor in use (`editor`: "main" or a window id) and what it shows. */
  | { t: "state"; layout: Layout; editor: string; nav: Nav | null; focus: Target | null; view: View }
  /** Any → main: change the layout. */
  | { t: "op"; op: Op }
  /** Any → main: show a place in the editor in use (beside its file with `side`). */
  | { t: "navigate"; nav: Nav; how?: NavHow; side?: Side }
  /** Main → an editor window: show this place in your editor. */
  | { t: "open"; win: string; nav: Nav; how?: NavHow; side?: Side }
  /** An editor window → main: I am the editor in use; this is what I show. */
  | { t: "editor"; win: string; nav: Nav | null; focus: Target | null }
  /** A window took code tab `id` from window `win` (dragged onto its tabs). */
  | { t: "tab-taken"; win: string; id: string }
  /** Main → all: still there? Each window answers `alive`; one silent for a while is gone (crashed, or closed unseen). */
  | { t: "ping" }
  | { t: "alive"; win: string }
  /** Main → all: the main window is closing; close too (but stay in the layout). */
  | { t: "bye" };

export const channel = (root: string) => new BroadcastChannel(`hacx-studio:${root}`);

/** The id of this window, when it is an extra window. */
export function windowId(): string | null {
  const w = new URLSearchParams(window.location.search).get("win");
  return w && /^[a-z0-9]+$/i.test(w) ? w : null;
}

interface Place {
  x: number;
  y: number;
  w: number;
  h: number;
}
const placeKey = (id: string) => `hacx.win.${id}`;

export function savedPlace(id: string): Place | null {
  try {
    const v = JSON.parse(localStorage.getItem(placeKey(id)) ?? "") as Place;
    return [v.x, v.y, v.w, v.h].every((n) => typeof n === "number" && Number.isFinite(n)) && v.w >= 200 && v.h >= 150 ? v : null;
  } catch {
    return null;
  }
}
export const savePlace = (id: string, place: Place) => localStorage.setItem(placeKey(id), JSON.stringify(place));
export const forgetPlace = (id: string) => localStorage.removeItem(placeKey(id));

/** An editor window's code tabs, stored before it opens (a torn-off tab) and by the window itself. */
export const tabsKey = (id: string) => `hacx.wintabs.${id}`;

const label = (id: string) => `win-${id}`;

function title(w: Win): string {
  const names = w.panels.map((p) => PANELS[p].title);
  return `${w.editor ? ["Code", ...names].join(" · ") : names.join(" · ") || "Panels"} · hacx Studio`;
}

/**
 * Open a window on screen: where it last was, or at x, y (where a tab was
 * dropped). False when it could not open (a popup blocker).
 */
export async function openWindow(session: Session, w: Win, x?: number, y?: number): Promise<boolean> {
  const q = new URLSearchParams({ win: w.id, port: String(session.port), token: session.token, root: session.root });
  const [dw, dh] = w.editor ? [1100, 820] : (PANELS[w.panels[0]]?.size ?? [400, 760]);
  const saved = savedPlace(w.id);
  // Dropped at x, y: the window's top-left a little up-left of the pointer.
  const place = saved ?? { x: x !== undefined ? x - 60 : 140, y: y !== undefined ? y - 16 : 120, w: dw, h: dh };
  if (inTauri()) {
    const { WebviewWindow } = await import("@tauri-apps/api/webviewWindow");
    const open = await WebviewWindow.getByLabel(label(w.id));
    if (open) {
      await open.setFocus().catch(() => {});
      return true;
    }
    return new Promise((resolve) => {
      const win = new WebviewWindow(label(w.id), { url: `index.html?${q}`, title: title(w), x: place.x, y: place.y, width: place.w, height: place.h, minWidth: 260, minHeight: 200, focus: true, dragDropEnabled: false });
      win.once("tauri://created", () => resolve(true));
      win.once("tauri://error", () => resolve(false));
    });
  }
  const win = window.open(`${window.location.pathname}?${q}`, label(w.id), `popup,left=${place.x},top=${place.y},width=${place.w},height=${place.h}`);
  return !!win;
}

/** In an extra window: keep its place up to date, and report when the user closes it. */
export async function watchWindow(id: string, onUserClose: () => void): Promise<() => void> {
  if (inTauri()) {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    const win = getCurrentWindow();
    const remember = async () => {
      const [pos, size, scale] = await Promise.all([win.outerPosition(), win.innerSize(), win.scaleFactor()]);
      savePlace(id, { x: pos.x / scale, y: pos.y / scale, w: size.width / scale, h: size.height / scale });
    };
    const offs = await Promise.all([win.onMoved(remember), win.onResized(remember), win.onCloseRequested(onUserClose)]);
    return () => offs.forEach((f) => f());
  }
  const unload = () => {
    // (Closing a browser window: say so, as its close button gives no other event.)
    savePlace(id, { x: window.screenX, y: window.screenY, w: window.outerWidth, h: window.outerHeight });
    onUserClose();
  };
  let done = false;
  const once = () => {
    if (!done) unload();
    done = true;
  };
  window.addEventListener("beforeunload", once);
  window.addEventListener("pagehide", once);
  return () => {
    window.removeEventListener("beforeunload", once);
    window.removeEventListener("pagehide", once);
  };
}

export async function setWindowTitle(w: Win) {
  document.title = title(w);
  if (inTauri()) {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow()
      .setTitle(title(w))
      .catch(() => {});
  }
}

/** Close this window. */
export async function closeSelf() {
  if (inTauri()) {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().destroy();
  } else window.close();
}

/** Whether a drag ended outside this window (so: tear the tab off into a new window there). */
export function endedOutside(e: { screenX: number; screenY: number; dataTransfer: DataTransfer | null }): boolean {
  if (e.dataTransfer?.dropEffect !== "none") return false;
  const { screenX: x, screenY: y } = e;
  if (x === 0 && y === 0) return false; // some engines report 0,0 for a cancelled drag
  const left = window.screenX;
  const top = window.screenY;
  return x < left || y < top || x > left + window.outerWidth || y > top + window.outerHeight;
}
