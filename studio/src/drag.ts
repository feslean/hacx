import { useEffect, useState } from "react";

/** Drag data types: a panel tab, a code tab. */
export const PANEL_MIME = "application/x-hacx-panel";
export const TAB_MIME = "application/x-hacx-tab";

/**
 * Whether something of `mime` is being dragged over this window, from this
 * window or another Studio window.
 */
export function useDragOver(mime: string): boolean {
  const [on, setOn] = useState(false);
  useEffect(() => {
    let depth = 0;
    const has = (e: DragEvent) => !!e.dataTransfer && [...e.dataTransfer.types].includes(mime);
    const enter = (e: DragEvent) => {
      if (!has(e)) return;
      depth++;
      setOn(true);
    };
    const leave = (e: DragEvent) => {
      if (!has(e)) return;
      depth = Math.max(0, depth - 1);
      if (!depth) setOn(false);
    };
    const end = () => {
      depth = 0;
      setOn(false);
    };
    window.addEventListener("dragenter", enter);
    window.addEventListener("dragleave", leave);
    window.addEventListener("drop", end);
    window.addEventListener("dragend", end);
    return () => {
      window.removeEventListener("dragenter", enter);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("drop", end);
      window.removeEventListener("dragend", end);
    };
  }, [mime]);
  return on;
}
