// Native drag-out for rows (KTD8): a press only becomes a drag once the
// pointer has travelled with the button held. Starting one on the press
// itself would turn every plain click into a drag, which on Linux then stays
// attached to the pointer until the next click.

import { useCallback, useEffect, useRef } from "react";

/** Pointer travel, in pixels, before a press on a row becomes a drag. */
const DRAG_THRESHOLD = 5;

/** Files to drag, once they are known; `null` starts no drag. */
export type DragPaths = string[] | null | Promise<string[] | null>;

interface Press {
  x: number;
  y: number;
  /** Called once if the press becomes a drag. */
  paths: () => DragPaths;
  /** Called if the button is released first. */
  onClick?: () => void;
}

/** Returns a function that arms a drag from a pointer-down. */
export function useFileDrag(onDrag: (paths: DragPaths) => void) {
  const pending = useRef<Press | null>(null);

  useEffect(() => {
    const onMove = (e: PointerEvent) => {
      const p = pending.current;
      if (!p) return;
      if ((e.buttons & 1) === 0) {
        pending.current = null;
        return;
      }
      if (Math.hypot(e.clientX - p.x, e.clientY - p.y) < DRAG_THRESHOLD) return;
      pending.current = null;
      // The button is still down, so the native drag session can attach.
      onDrag(p.paths());
    };
    const onUp = () => {
      const p = pending.current;
      pending.current = null;
      p?.onClick?.();
    };
    const cancel = () => {
      pending.current = null;
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", cancel);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", cancel);
    };
  }, [onDrag]);

  return useCallback((e: { clientX: number; clientY: number }, paths: () => DragPaths, onClick?: () => void) => {
    pending.current = { x: e.clientX, y: e.clientY, paths, onClick };
  }, []);
}
