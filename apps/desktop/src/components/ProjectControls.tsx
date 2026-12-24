// The project's tempo in the player: how loops are played, and dragged.

import { useEffect, useRef, useState } from "react";
import type { SampleRow } from "../lib/api";
import { short } from "../lib/grid";
import {
  changesTempo,
  describeChange,
  loopTempo,
  MAX_PROJECT_BPM,
  MIN_PROJECT_BPM,
  MODES,
  parseProjectBpm,
  type Project,
} from "../lib/project";

/** Quiet time before a typed tempo counts, so that not every digit does. */
const TYPING_MS = 300;

function BpmInput({ bpm, onChange }: { bpm: number; onChange: (bpm: number) => void }) {
  /** What is in the field while it is being edited. */
  const [text, setText] = useState<string | null>(null);
  const typed = text === null ? bpm : parseProjectBpm(text);
  const latest = useRef(onChange);
  latest.current = onChange;

  useEffect(() => {
    if (typed === null || typed === bpm) return;
    const timer = setTimeout(() => latest.current(typed), TYPING_MS);
    return () => clearTimeout(timer);
  }, [typed, bpm]);

  /** Takes it at once, or goes back to the last one that could be used. */
  const finish = () => {
    if (typed !== null && typed !== bpm) onChange(typed);
    setText(null);
  };
  const step = (by: number) => {
    const next = Math.min(MAX_PROJECT_BPM, Math.max(MIN_PROJECT_BPM, (typed ?? bpm) + by));
    setText(short(next, 2));
  };
  const range = `${MIN_PROJECT_BPM} to ${MAX_PROJECT_BPM}`;
  return (
    <label className="project-bpm" title={`The tempo of your song, ${range} BPM`}>
      <span>
        <span className="project-word">Project </span>BPM
      </span>
      {/* Not a number field: that loses "128." while "128.5" is typed. */}
      <input
        type="text"
        inputMode="decimal"
        role="spinbutton"
        aria-label="Project BPM"
        aria-valuemin={MIN_PROJECT_BPM}
        aria-valuemax={MAX_PROJECT_BPM}
        aria-valuenow={typed ?? undefined}
        aria-invalid={typed === null}
        value={text ?? String(bpm)}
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
    </label>
  );
}

export interface ProjectControlsProps {
  project: Project;
  onChange: (change: Partial<Project>) => void;
  /** The sample in the player. */
  sample: SampleRow | null;
}

export default function ProjectControls({ project, onChange, sample }: ProjectControlsProps) {
  const tempo = loopTempo(sample, project);
  const told = tempo && describeChange(tempo);
  return (
    <div className="project-controls" role="group" aria-label="Project tempo">
      <BpmInput bpm={project.bpm} onChange={(bpm) => onChange({ bpm })} />
      <label className="toggle" title="Play and drag loops at the project BPM">
        <input
          type="checkbox"
          aria-label="Project BPM on"
          checked={project.on}
          onChange={(e) => onChange({ on: e.target.checked })}
        />
        On
      </label>
      <span className="modes" role="group" aria-label="Mode">
        {MODES.map(({ id, name }) => (
          <button
            key={id}
            type="button"
            className={`mini${project.on && project.mode === id ? " active" : ""}`}
            aria-pressed={project.mode === id}
            disabled={!project.on}
            onClick={() => onChange({ mode: id })}
          >
            {name}
          </button>
        ))}
      </span>
      <label className="toggle" title="Repeat loops until you stop them">
        <input type="checkbox" checked={project.repeat} onChange={(e) => onChange({ repeat: e.target.checked })} />
        Loop
      </label>
      {told && (
        <span className="tempo-change" title={`${told.change} BPM${told.counted}. ${told.title}`}>
          {told.change}
          <span className="tempo-unit"> BPM</span>
          {told.counted}
        </span>
      )}
      {!tempo && sample && changesTempo(project) && (
        <span className="tempo-change" title="Plays as it is. Only loops with a BPM change">
          Plays as it is
        </span>
      )}
    </div>
  );
}
