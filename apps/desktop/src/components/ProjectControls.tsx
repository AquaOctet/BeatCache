// The project's tempo in the player: how loops are played, and dragged.

import type { QuantizeTo, SampleRow } from "../lib/api";
import { short } from "../lib/grid";
import BpmField from "./BpmField";
import Icon from "./Icon";
import {
  describeChange,
  loopTempo,
  MAX_PROJECT_BPM,
  MIN_PROJECT_BPM,
  MODES,
  QUANTIZE_TO,
  quantizeOf,
  STRENGTHS,
  tempoMode,
  type Project,
} from "../lib/project";

export interface ProjectControlsProps {
  project: Project;
  onChange: (change: Partial<Project>) => void;
  /** The sample in the player. */
  sample: SampleRow | null;
}

/** What Quantize does to the sample in the player. */
function QuantizeNote({ project, sample }: Pick<ProjectControlsProps, "project" | "sample">) {
  const quantize = quantizeOf(sample, project);
  if (!quantize) return null;
  if (quantize === "long") {
    return (
      <span className="tempo-change" title="Only samples shorter than 30 seconds can be quantized">
        Too long to quantize
      </span>
    );
  }
  const { to, strength } = quantize;
  return (
    <span className="tempo-change" title="The marks below the waveform are the hits that were found">
      Hits to {to}
      {strength < 100 && `, ${strength}%`}
    </span>
  );
}

/** What the player does to the sample in it. */
export function SampleChange(props: Pick<ProjectControlsProps, "project" | "sample">) {
  return (
    <>
      <TempoChange {...props} />
      <QuantizeNote {...props} />
    </>
  );
}

/** What the project's tempo does to it. */
function TempoChange({ project, sample }: Pick<ProjectControlsProps, "project" | "sample">) {
  const tempo = loopTempo(sample, project);
  if (tempo?.mode === "original") return null;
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
  if (!sample || (!tempoMode(project) && (!project.quantize.on || sample.tempo))) return null;
  return (
    <span className="tempo-change" title="Type the BPM of this sample between ÷2 and ×2, and it can follow the project BPM and be quantized">
      No BPM, so it plays as it is
    </span>
  );
}

export default function ProjectControls({ project, onChange }: Omit<ProjectControlsProps, "sample">) {
  const { quantize } = project;
  const changeQuantize = (change: Partial<Project["quantize"]>) => onChange({ quantize: { ...quantize, ...change } });
  return (
    <>
      <div className="control-group quantize-controls" role="group" aria-label="Quantize">
        <label className="quantize-toggle" title="Move the hits of everything that has a BPM onto the grid, for playing and dragging">
          <span>Quantize</span>
          <input type="checkbox" className="switch" checked={quantize.on} onChange={(e) => changeQuantize({ on: e.target.checked })} />
        </label>
        <select
          className="grid-select"
          aria-label="Quantize to"
          title="The lines that hits are moved to"
          value={quantize.to}
          disabled={!quantize.on}
          onChange={(e) => changeQuantize({ to: e.target.value as QuantizeTo })}
        >
          {QUANTIZE_TO.map(({ id, name }) => (
            <option key={id} value={id}>
              {name}
            </option>
          ))}
        </select>
        <select
          className="grid-select"
          aria-label="Quantize strength"
          title="How far hits move: 100% is onto the line, 50% is halfway"
          value={quantize.strength}
          disabled={!quantize.on}
          onChange={(e) => changeQuantize({ strength: Number(e.target.value) })}
        >
          {STRENGTHS.map((s) => (
            <option key={s} value={s}>
              {s}%
            </option>
          ))}
        </select>
      </div>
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
