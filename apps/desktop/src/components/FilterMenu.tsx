// The Filters button in the top bar with its panel (R13, R16): loop type, BPM,
// key, length and loudness, and whether missing files are listed. The state
// lives in App so it survives folder and root changes.

import { useState } from "react";
import KEYS from "../lib/keys.json";
import type { FilterState, Range } from "../lib/api";
import { filterTags } from "../lib/filterTags";
import { usePopover } from "../lib/usePopover";
import Icon from "./Icon";

/** The id of the button, for what gives it the focus. */
export const FILTERS_BUTTON = "filters-button";

const MODES = ["major", "minor"] as const;
const TYPES = [
  { name: "Both", isLoop: null },
  { name: "Loops", isLoop: true },
  { name: "One-shots", isLoop: false },
] as const;

function RangeInput({
  label,
  unit,
  value,
  step,
  onChange,
}: {
  label: string;
  unit?: string;
  value: Range;
  step: number;
  onChange: (r: Range) => void;
}) {
  const parse = (s: string) => (s.trim() === "" ? null : Number(s));
  const field = (end: "min" | "max", placeholder: string) => (
    <input
      type="number"
      step={step}
      placeholder={placeholder}
      aria-label={`${label} ${end}`}
      value={value[end] ?? ""}
      onChange={(e) => onChange({ ...value, [end]: parse(e.target.value) })}
    />
  );
  return (
    <div className="filter-line">
      <span className="filter-label">{label}</span>
      <span className="range">
        {field("min", "from")}
        <span>to</span>
        {field("max", "to")}
        {unit}
      </span>
    </div>
  );
}

export interface FilterMenuProps {
  filter: FilterState;
  onChange: (filter: FilterState) => void;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

export default function FilterMenu({ filter, onChange, open, onOpenChange }: FilterMenuProps) {
  /** Which twelve keys are shown; keys of both modes can be on at once. */
  const [mode, setMode] = useState<(typeof MODES)[number]>("major");
  const { menu, button, popover } = usePopover(open, onOpenChange);
  const set = (patch: Partial<FilterState>) => onChange({ ...filter, ...patch });
  const count = filterTags(filter).length;

  return (
    <div className="menu" ref={menu}>
      <button
        type="button"
        id={FILTERS_BUTTON}
        className="top-button"
        ref={button}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => onOpenChange(!open)}
      >
        <Icon name="filters" />
        Filters{" "}
        {count > 0 && <span className="count">{count}</span>}
      </button>
      {open && (
        <div className="popover filter-panel" role="dialog" aria-label="Filters" tabIndex={-1} ref={popover}>
          <div className="filter-line" role="group" aria-label="Type">
            <span className="filter-label">Type</span>
            <span className="segments">
              {TYPES.map(({ name, isLoop }) => (
                <button
                  key={name}
                  type="button"
                  className={filter.isLoop === isLoop ? "active" : undefined}
                  aria-pressed={filter.isLoop === isLoop}
                  onClick={() => set({ isLoop })}
                >
                  {name}
                </button>
              ))}
            </span>
          </div>
          <RangeInput label="BPM" value={filter.bpm} step={1} onChange={(bpm) => set({ bpm })} />
          <div className="filter-line" role="group" aria-label="Keys">
            <span className="filter-label">Key</span>
            <div className="keys">
              <span className="segments">
                {MODES.map((m) => {
                  const on = KEYS[m].filter((k) => filter.keys.includes(k));
                  return (
                    <button
                      key={m}
                      type="button"
                      className={`${m === mode ? "active" : ""}${on.length > 0 ? " has-keys" : ""}`}
                      aria-pressed={m === mode}
                      title={on.length > 0 ? `Show ${m} keys (filtering by ${on.join(", ")})` : `Show ${m} keys`}
                      onClick={() => setMode(m)}
                    >
                      {m}
                    </button>
                  );
                })}
              </span>
              <div className="key-grid">
                {KEYS[mode].map((k) => {
                  const on = filter.keys.includes(k);
                  return (
                    <button
                      key={k}
                      type="button"
                      className={`chip${on ? " on" : ""}`}
                      aria-pressed={on}
                      onClick={() => set({ keys: on ? filter.keys.filter((x) => x !== k) : [...filter.keys, k] })}
                    >
                      {k}
                    </button>
                  );
                })}
              </div>
            </div>
          </div>
          <RangeInput label="Length" unit="s" value={filter.duration} step={0.1} onChange={(duration) => set({ duration })} />
          <RangeInput label="Loudness" unit="LUFS" value={filter.loudness} step={1} onChange={(loudness) => set({ loudness })} />
          <label className="toggle">
            <input type="checkbox" checked={filter.showMissing} onChange={(e) => set({ showMissing: e.target.checked })} />
            Show missing files
          </label>
        </div>
      )}
    </div>
  );
}
