// Waveform (R17): peaks drawn on a canvas for the focused sample, with play
// and pause controls. Clicking the waveform plays from that point, and a
// playhead follows the playback. Dragging the waveform or the name takes the
// sample into another program, as it is played. Over it lies a beat grid, or a
// scale in seconds when the sample has no tempo.

import {
  memo,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent,
  type ReactNode,
  type Ref,
} from "react";
import { api, type SampleRow, type Tempo } from "../lib/api";
import {
  barsOf,
  bpmText,
  DIVISIONS,
  gridLines,
  short,
  snap,
  timeLines,
  wholeBars,
  type GridChoice,
  type GridLine,
} from "../lib/grid";
import { useActiveTheme } from "../lib/theme";
import { useFileDrag, type OnDrag } from "../lib/useFileDrag";
import { useStored } from "../lib/useStored";
import BpmField from "./BpmField";
import Icon from "./Icon";
import OutputControls from "./OutputControls";

/** What the playhead follows. */
export interface Playback {
  /** Start fraction (0..1) and `performance.now()` time. */
  start: number;
  at: number;
  /** Fraction of the sample that passes in a second; without it the sample
   * plays as it is. */
  speed?: number;
  /** The fraction at which it starts over; without it, it does not. */
  repeatAt?: number;
}

/** Where the playhead is now, as a fraction of a sample of `duration` seconds. */
export function headAt({ start, at, speed, repeatAt }: Playback, duration: number | null): number {
  const perSecond = speed ?? (duration && duration > 0 ? 1 / duration : 0);
  const now = start + ((performance.now() - at) / 1000) * perSecond;
  return Math.min(1, Math.max(0, repeatAt ? now % repeatAt : now));
}

export interface WaveformProps {
  sample: SampleRow | null;
  /** False while the sample's folder is offline; its return loads the peaks
   * again. */
  reachable?: boolean;
  playing: boolean;
  playback?: Playback | null;
  /** `start` is a fraction of the sample's length in 0..1. */
  onPlay: (sampleId: number, start?: number) => void;
  onPause: () => void;
  /** Where the sample is on disk; without it, it cannot be dragged. */
  path?: string | null;
  onDrag?: OnDrag;
  /** Null goes back to the automatic tempo. */
  onCorrectBpm?: (sampleId: number, bpm: number | null) => void;
  /** Marks the hits that Quantize moves. */
  showHits?: boolean;
  /** Beside the length and tempo of the sample. */
  note?: ReactNode;
  /** More controls, at the end. */
  children?: ReactNode;
}

/** Where there is no layout to measure. */
const HEIGHT = 96;
/** The strip above the waveform with the bar numbers or seconds. */
const RULER = 14;
/** Quiet time before decoding peaks, so stepping through a list with the
 * arrow keys does not decode every sample passed on the way. */
const PEAKS_SETTLE_MS = 120;

/** Tempos the engine accepts. */
const MIN_BPM = 20;
const MAX_BPM = 500;

const SOURCES = { you: "set by you", name: "from name", folder: "from folder", length: "from length" };

const noDrag: OnDrag = () => Promise.resolve();

/** A tempo read back from the library can differ in its last digits. */
const isSameBpm = (a: number, b: number) => Math.abs(a - b) <= 1e-6 * b;

function lengthText(seconds: number): string {
  return `${seconds.toFixed(seconds < 0.1 ? 3 : seconds < 60 ? 2 : 1)} s`;
}

function barsText(bars: number): string | null {
  const text = short(wholeBars(bars), bars < 1 ? 2 : 1);
  return text === "0" ? null : `${text} ${text === "1" ? "bar" : "bars"}`;
}

const parseGrid = (stored: string | null): GridChoice => DIVISIONS.find((d) => String(d) === stored) ?? "auto";
const parseSnap = (stored: string | null) => stored !== "false";

const KINDS = ["sub", "beat", "bar"] as const;

const Grid = memo(function Grid({ lines, width, height }: { lines: GridLine[]; width: number; height: number }) {
  return (
    <svg className="waveform-grid" aria-hidden="true">
      {KINDS.map((kind) => {
        const d = lines
          .filter((l) => l.kind === kind)
          // Labelled lines reach into the ruler.
          .map((l) => `M${(l.at * width + 0.5).toFixed(2)} ${l.label ? 0 : RULER}V${RULER + height}`)
          .join("");
        return d && <path key={kind} className={`grid-${kind}`} d={d} />;
      })}
      {lines
        .filter((l) => l.label && l.at * width + 4 + l.label.length * 6 <= width)
        .map((l) => (
          <text key={l.at} x={l.at * width + 4} y={RULER - 4}>
            {l.label}
          </text>
        ))}
    </svg>
  );
});

const Hits = memo(function Hits({ hits, width, height }: { hits: number[]; width: number; height: number }) {
  const bottom = RULER + height;
  const d = hits.map((at) => `M${(at * width).toFixed(2)} ${bottom - 7}l4 7h-8z`).join("");
  return (
    <svg className="waveform-grid" aria-hidden="true">
      <path className="hit-marks" d={d} />
    </svg>
  );
});

function Info({ duration, bars, tempo }: { duration: number | null; bars: number | null; tempo: Tempo | null }) {
  const length = duration !== null && Number.isFinite(duration) && duration > 0 ? lengthText(duration) : null;
  const text = [length, bars && barsText(bars), tempo && `${bpmText(tempo.bpm)} BPM`].filter(Boolean).join(" · ");
  const source = tempo ? ` (${SOURCES[tempo.source]})` : "";
  return (
    <span className="waveform-info" title={text + source}>
      {text}
      <span className="tempo-source">{source}</span>
    </span>
  );
}

export default function Waveform({
  sample,
  reachable = true,
  playing,
  playback = null,
  onPlay,
  onPause,
  path = null,
  onDrag = noDrag,
  onCorrectBpm,
  showHits = false,
  note,
  children,
}: WaveformProps) {
  const trackRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const halveRef = useRef<HTMLButtonElement>(null);
  const headRef = useRef<HTMLDivElement>(null);
  const [peaks, setPeaks] = useState<[number, number][] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [hits, setHits] = useState<number[]>([]);
  const [width, setWidth] = useState(0);
  const [height, setHeight] = useState(HEIGHT);
  const [choice, setChoice] = useStored("player.grid", parseGrid);
  const [snapping, setSnapping] = useStored("player.snap", parseSnap);

  const theme = useActiveTheme();
  const sampleId = sample?.sampleId ?? null;
  const duration = sample?.duration ?? null;
  const tempo = sample?.tempo ?? null;
  const bpm = tempo?.bpm ?? null;
  const bars = duration !== null && bpm !== null ? barsOf(duration, bpm) : null;

  useLayoutEffect(() => {
    const track = trackRef.current;
    if (!track) return;
    const measure = () => {
      setWidth(track.clientWidth);
      setHeight(canvasRef.current?.clientHeight || HEIGHT);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(track);
    return () => observer.disconnect();
  }, []);

  const lines = useMemo(() => {
    if (duration === null) return [];
    return bpm === null ? timeLines(duration, width) : gridLines(duration, bpm, choice, width);
  }, [duration, bpm, choice, width]);
  useEffect(() => {
    setPeaks(null);
    setError(null);
    if (sampleId === null) return;
    let live = true;
    const timer = setTimeout(() => {
      const width = Math.max(200, Math.floor(canvasRef.current?.clientWidth ?? 800));
      api
        .peaks(sampleId, width)
        .then((p) => live && setPeaks(p))
        .catch((e) => live && setError(String(e)));
    }, PEAKS_SETTLE_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [sampleId, reachable]);

  useEffect(() => {
    setHits([]);
    if (sampleId === null || !showHits) return;
    let live = true;
    const timer = setTimeout(() => {
      api
        .hits(sampleId)
        .then((found) => live && setHits(found))
        // The peaks say what is wrong with the file.
        .catch(() => {});
    }, PEAKS_SETTLE_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [sampleId, reachable, showHits]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const width = Math.max(1, canvas.clientWidth);
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.floor(width * dpr);
    canvas.height = Math.floor(height * dpr);
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, width, height);
    if (!peaks || peaks.length === 0) return;
    const mid = height / 2;
    ctx.fillStyle = getComputedStyle(canvas).getPropertyValue(playing ? "--waveform-playing" : "--waveform").trim();
    const step = width / peaks.length;
    for (let i = 0; i < peaks.length; i++) {
      const [min, max] = peaks[i];
      const top = mid - Math.max(0, max) * mid;
      const bottom = mid - Math.min(0, min) * mid;
      ctx.fillRect(i * step, top, Math.max(1, step), Math.max(1, bottom - top));
    }
  }, [peaks, playing, theme, width, height]);

  // The playhead is a positioned element moved on animation frames, so the
  // canvas is not redrawn while audio plays. Its position is estimated from
  // the start point and the elapsed time.
  const playStart = playback?.start ?? null;
  const playAt = playback?.at ?? null;
  const speed = playback?.speed ?? (duration && duration > 0 ? 1 / duration : 0);
  const repeatAt = playback?.repeatAt ?? null;
  useEffect(() => {
    const head = headRef.current;
    if (!head) return;
    if (playStart === null || playAt === null) {
      head.style.display = "none";
      return;
    }
    head.style.display = "block";
    const place = () => {
      const at = headAt({ start: playStart, at: playAt, speed, ...(repeatAt !== null && { repeatAt }) }, duration);
      head.style.left = `${at * 100}%`;
      return at < 1 || repeatAt !== null;
    };
    place();
    if (!playing || !speed) return;
    let frame = requestAnimationFrame(function tick() {
      if (place()) frame = requestAnimationFrame(tick);
    });
    return () => cancelAnimationFrame(frame);
  }, [playStart, playAt, playing, speed, repeatAt, duration]);

  const { arm: armDrag } = useFileDrag(onDrag);
  const grab = (e: PointerEvent<HTMLElement>) => {
    if (e.button !== 0 || path === null || (e.target as HTMLElement).closest("button")) return;
    armDrag(e, () => [path]);
  };

  const seek = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || !sample) return;
    grab(e);
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0) return;
    const fraction = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
    const { duration, tempo } = sample;
    const snapped = snapping && duration !== null && tempo;
    onPlay(sample.sampleId, snapped ? snap(fraction, duration, tempo.bpm, choice, rect.width) : fraction);
  };

  /** The automatic tempo is no choice, so that it can still follow the name. */
  const correct = (next: number) => {
    const auto = tempo?.auto ?? null;
    if (sample) onCorrectBpm?.(sample.sampleId, auto !== null && isSameBpm(next, auto) ? null : next);
  };

  const tempoButton = (text: string, label: string, factor: number, ref?: Ref<HTMLButtonElement>) => {
    const next = (bpm ?? NaN) * factor;
    const allowed = next >= MIN_BPM && next <= MAX_BPM;
    return (
      <button
        ref={ref}
        type="button"
        className="mini"
        aria-label={label}
        title={label}
        // Not `disabled` at the limits: that would take the keyboard focus away.
        disabled={bpm === null}
        aria-disabled={!allowed}
        onClick={() => allowed && correct(next)}
      >
        {text}
      </button>
    );
  };

  return (
    <div className="waveform">
      <div className="player-row">
        <button
          type="button"
          className="play-button"
          disabled={sample === null}
          onClick={() => (playing ? onPause() : sample && onPlay(sample.sampleId, playback?.start))}
          aria-label={playing ? "Pause" : "Play"}
          title={playing ? "Pause (Space)" : "Play (Space)"}
        >
          <Icon name={playing ? "pause" : "play"} size={20} />
        </button>
        <div className={`player-title${path === null ? "" : " draggable"}`} onPointerDown={grab}>
          <span className="waveform-name" title={sample ? `${sample.relPath}\nDrag it into your DAW` : ""}>
            {path !== null && <Icon name="grip" />}
            {sample ? sample.name : "Select a sample to preview"}
          </span>
          <span className="player-facts">
            {error && (
              <span className="error-text" title={error}>
                {error}
              </span>
            )}
            <Info duration={duration} bars={bars} tempo={tempo} />
            {/* Not among the controls, which must not move under the pointer. */}
            {tempo?.source === "you" && (
              <button
                type="button"
                className="tempo-reset"
                aria-label="Reset tempo"
                title="Back to the automatic tempo"
                onClick={(e) => {
                  // This button goes away.
                  if (document.activeElement === e.currentTarget) halveRef.current?.focus();
                  if (sample) onCorrectBpm?.(sample.sampleId, null);
                }}
              >
                Reset
              </button>
            )}
            {note}
          </span>
        </div>
        <OutputControls playing={playing} sampleId={sampleId} loudness={sample?.loudnessLufs ?? null} />
        <div className="player-controls">
          <span className="control-group timing-controls">
            <span className="tempo-buttons">
              {tempoButton("÷2", "Halve tempo", 0.5, halveRef)}
              <BpmField
                key={sampleId}
                label="Sample BPM"
                title={`The BPM of this sample, ${MIN_BPM} to ${MAX_BPM}. Empty for the automatic one`}
                min={MIN_BPM}
                max={MAX_BPM}
                bpm={bpm}
                onChange={correct}
                onClear={() => sample && onCorrectBpm?.(sample.sampleId, null)}
                disabled={sample === null}
              />
              {tempoButton("×2", "Double tempo", 2)}
            </span>
            <label className="grid-label">
              <span>Grid</span>
              <select
                className="grid-select"
                aria-label="Grid"
                title="Grid"
                value={choice}
                disabled={bars === null}
                onChange={(e) => setChoice(parseGrid(e.target.value))}
              >
                <option value="auto">Auto</option>
                {DIVISIONS.map((d) => (
                  <option key={d} value={d}>
                    1/{d}
                  </option>
                ))}
              </select>
            </label>
            <label className="toggle" title="Play from the nearest grid line">
              <input type="checkbox" checked={snapping} disabled={bars === null} onChange={(e) => setSnapping(e.target.checked)} />
              Snap
            </label>
          </span>
          {children}
        </div>
      </div>
      <div
        ref={trackRef}
        className={`waveform-track${sample ? " seekable" : ""}`}
        style={{ paddingTop: RULER }}
        onPointerDown={seek}
        title={sample ? "Click to play from here, drag to take the sample into your DAW" : undefined}
        data-testid="waveform-track"
      >
        <canvas ref={canvasRef} className="waveform-canvas" />
        <Grid lines={lines} width={width} height={height} />
        {hits.length > 0 && <Hits hits={hits} width={width} height={height} />}
        <div ref={headRef} className="waveform-playhead" style={{ display: "none" }} />
      </div>
    </div>
  );
}
