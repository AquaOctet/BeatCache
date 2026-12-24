// The themes the menu offers. Alone in this file because vite.config.ts needs
// it too, to put the names into index.html.

/** In the order of the menu, dark ones first. System uses "dark" and "light".
 *  The id is what is saved as the user's choice: never rename one. */
export const THEMES = [
  { id: "dark", name: "Dark", scheme: "dark" },
  { id: "warm", name: "Warm dark", scheme: "dark" },
  { id: "violet", name: "Violet", scheme: "dark" },
  { id: "radical", name: "Radical", scheme: "dark" },
  { id: "night", name: "Night blue", scheme: "dark" },
  { id: "forest", name: "Forest", scheme: "dark" },
  { id: "contrast", name: "High contrast", scheme: "dark" },
  { id: "light", name: "Light", scheme: "light" },
  { id: "paper", name: "Paper", scheme: "light" },
  { id: "grey", name: "Studio grey", scheme: "light" },
] as const;
