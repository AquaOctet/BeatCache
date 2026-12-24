// A field for a tempo, which takes what is typed after a moment.

import { useEffect, useRef, useState } from "react";
import { bpmText, short } from "../lib/grid";
import { parseBpm } from "../lib/project";

/** Quiet time before a typed tempo counts, so that not every digit does. */
const TYPING_MS = 300;
/** Where the arrow keys start without a tempo. */
const FIRST_BPM = 120;

export interface BpmFieldProps {
  label: string;
  title: string;
  min: number;
  max: number;
  bpm: number | null;
  onChange: (bpm: number) => void;
  /** For a tempo that may be left out: what an emptied field does. */
  onClear?: () => void;
  disabled?: boolean;
}

export default function BpmField({ label, title, min, max, bpm, onChange, onClear, disabled }: BpmFieldProps) {
  /** What is in the field while it is being edited. */
  const [text, setText] = useState<string | null>(null);
  const cleared = onClear !== undefined && text?.trim() === "";
  const shown = bpm === null ? "" : onClear ? bpmText(bpm) : String(bpm);
  // What is shown can be rounded, and is no choice of its own.
  const typed = text === null || text === shown ? bpm : parseBpm(text, min, max);
  const latest = useRef(onChange);
  latest.current = onChange;

  useEffect(() => {
    if (typed === null || typed === bpm) return;
    const timer = setTimeout(() => latest.current(typed), TYPING_MS);
    return () => clearTimeout(timer);
  }, [typed, bpm]);

  /** Takes it at once, or goes back to the last one that could be used. */
  const finish = () => {
    if (cleared) {
      if (bpm !== null) onClear();
    } else if (typed !== null && typed !== bpm) onChange(typed);
    setText(null);
  };
  const step = (by: number) => {
    const from = typed ?? bpm;
    setText(short(Math.min(max, Math.max(min, from === null ? FIRST_BPM : from + by)), 2));
  };
  return (
    // Not a number field: that loses "128." while "128.5" is typed.
    <input
      type="text"
      inputMode="decimal"
      role="spinbutton"
      className="bpm-field"
      aria-label={label}
      title={title}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={typed ?? undefined}
      aria-invalid={typed === null && Boolean(text?.trim() || (text !== null && !onClear))}
      placeholder={onClear && "BPM"}
      disabled={disabled}
      value={text ?? shown}
      onChange={(e) => setText(e.target.value)}
      onBlur={finish}
      onKeyDown={(e) => {
        if (e.key === "Enter") finish();
        else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
          e.preventDefault();
          step(e.key === "ArrowUp" ? 1 : -1);
        }
      }}
    />
  );
}
