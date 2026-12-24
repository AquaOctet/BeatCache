// Waveform (R17): peaks drawn on a canvas for the focused sample, with play
// and stop controls. Clicking the waveform plays from that point, and a
// playhead follows the playback. Over it lies a beat grid, or a scale in
// seconds when the sample has no tempo.

import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent, type Ref } from "react";
import { api, type SampleRow, type Tempo } from "../lib/api";
import { barsOf, DIVISIONS, gridLines, snap, timeLines, wholeBars, type GridChoice, type GridLine } from "../lib/grid";
import { useActiveTheme } from "../lib/theme";

export interface WaveformProps {
  sample: SampleRow | null;
  /** False while the sample's folder is offline; its return loads the peaks
   * again. */
  reachable?: boolean;
  playing: boolean;
  /** Start fraction (0..1) and `performance.now()` time of the current playback. */
  playback?: { start: number; at: number } | null;
  /** `start` is a fraction of the sample's length in 0..1. */
  onPlay: (sampleId: number, start?: number) => void;
  onStop: () => void;
  /** Null goes back to the automatic tempo. */
  onCorrectBpm?: (sampleId: number, bpm: number | null) => void;
}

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

/** A tempo read back from the library can differ in its last digits. */
const isSameBpm = (a: number, b: number) => Math.abs(a - b) <= 1e-6 * b;

/** A number with at most this many decimals, and no trailing zeros. */
const short = (n: number, digits: number) => String(Number(n.toFixed(digits)));

function lengthText(seconds: number): string {
  return `${seconds.toFixed(seconds < 0.1 ? 3 : seconds < 60 ? 2 : 1)} s`;
}

function barsText(bars: number): string | null {
  const text = short(wholeBars(bars), bars < 1 ? 2 : 1);
  return text === "0" ? null : `${text} ${text === "1" ? "bar" : "bars"}`;
}

/** A setting kept between starts, or only for this one without storage. */
function useStored<T>(key: string, parse: (stored: string | null) => T) {
  const [value, setValue] = useState(() => {
    try {
      return parse(localStorage.getItem(key));
    } catch {
      return parse(null);
    }
  });
  const store = (next: T) => {
    setValue(next);
    try {
      localStorage.setItem(key, String(next));
    } catch {
      // Not kept.
    }
  };
  return [value, store] as const;
}

const parseGrid = (stored: string | null): GridChoice => DIVISIONS.find((d) => String(d) === stored) ?? "auto";
const parseSnap = (stored: string | null) => stored !== "false";

const KINDS = ["sub", "beat", "bar"] as const;

const Grid = memo(function Grid({ lines, width }: { lines: GridLine[]; width: number }) {
  return (
    <svg className="waveform-grid" aria-hidden="true">
      {KINDS.map((kind) => {
        const d = lines
          .filter((l) => l.kind === kind)
          // Labelled lines reach into the ruler.
          .map((l) => `M${(l.at * width + 0.5).toFixed(2)} ${l.label ? 0 : RULER}V${RULER + HEIGHT}`)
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

function Info({ duration, bars, tempo }: { duration: number | null; bars: number | null; tempo: Tempo | null }) {
  const length = duration !== null && Number.isFinite(duration) && duration > 0 ? lengthText(duration) : null;
  const text = [length, bars && barsText(bars), tempo && `${short(tempo.bpm, 1)} BPM`].filter(Boolean).join(" · ");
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
  onStop,
  onCorrectBpm,
}: WaveformProps) {
  const trackRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const halveRef = useRef<HTMLButtonElement>(null);
  const headRef = useRef<HTMLDivElement>(null);
  const [peaks, setPeaks] = useState<[number, number][] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [width, setWidth] = useState(0);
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
    const measure = () => setWidth(track.clientWidth);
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
    const canvas = canvasRef.current;
    if (!canvas) return;
    const width = Math.max(1, canvas.clientWidth);
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.floor(width * dpr);
    canvas.height = Math.floor(HEIGHT * dpr);
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, width, HEIGHT);
    if (!peaks || peaks.length === 0) return;
    const mid = HEIGHT / 2;
    ctx.fillStyle = getComputedStyle(canvas).getPropertyValue(playing ? "--waveform-playing" : "--waveform").trim();
    const step = width / peaks.length;
    for (let i = 0; i < peaks.length; i++) {
      const [min, max] = peaks[i];
      const top = mid - Math.max(0, max) * mid;
      const bottom = mid - Math.min(0, min) * mid;
      ctx.fillRect(i * step, top, Math.max(1, step), Math.max(1, bottom - top));
    }
  }, [peaks, playing, theme, width]);

  // The playhead is a positioned element moved on animation frames, so the
  // canvas is not redrawn while audio plays. Its position is estimated from
  // the start point and the elapsed time.
  const playStart = playback?.start ?? null;
  const playAt = playback?.at ?? null;
  useEffect(() => {
    const head = headRef.current;
    if (!head) return;
    if (playStart === null || playAt === null) {
      head.style.display = "none";
      return;
    }
    head.style.display = "block";
    const place = () => {
      const elapsed = (performance.now() - playAt) / 1000;
      const at = duration && duration > 0 ? playStart + elapsed / duration : playStart;
      head.style.left = `${Math.min(1, Math.max(0, at)) * 100}%`;
      return at < 1;
    };
    place();
    if (!playing || !duration) return;
    let frame = requestAnimationFrame(function tick() {
      if (place()) frame = requestAnimationFrame(tick);
    });
    return () => cancelAnimationFrame(frame);
  }, [playStart, playAt, playing, duration]);

  const seek = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || !sample) return;
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0) return;
    const fraction = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
    const { duration, tempo } = sample;
    const snapped = snapping && duration !== null && tempo;
    onPlay(sample.sampleId, snapped ? snap(fraction, duration, tempo.bpm, choice, rect.width) : fraction);
  };

  const tempoButton = (text: string, label: string, factor: number, ref?: Ref<HTMLButtonElement>) => {
    const next = (bpm ?? NaN) * factor;
    const allowed = next >= MIN_BPM && next <= MAX_BPM;
    const auto = tempo?.auto ?? null;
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
        onClick={() => {
          if (sample && allowed) onCorrectBpm?.(sample.sampleId, auto !== null && isSameBpm(next, auto) ? null : next);
        }}
      >
        {text}
      </button>
    );
  };

  return (
    <div className="waveform">
      <div className="waveform-controls">
        <button type="button" disabled={sample === null} onClick={() => sample && onPlay(sample.sampleId)} aria-label="Play">
          ▶<span className="wide-only"> Play</span>
        </button>
        <button type="button" disabled={!playing} onClick={onStop} aria-label="Stop">
          ■<span className="wide-only"> Stop</span>
        </button>
        <span className="waveform-name" title={sample?.relPath ?? ""}>
          {sample ? sample.name : "Select a sample to preview"}
        </span>
        {error && (
          <span className="error-text" title={error}>
            {error}
          </span>
        )}
        <Info duration={duration} bars={bars} tempo={tempo} />
        <span className="timing-controls">
          {/* Left of the others, which must not move under the pointer. */}
          {tempo?.source === "you" && (
            <button
              type="button"
              className="mini"
              aria-label="Reset tempo"
              title="Back to the automatic tempo"
              onClick={(e) => {
                // This button goes away.
                if (document.activeElement === e.currentTarget) halveRef.current?.focus();
                if (sample) onCorrectBpm?.(sample.sampleId, null);
              }}
            >
              <span className="reset-text">Reset</span>
              <span className="reset-icon">↺</span>
            </button>
          )}
          <span className="tempo-buttons">
            {tempoButton("÷2", "Halve tempo", 0.5, halveRef)}
            {tempoButton("×2", "Double tempo", 2)}
          </span>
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
          <label className="toggle" title="Play from the nearest grid line">
            <input type="checkbox" checked={snapping} disabled={bars === null} onChange={(e) => setSnapping(e.target.checked)} />
            Snap
          </label>
        </span>
      </div>
      <div
        ref={trackRef}
        className={`waveform-track${sample ? " seekable" : ""}`}
        style={{ paddingTop: RULER }}
        onPointerDown={seek}
        title={sample ? "Click to play from here" : undefined}
        data-testid="waveform-track"
      >
        <canvas ref={canvasRef} className="waveform-canvas" style={{ height: HEIGHT }} />
        <Grid lines={lines} width={width} />
        <div ref={headRef} className="waveform-playhead" style={{ display: "none" }} />
      </div>
    </div>
  );
}
