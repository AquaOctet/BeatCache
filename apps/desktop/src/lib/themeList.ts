// The themes the menu offers. Alone in this file because vite.config.ts needs
// it too, to put the names into index.html.

/** The order of the menu. System uses "dark" and "light". */
export const THEMES = [
  { id: "dark", name: "Dark", scheme: "dark" },
  { id: "warm", name: "Warm dark", scheme: "dark" },
  { id: "grey", name: "Studio grey", scheme: "light" },
  { id: "light", name: "Light", scheme: "light" },
] as const;
