// Native drag-out for rows (KTD8): a press only becomes a drag once the
// pointer has travelled with the button held. Starting one on the press
// itself would turn every plain click into a drag, which on Linux then stays
// attached to the pointer until the next click.
//
// A drag belongs to its press. Everything up to the request to the backend
// happens inside pointer events of that press, so nothing is left waiting
// when it ends; a request still being worked on is then called off.

import { useCallback, useEffect, useRef } from "react";
import { api } from "./api";

/** Pointer travel, in pixels, before a press on a row becomes a drag. */
const DRAG_THRESHOLD = 5;

/** What to drag, as the user of the hook names it; `null` starts no drag, and "wait" asks again on the next
 * pointer move because the selection is still being looked up. */
export type DragPaths = string[] | null | "wait";

/** Starts the native drag of a press; settles when it started or failed. */
export type OnDrag = (items: string[], press: number) => Promise<void>;

interface Press {
  x: number;
  y: number;
  /** The pointer has travelled, so the release is not a click. */
  moved: boolean;
  paths: () => DragPaths;
  /** Called if the button is released without having moved. */
  onClick?: () => void;
}

let lastPress = 0;
/** Always higher than before, also after the page was reloaded: the backend
 * remembers the highest press that has ended. */
const nextPress = () => (lastPress = Math.max(lastPress + 1, Date.now()));

/** The pointer passes text on its way out of the window. WebKit would mark it,
 * and take the next press on a row for a drag of that text. */
function markText(allowed: boolean) {
  document.documentElement.classList.toggle("dragging-out", !allowed);
  if (!allowed) window.getSelection()?.removeAllRanges();
}

/** `arm` prepares a drag from a pointer-down, `disarm` drops it again. */
export function useFileDrag(onDrag: OnDrag) {
  const pending = useRef<Press | null>(null);
  /** The press whose drag the backend is starting. */
  const starting = useRef<number | null>(null);

  useEffect(() => {
    const onMove = (e: PointerEvent) => {
      // The native drag may have kept the release to itself.
      if ((e.buttons & 1) === 0) markText(true);
      const p = pending.current;
      if (!p) return;
      if ((e.buttons & 1) === 0) {
        end();
        return;
      }
      if (!p.moved && Math.hypot(e.clientX - p.x, e.clientY - p.y) < DRAG_THRESHOLD) return;
      p.moved = true;
      const paths = p.paths();
      if (paths === "wait") return;
      pending.current = null;
      if (paths === null) return;
      // The button is still down, so the native drag session can attach.
      const press = nextPress();
      starting.current = press;
      void onDrag(paths, press).finally(() => {
        if (starting.current === press) starting.current = null;
      });
    };
    const end = () => {
      markText(true);
      pending.current = null;
      if (starting.current === null) return;
      api.cancelDrag(starting.current).catch((e) => console.warn("could not call off a drag", e));
      starting.current = null;
    };
    const onUp = () => {
      const p = pending.current;
      end();
      if (p && !p.moved) p.onClick?.();
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", end);
    window.addEventListener("blur", end);
    // Before the rows see the press, and also for presses outside them.
    window.addEventListener("pointerdown", end, true);
    return () => {
      markText(true);
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", end);
      window.removeEventListener("blur", end);
      window.removeEventListener("pointerdown", end, true);
    };
  }, [onDrag]);

  const arm = useCallback((e: { clientX: number; clientY: number }, paths: () => DragPaths, onClick?: () => void) => {
    markText(false);
    pending.current = { x: e.clientX, y: e.clientY, moved: false, paths, onClick };
  }, []);
  const disarm = useCallback(() => {
    pending.current = null;
  }, []);
  return { arm, disarm };
}
