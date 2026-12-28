import { useEffect, useRef } from "react";

const TYPING = "textarea, select, [contenteditable=true], input:not([type=checkbox], [type=radio], [type=range], [type=button])";
/** What the space key presses when the keyboard has moved there. */
const PRESSED = "button, summary, a[href], [role=button], input[type=checkbox], input[type=radio]";

/** Calls `onSpace` for the space key anywhere in the window, except where it
 * types, and on a control that was reached with the Tab key. A click leaves the
 * focus on a control too, and the key is not meant for it then. */
export function useSpaceKey(onSpace: () => void) {
  const latest = useRef(onSpace);
  latest.current = onSpace;
  useEffect(() => {
    let tabbed = false;
    const pointer = () => (tabbed = false);
    const key = (e: KeyboardEvent) => {
      if (e.key === "Tab") tabbed = true;
      if (e.key !== " " || e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || e.isComposing) return;
      const at = e.target instanceof Element ? e.target : null;
      if (at?.closest(TYPING) || (tabbed && at?.closest(PRESSED))) return;
      // Or it would scroll, or press what was clicked last.
      e.preventDefault();
      if (!e.repeat) latest.current();
    };
    window.addEventListener("pointerdown", pointer, true);
    window.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("pointerdown", pointer, true);
      window.removeEventListener("keydown", key);
    };
  }, []);
}
