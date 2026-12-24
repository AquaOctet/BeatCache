/** Columns of the list that are hidden until they are asked for. */
export const EXTRA_COLUMNS = [
  { id: "state", name: "State" },
  { id: "loudness", name: "Loudness" },
  { id: "brightness", name: "Brightness" },
] as const;

export type ExtraColumn = (typeof EXTRA_COLUMNS)[number]["id"];

export const parseColumns = (stored: string | null): ExtraColumn[] =>
  EXTRA_COLUMNS.map((c) => c.id).filter((id) => (stored ?? "").split(",").includes(id));
