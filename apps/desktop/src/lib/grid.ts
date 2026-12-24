// The lines over the waveform: a beat grid for loops with a tempo (4/4, the
// file starts on beat one), a scale in seconds for everything else.

/** A note value, as the lower number of 1/n. */
export type Division = 1 | 2 | 4 | 8 | 16 | 32 | 64;
export type GridChoice = "auto" | Division;

export interface GridLine {
  /** Fraction of the length, 0..1. */
  at: number;
  kind: "bar" | "beat" | "sub";
  label?: string;
}

/** Coarsest first. */
export const DIVISIONS: readonly Division[] = [1, 2, 4, 8, 16, 32, 64];
/** Pixels between lines: what Auto aims for, and the least that is drawn. */
const AUTO_GAP = 12;
const MIN_GAP = 4;
const BAR_LABEL_GAP = 28;
const TIME_GAP = 60;

const isPositive = (n: number) => Number.isFinite(n) && n > 0;

/** A number with at most this many decimals, and no trailing zeros. */
export const short = (n: number, digits: number) => String(Number(n.toFixed(digits)));

/** A tempo as the player and the list show it; the engine filters and sorts by
 * the same value. */
export const bpmText = (bpm: number) => short(bpm, 1);

/** Length in bars; null when length or tempo make no sense. */
export function barsOf(duration: number, bpm: number): number | null {
  const bars = (duration * bpm) / 240;
  return isPositive(duration) && isPositive(bpm) && isPositive(bars) ? bars : null;
}

/** The whole number of bars this is within 1% of, which is what the engine
 * takes a loop for; else the same number. */
export function wholeBars(bars: number): number {
  const whole = Math.round(bars);
  return Math.abs(bars - whole) <= whole * 0.01 ? whole : bars;
}

/** Lines that start a step. A last step that is only a sliver, because the
 * file is a hair longer than its steps, gets none. */
function lineCount(steps: number): number {
  const count = Math.ceil(steps);
  const last = steps - (count - 1);
  return count > 1 && last < Math.min(0.5, steps * 0.01) ? count - 1 : count;
}

/** Lines at `perBar` a bar, none in what is left after whole bars. */
const barLineCount = (bars: number, perBar: number) => lineCount(Math.min(bars, wholeBars(bars)) * perBar);

/** Finest value whose lines are at least `gap` pixels apart, or 1/1. */
function finest(bars: number, width: number, gap: number): Division {
  return DIVISIONS.filter((d) => width / (bars * d) >= gap).pop() ?? 1;
}

/** Bars from one line to the next, doubled until they are `gap` pixels apart. */
function barStep(bars: number, width: number, gap: number): number {
  let step = 1;
  while ((width * step) / bars < gap) step *= 2;
  return step;
}

export function gridLines(duration: number, bpm: number, choice: GridChoice, width: number): GridLine[] {
  const bars = barsOf(duration, bpm);
  if (bars === null || !isPositive(width)) return [];
  const wanted = choice === "auto" ? finest(bars, width, AUTO_GAP) : choice;
  const division = Math.min(wanted, finest(bars, width, MIN_GAP));
  const step = division === 1 ? barStep(bars, width, choice === "auto" ? AUTO_GAP : MIN_GAP) : 1;
  const labelStep = barStep(bars, width, BAR_LABEL_GAP);
  const steps = (bars * division) / step;
  return Array.from({ length: barLineCount(bars, division / step) }, (_, i): GridLine => {
    const at = i / steps;
    if (i % division !== 0) return { at, kind: (i * 4) % division === 0 ? "beat" : "sub" };
    const bar = (i / division) * step;
    return bar % labelStep === 0 ? { at, kind: "bar", label: String(bar + 1) } : { at, kind: "bar" };
  });
}

export function timeLines(duration: number, width: number): GridLine[] {
  if (!isPositive(duration) || !isPositive(width)) return [];
  const least = (TIME_GAP / width) * duration;
  const power = Math.floor(Math.log10(least));
  const unit = 10 ** power;
  if (!isPositive(least) || !isPositive(unit)) return [];
  const step = unit * ([1, 2, 5].find((m) => m * unit >= least) ?? 10);
  const digits = Math.min(20, Math.max(0, -power));
  return Array.from({ length: lineCount(duration / step) }, (_, i) => ({
    at: (i * step) / duration,
    kind: "beat",
    label: `${Number((i * step).toFixed(digits))} s`,
  }));
}

/** The nearest line of the chosen value, drawn or not, or of those Auto draws;
 * never the end. */
export function snap(fraction: number, duration: number, bpm: number, choice: GridChoice, width: number): number {
  const bars = barsOf(duration, bpm);
  if (bars === null || !isPositive(width)) return fraction;
  let perBar: number = choice === "auto" ? finest(bars, width, AUTO_GAP) : choice;
  if (choice === "auto" && perBar === 1) perBar = 1 / barStep(bars, width, AUTO_GAP);
  return Math.min(Math.round(fraction * bars * perBar), barLineCount(bars, perBar) - 1) / (bars * perBar);
}
