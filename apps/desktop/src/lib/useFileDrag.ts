// Native drag-out for rows (KTD8): a press only becomes a drag once the
// pointer has travelled with the button held. Starting one on the press
// itself would turn every plain click into a drag, which on Linux then stays
// attached to the pointer until the next click.

import { useCallback, useEffect, useRef } from "react";
import { api } from "./api";

/** Pointer travel, in pixels, before a press on a row becomes a drag. */
const DRAG_THRESHOLD = 5;

const startNativeDrag = (paths: string[]) => {
  api.startDrag(paths).catch((err) => console.warn("drag failed", err));
};

/** Returns a function that arms a drag of `paths` from a pointer-down. */
export function useFileDrag(onDrag: (paths: string[]) => void = startNativeDrag) {
  const pending = useRef<{ x: number; y: number; paths: string[] } | null>(null);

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
      onDrag(p.paths);
    };
    const cancel = () => {
      pending.current = null;
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", cancel);
    window.addEventListener("pointercancel", cancel);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", cancel);
      window.removeEventListener("pointercancel", cancel);
    };
  }, [onDrag]);

  return useCallback((e: { clientX: number; clientY: number }, paths: string[]) => {
    pending.current = { x: e.clientX, y: e.clientY, paths };
  }, []);
}
