import { useEffect, useRef } from "react";

/** What a panel behind a button needs: it takes the focus when it opens, and
 * closes on Escape and when the pointer or the focus goes elsewhere. */
export function usePopover(open: boolean, setOpen: (open: boolean) => void) {
  /** Holds the button and the panel. */
  const menu = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const popover = useRef<HTMLDivElement>(null);
  const latest = useRef(setOpen);
  latest.current = setOpen;

  useEffect(() => {
    if (!open) return;
    popover.current?.focus();
    const close = () => latest.current(false);
    const outside = (e: Event) => {
      if (!menu.current?.contains(e.target as Node)) close();
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      close();
      button.current?.focus();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);

  return { menu, button, popover };
}
