import { emptyRange, type FilterState, type Range } from "./api";

export interface FilterTag {
  label: string;
  /** The change that takes this filter away. */
  clear: Partial<FilterState>;
}

function rangeText({ min, max }: Range): string | null {
  if (min !== null && max !== null) return min === max ? `${min}` : `${min} to ${max}`;
  if (min !== null) return `from ${min}`;
  return max === null ? null : `up to ${max}`;
}

/** What is set in the Filters panel. Loops are left out: the chip above the
 * list shows them. */
export function filterTags(f: FilterState): FilterTag[] {
  const [bpm, length, loudness] = [f.bpm, f.duration, f.loudness].map(rangeText);
  const tags: FilterTag[] = [];
  if (f.isLoop === false) tags.push({ label: "One-shots", clear: { isLoop: null } });
  if (bpm) tags.push({ label: `BPM ${bpm}`, clear: { bpm: emptyRange } });
  const more = f.keys.length > 4 ? ` and ${f.keys.length - 3} more` : "";
  if (f.keys.length > 0) {
    tags.push({ label: `Key ${f.keys.slice(0, more ? 3 : 4).join(", ")}${more}`, clear: { keys: [] } });
  }
  if (length) tags.push({ label: `Length ${length} s`, clear: { duration: emptyRange } });
  if (loudness) tags.push({ label: `Loudness ${loudness} LUFS`, clear: { loudness: emptyRange } });
  if (f.showMissing) tags.push({ label: "With missing files", clear: { showMissing: false } });
  return tags;
}
