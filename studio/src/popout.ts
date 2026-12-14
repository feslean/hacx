// Panels in their own windows, to put on another monitor.
//
// A popped-out panel is a second Studio window opened at
// `?panel=<id>&port=…&token=…&root=…`: it talks to the same hxd itself and
// follows the main window over a BroadcastChannel (the place shown, the
// function in focus); clicks in it ask the main window to navigate. Each
// window remembers where it was, so it reopens on the same monitor.

import type { Nav, NavHow } from "./App";
import type { Target } from "./codeintel";
import { inTauri, type Session } from "./connect";
import { PANELS, type PanelId } from "./layout";
import type { View } from "./components/TopBar";

export type PopMsg =
  /** Popout → main: just opened, send the state. */
  | { t: "hello"; panel: PanelId }
  /** Main → popouts: what is shown now. */
  | { t: "state"; nav: Nav | null; focus: Target | null; view: View }
  | { t: "navigate"; nav: Nav; how?: NavHow }
  | { t: "side"; nav: Nav; role?: "caller" | "callee" }
  /** Popout → main: the window was closed; dock the panel again. */
  | { t: "closed"; panel: PanelId }
  /** Main → popouts: the main window is going away (or docked `panel` back): close. */
  | { t: "bye"; panel?: PanelId };

export const channel = (root: string) => new BroadcastChannel(`hacx-studio:${root}`);

/** The panel this window shows, when it is a popout. */
export function popoutPanel(): PanelId | null {
  const p = new URLSearchParams(window.location.search).get("panel");
  return p && p in PANELS ? (p as PanelId) : null;
}

interface Place {
  x: number;
  y: number;
  w: number;
  h: number;
}
const placeKey = (p: PanelId) => `hacx.popout.${p}`;

export function savedPlace(p: PanelId): Place | null {
  try {
    const v = JSON.parse(localStorage.getItem(placeKey(p)) ?? "") as Place;
    return [v.x, v.y, v.w, v.h].every((n) => typeof n === "number" && Number.isFinite(n)) && v.w >= 200 && v.h >= 150 ? v : null;
  } catch {
    return null;
  }
}
export const savePlace = (p: PanelId, place: Place) => localStorage.setItem(placeKey(p), JSON.stringify(place));

const label = (p: PanelId) => `panel-${p}`;

/** Open (or focus) the window for a panel, where it last was. False when it could not open (a popup blocker). */
export async function openPopout(session: Session, panel: PanelId): Promise<boolean> {
  const q = new URLSearchParams({ panel, port: String(session.port), token: session.token, root: session.root });
  const place = savedPlace(panel) ?? { x: 120, y: 120, w: 380, h: 760 };
  const title = `${PANELS[panel].title} · hacx Studio`;
  if (inTauri()) {
    const { WebviewWindow } = await import("@tauri-apps/api/webviewWindow");
    const open = await WebviewWindow.getByLabel(label(panel));
    if (open) {
      await open.setFocus().catch(() => {});
      return true;
    }
    return new Promise((resolve) => {
      const w = new WebviewWindow(label(panel), { url: `index.html?${q}`, title, x: place.x, y: place.y, width: place.w, height: place.h, minWidth: 240, minHeight: 200, focus: true });
      w.once("tauri://created", () => resolve(true));
      w.once("tauri://error", () => resolve(false));
    });
  }
  const w = window.open(`${window.location.pathname}?${q}`, label(panel), `popup,left=${place.x},top=${place.y},width=${place.w},height=${place.h}`);
  return !!w;
}

/** In a popout: keep the window's place up to date, and say so when it closes (unless the main window closed it). */
export async function watchPopout(panel: PanelId, send: (m: PopMsg) => void, leaving: () => boolean): Promise<() => void> {
  const closed = () => {
    if (!leaving()) send({ t: "closed", panel });
  };
  if (inTauri()) {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    const win = getCurrentWindow();
    const remember = async () => {
      const [pos, size, scale] = await Promise.all([win.outerPosition(), win.innerSize(), win.scaleFactor()]);
      savePlace(panel, { x: pos.x / scale, y: pos.y / scale, w: size.width / scale, h: size.height / scale });
    };
    const offs = await Promise.all([win.onMoved(remember), win.onResized(remember), win.onCloseRequested(closed)]);
    return () => offs.forEach((f) => f());
  }
  const unload = () => {
    savePlace(panel, { x: window.screenX, y: window.screenY, w: window.outerWidth, h: window.outerHeight });
    closed();
  };
  window.addEventListener("beforeunload", unload);
  return () => window.removeEventListener("beforeunload", unload);
}

/** Close this popout window. */
export async function closeSelf() {
  if (inTauri()) {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().destroy();
  } else window.close();
}
