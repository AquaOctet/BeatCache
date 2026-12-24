// The project's tempo: the settings, and what they mean for a sample.

import type { Heard, LoopTempo, SampleRow } from "./api";
import { bpmText, short } from "./grid";
import { useStored } from "./useStored";

export const MODES = [
  { id: "original", name: "Original", title: "Plays as it is" },
  { id: "repitch", name: "Re-pitch", title: "Like a record: faster is also higher, slower is lower" },
  { id: "stretch", name: "Stretch", title: "Changes the speed and keeps the pitch" },
] as const;
export type Mode = (typeof MODES)[number]["id"];

export interface Project {
  bpm: number;
  /** Off: everything plays and is dragged as it is. */
  on: boolean;
  mode: Mode;
  /** Loops start over at the end. */
  repeat: boolean;
}

/** Tempos a project may have; the engine refuses others. */
export const MIN_PROJECT_BPM = 40;
export const MAX_PROJECT_BPM = 250;

/** The tempo that was typed, to two decimals; null when it cannot be used. */
export function parseBpm(text: string, min: number, max: number): number | null {
  const number = text.trim().replace(",", ".");
  const bpm = /^\d+\.?\d*$/.test(number) ? Math.round(Number(number) * 100) / 100 : NaN;
  return bpm >= min && bpm <= max ? bpm : null;
}

export const parseProjectBpm = (text: string) => parseBpm(text, MIN_PROJECT_BPM, MAX_PROJECT_BPM);

export function useProject() {
  const [bpm, setBpm] = useStored("project.bpm", (stored) => parseProjectBpm(stored ?? "") ?? 120);
  const [on, setOn] = useStored("project.on", (stored) => stored === "true");
  const [mode, setMode] = useStored("project.mode", (stored) => MODES.find((m) => m.id === stored)?.id ?? "repitch");
  const [repeat, setRepeat] = useStored("project.loop", (stored) => stored === "true");
  const project: Project = { bpm, on, mode, repeat };
  const change = (next: Partial<Project>) => {
    if (next.bpm !== undefined) setBpm(next.bpm);
    if (next.on !== undefined) setOn(next.on);
    if (next.mode !== undefined) setMode(next.mode);
    if (next.repeat !== undefined) setRepeat(next.repeat);
  };
  return [project, change] as const;
}

/** How samples with a BPM are brought to the project's tempo; null when they
 * play and are dragged as they are. */
export const tempoMode = ({ on, mode }: Project) => (on && mode !== "original" ? mode : null);

/** The tempos to play this sample with; null when it plays as it is. */
export function loopTempo(row: SampleRow | null, project: Project): LoopTempo | null {
  const mode = tempoMode(project);
  if (!mode || !row?.tempo) return null;
  return { bpm: row.tempo.bpm, projectBpm: project.bpm, mode, oneShot: !row.isLoop && row.tempo.auto === null };
}

/** How this sample is to be heard; undefined for once through, as it is. */
export function heardAs(row: SampleRow, project: Project): Heard | undefined {
  const tempo = loopTempo(row, project);
  const repeat = project.repeat && (row.isLoop === true || row.tempo !== null);
  return tempo || repeat ? { tempo, repeat } : undefined;
}

/** 1, ½ or 2 times the project's tempo, whichever changes the loop least. The
 * engine has the same rule (`Repitch::target_bpm`). */
function factor({ bpm, projectBpm }: Pick<LoopTempo, "bpm" | "projectBpm">): number {
  const change = (f: number) => Math.abs(Math.log((projectBpm * f) / bpm));
  return [1, 0.5, 2].reduce((best, f) => (change(f) < change(best) ? f : best));
}

/** What happens to a loop, and in more words; `same` when nothing does. */
export function describeChange(tempo: Omit<LoopTempo, "oneShot">): { same: boolean; change: string; counted: string; title: string } {
  const times = factor(tempo);
  const counted = times === 2 ? " · half time" : times === 0.5 ? " · double time" : "";
  const speed = short(((tempo.projectBpm * times) / tempo.bpm) * 100, 1);
  return {
    same: speed === "100",
    change: `${bpmText(tempo.bpm)} → ${short(tempo.projectBpm, 2)}`,
    counted,
    title: `Plays at ${speed}% of its speed${tempo.mode === "stretch" ? ", at the same pitch" : ""}${times === 1 ? "" : ", which fits the bars of the project"}`,
  };
}
