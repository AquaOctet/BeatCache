// Filter bar (R13, R16): text search ANDed with category multi-select, loop
// flag, BPM / key / duration / loudness ranges, and the show-missing toggle.
// The state lives in App so it survives folder and root changes.

import { useState } from "react";
import KEYS from "../lib/keys.json";
import { emptyFilter, isFilterActive, type Category, type FilterState, type Range, type ScopeSummary } from "../lib/api";

export interface FilterBarProps {
  filter: FilterState;
  categories: Category[];
  summary: ScopeSummary | null;
  onChange: (filter: FilterState) => void;
}

const MODES = ["major", "minor"] as const;

function RangeInput({
  label,
  value,
  step,
  onChange,
}: {
  label: string;
  value: Range;
  step: number;
  onChange: (r: Range) => void;
}) {
  const parse = (s: string) => (s.trim() === "" ? null : Number(s));
  return (
    <label className="range">
      <span>{label}</span>
      <input
        type="number"
        step={step}
        placeholder="min"
        aria-label={`${label} min`}
        value={value.min ?? ""}
        onChange={(e) => onChange({ ...value, min: parse(e.target.value) })}
      />
      <span>–</span>
      <input
        type="number"
        step={step}
        placeholder="max"
        aria-label={`${label} max`}
        value={value.max ?? ""}
        onChange={(e) => onChange({ ...value, max: parse(e.target.value) })}
      />
    </label>
  );
}

export default function FilterBar({ filter, categories, summary, onChange }: FilterBarProps) {
  /** Which twelve keys are shown; keys of both modes can be on at once. */
  const [mode, setMode] = useState<(typeof MODES)[number]>("major");
  const set = (patch: Partial<FilterState>) => onChange({ ...filter, ...patch });
  const toggleIn = (list: string[], id: string) =>
    list.includes(id) ? list.filter((x) => x !== id) : [...list, id];

  return (
    <div className="filter-bar">
      <div className="filter-row">
        <input
          type="search"
          className="text-search"
          placeholder="Search file names and paths"
          aria-label="Text search"
          value={filter.text}
          onChange={(e) => set({ text: e.target.value })}
        />
        <div className="chips" role="group" aria-label="Categories">
          {categories.map((c) => (
            <button
              key={c.id}
              type="button"
              className={`chip${filter.categories.includes(c.id) ? " on" : ""}`}
              aria-pressed={filter.categories.includes(c.id)}
              onClick={() => set({ categories: toggleIn(filter.categories, c.id) })}
            >
              {c.name}
            </button>
          ))}
        </div>
        <label className="loop-select">
          Loop
          <select
            aria-label="Loop"
            value={filter.isLoop === null ? "any" : filter.isLoop ? "yes" : "no"}
            onChange={(e) =>
              set({ isLoop: e.target.value === "any" ? null : e.target.value === "yes" })
            }
          >
            <option value="any">any</option>
            <option value="yes">loops</option>
            <option value="no">one-shots</option>
          </select>
        </label>
      </div>
      <div className="filter-row">
        <RangeInput label="BPM" value={filter.bpm} step={1} onChange={(bpm) => set({ bpm })} />
        <RangeInput label="Duration (s)" value={filter.duration} step={0.1} onChange={(duration) => set({ duration })} />
        <RangeInput label="LUFS" value={filter.loudness} step={1} onChange={(loudness) => set({ loudness })} />
        <div className="chips keys" role="group" aria-label="Keys">
          <span className="key-modes">
            {MODES.map((m) => {
              const on = KEYS[m].filter((k) => filter.keys.includes(k));
              return (
                <button
                  key={m}
                  type="button"
                  className={`mini${m === mode ? " active" : ""}${on.length > 0 ? " has-keys" : ""}`}
                  aria-pressed={m === mode}
                  title={on.length > 0 ? `Show ${m} keys (filtering by ${on.join(", ")})` : `Show ${m} keys`}
                  onClick={() => setMode(m)}
                >
                  {m}
                </button>
              );
            })}
          </span>
          {KEYS[mode].map((k) => (
            <button
              key={k}
              type="button"
              className={`chip small${filter.keys.includes(k) ? " on" : ""}`}
              aria-pressed={filter.keys.includes(k)}
              onClick={() => set({ keys: toggleIn(filter.keys, k) })}
            >
              {k}
            </button>
          ))}
        </div>
        <label className="toggle">
          <input
            type="checkbox"
            checked={filter.showMissing}
            onChange={(e) => set({ showMissing: e.target.checked })}
          />
          Show missing
        </label>
        {isFilterActive(filter) && (
          <button type="button" className="mini" onClick={() => onChange({ ...emptyFilter, showMissing: filter.showMissing })}>
            Clear filters
          </button>
        )}
        <span className="summary" aria-live="polite">
          {summary
            ? `${summary.analyzed.toLocaleString("en-US")} of ${summary.total.toLocaleString("en-US")} analyzed in this scope`
            : ""}
        </span>
      </div>
    </div>
  );
}
