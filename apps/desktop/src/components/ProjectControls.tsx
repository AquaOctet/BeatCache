// The project's tempo in the player: how loops are played, and dragged.

import type { SampleRow } from "../lib/api";
import { short } from "../lib/grid";
import BpmField from "./BpmField";
import Icon from "./Icon";
import {
  describeChange,
  loopTempo,
  MAX_PROJECT_BPM,
  MIN_PROJECT_BPM,
  MODES,
  tempoMode,
  type Project,
} from "../lib/project";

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
    const { same, change, counted, title } = describeChange(tempo);
    if (same) {
      return (
        <span className="tempo-change" title={`${change} BPM${counted}. ${title}`}>
          Already fits {short(project.bpm, 2)} BPM
        </span>
      );
    }
    return (
      <span className="tempo-change" title={`${change} BPM${counted}. ${title}`}>
        {change}
        <span className="tempo-unit"> BPM</span>
        {counted}
      </span>
    );
  }
  if (!sample || !tempoMode(project)) return null;
  return (
    <span className="tempo-change" title="Type the BPM of this sample between ÷2 and ×2, and it follows the project BPM">
      No BPM, so it plays as it is
    </span>
  );
}

export default function ProjectControls({ project, onChange }: Omit<ProjectControlsProps, "sample">) {
  return (
    <>
      <label className={`control-group loop-toggle${project.repeat ? " on" : ""}`} title="Repeat loops, and everything else that has a BPM, until you stop them">
        <input type="checkbox" checked={project.repeat} onChange={(e) => onChange({ repeat: e.target.checked })} />
        <Icon name="loop" />
        Loop
      </label>
      <div className="control-group project-controls" role="group" aria-label="Project tempo">
        <label className="project-bpm">
          <span>Project BPM</span>
          <BpmField
            label="Project BPM"
            title={`The tempo of your song, ${MIN_PROJECT_BPM} to ${MAX_PROJECT_BPM} BPM`}
            min={MIN_PROJECT_BPM}
            max={MAX_PROJECT_BPM}
            bpm={project.bpm}
            onChange={(bpm) => onChange({ bpm })}
          />
        </label>
        <input
          type="checkbox"
          className="switch"
          aria-label="Project BPM on"
          title="Play and drag everything that has a BPM at the project BPM"
          checked={project.on}
          onChange={(e) => onChange({ on: e.target.checked })}
        />
        <span className="segments" role="group" aria-label="Mode">
          {MODES.map(({ id, name, title }) => (
            <button
              key={id}
              type="button"
              title={title}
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
