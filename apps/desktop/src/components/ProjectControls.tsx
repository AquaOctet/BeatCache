// The project's tempo in the player: how loops are played, and dragged.

import { useEffect, useRef, useState } from "react";
import type { SampleRow } from "../lib/api";
import { short } from "../lib/grid";
import Icon from "./Icon";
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
      <span>Project BPM</span>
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

/** What the project's tempo does to the sample in the player. */
export function TempoChange({ project, sample }: Pick<ProjectControlsProps, "project" | "sample">) {
  const tempo = loopTempo(sample, project);
  if (tempo) {
    const { change, counted, title } = describeChange(tempo);
    return (
      <span className="tempo-change" title={`${change} BPM${counted}. ${title}`}>
        {change}
        <span className="tempo-unit"> BPM</span>
        {counted}
      </span>
    );
  }
  if (!sample || !changesTempo(project)) return null;
  return (
    <span className="tempo-change" title="Plays as it is. Only loops with a BPM change">
      Plays as it is
    </span>
  );
}

export default function ProjectControls({ project, onChange }: Omit<ProjectControlsProps, "sample">) {
  return (
    <>
      <label className={`control-group loop-toggle${project.repeat ? " on" : ""}`} title="Repeat loops until you stop them">
        <input type="checkbox" checked={project.repeat} onChange={(e) => onChange({ repeat: e.target.checked })} />
        <Icon name="loop" />
        Loop
      </label>
      <div className="control-group project-controls" role="group" aria-label="Project tempo">
        <BpmInput bpm={project.bpm} onChange={(bpm) => onChange({ bpm })} />
        <input
          type="checkbox"
          className="switch"
          aria-label="Project BPM on"
          title="Play and drag loops at the project BPM"
          checked={project.on}
          onChange={(e) => onChange({ on: e.target.checked })}
        />
        <span className="segments" role="group" aria-label="Mode">
          {MODES.map(({ id, name }) => (
            <button
              key={id}
              type="button"
              className={project.on && project.mode === id ? "active" : undefined}
              aria-pressed={project.mode === id}
              disabled={!project.on}
              onClick={() => onChange({ mode: id })}
            >
              {name}
            </button>
          ))}
        </span>
      </div>
    </>
  );
}
