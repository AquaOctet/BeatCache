// Waveform (R17): peaks drawn on a canvas for the focused sample, with play
// and stop controls.

import { useEffect, useRef, useState } from "react";
import { api, type SampleRow } from "../lib/api";

export interface WaveformProps {
  sample: SampleRow | null;
  playing: boolean;
  onPlay: (sampleId: number) => void;
  onStop: () => void;
}

const HEIGHT = 96;

export default function Waveform({ sample, playing, onPlay, onStop }: WaveformProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [peaks, setPeaks] = useState<[number, number][] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const sampleId = sample?.sampleId ?? null;
  useEffect(() => {
    setPeaks(null);
    setError(null);
    if (sampleId === null) return;
    let live = true;
    const width = Math.max(200, Math.floor(canvasRef.current?.clientWidth ?? 800));
    api
      .peaks(sampleId, width)
      .then((p) => live && setPeaks(p))
      .catch((e) => live && setError(String(e)));
    return () => {
      live = false;
    };
  }, [sampleId]);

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
    ctx.fillStyle = playing ? "#4c8bf5" : "#7a8899";
    const step = width / peaks.length;
    for (let i = 0; i < peaks.length; i++) {
      const [min, max] = peaks[i];
      const top = mid - Math.max(0, max) * mid;
      const bottom = mid - Math.min(0, min) * mid;
      ctx.fillRect(i * step, top, Math.max(1, step), Math.max(1, bottom - top));
    }
  }, [peaks, playing]);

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
      <canvas ref={canvasRef} className="waveform-canvas" style={{ height: HEIGHT }} />
    </div>
  );
}
