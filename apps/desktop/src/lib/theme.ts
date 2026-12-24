// The colour theme: which ones there are, the user's choice, and what
// "System" means right now. The colours themselves are in themes.css.

import { useSyncExternalStore } from "react";
import { THEMES } from "./themeList";

export { THEMES };

export type ThemeId = (typeof THEMES)[number]["id"];
export type ThemeChoice = ThemeId | "system";

const KEY = "theme";
const desktopLight = typeof matchMedia === "function" ? matchMedia("(prefers-color-scheme: light)") : null;

/** The stored choice; System when there is none or it cannot be used. */
export function savedTheme(): ThemeChoice {
  try {
    const saved = localStorage.getItem(KEY);
    return THEMES.find((t) => t.id === saved)?.id ?? "system";
  } catch {
    return "system";
  }
}

let choice = savedTheme();
const listeners = new Set<() => void>();

// index.html does the same before the first paint.
const active = (): ThemeId => (choice !== "system" ? choice : desktopLight?.matches ? "light" : "dark");

function apply() {
  document.documentElement.dataset.theme = active();
  listeners.forEach((changed) => changed());
}

export function chooseTheme(next: ThemeChoice) {
  choice = next;
  try {
    localStorage.setItem(KEY, next);
  } catch {
    // The choice then lasts until the app is closed.
  }
  apply();
}

desktopLight?.addEventListener("change", apply);
apply();

const subscribe = (changed: () => void) => {
  listeners.add(changed);
  return () => void listeners.delete(changed);
};
export const useThemeChoice = () => useSyncExternalStore(subscribe, () => choice);
/** The theme on screen, for code that draws with its colours. */
export const useActiveTheme = () => useSyncExternalStore(subscribe, active);
