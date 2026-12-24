// Waveform (R17): peaks drawn on a canvas for the focused sample, with play
// and stop controls. Clicking the waveform plays from that point, and a
// playhead follows the playback.

import { useEffect, useRef, useState, type PointerEvent } from "react";
import { api, type SampleRow } from "../lib/api";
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
}

const HEIGHT = 96;
/** Quiet time before decoding peaks, so stepping through a list with the
 * arrow keys does not decode every sample passed on the way. */
const PEAKS_SETTLE_MS = 120;

export default function Waveform({ sample, reachable = true, playing, playback = null, onPlay, onStop }: WaveformProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const headRef = useRef<HTMLDivElement>(null);
  const [peaks, setPeaks] = useState<[number, number][] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const theme = useActiveTheme();
  const sampleId = sample?.sampleId ?? null;
  const duration = sample?.duration ?? null;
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
  }, [peaks, playing, theme]);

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
    onPlay(sample.sampleId, fraction);
  };

  return (
    <div className="waveform">
      <div className="waveform-controls">
        <button type="button" disabled={sample === null} onClick={() => sample && onPlay(sample.sampleId)} aria-label="Play">
          ▶ Play
        </button>
        <button type="button" disabled={!playing} onClick={onStop} aria-label="Stop">
          ■ Stop
        </button>
        <span className="waveform-name" title={sample?.relPath ?? ""}>
          {sample ? sample.name : "Select a sample to preview"}
        </span>
        {error && <span className="error-text">{error}</span>}
      </div>
      <div
        className={`waveform-track${sample ? " seekable" : ""}`}
        onPointerDown={seek}
        title={sample ? "Click to play from here" : undefined}
        data-testid="waveform-track"
      >
        <canvas ref={canvasRef} className="waveform-canvas" style={{ height: HEIGHT }} />
        <div ref={headRef} className="waveform-playhead" style={{ display: "none" }} />
      </div>
    </div>
  );
}
