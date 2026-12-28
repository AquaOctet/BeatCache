// The preview volume, a level meter for what is playing, and the loudness of
// the shown sample. The meter shows the sample itself, whatever the volume, so
// that samples can be compared.

import { memo, useEffect, useRef } from "react";
import { api } from "../lib/api";
import { FLOOR_DB, gainOf, parseVolume, reach, toDb, volumeText, type Volume } from "../lib/volume";
import { useStored } from "../lib/useStored";
import Icon from "./Icon";

const POLL_MS = 40;
/** How far the bars fall in a second, as a share of the meter. */
const FALL = 0.9;

const db = (value: number) => value.toFixed(1).replace("-", "−");

function Meter({ playing, sampleId }: { playing: boolean; sampleId: number | null }) {
  const bars = [useRef<HTMLDivElement>(null), useRef<HTMLDivElement>(null)];
  const text = useRef<HTMLSpanElement>(null);
  const shown = useRef([0, 0]);
  const highest = useRef(0);

  const write = () => {
    const peak = highest.current;
    if (text.current) {
      text.current.textContent = peak > 0 ? `${db(Math.max(toDb(peak), -99))} dB` : "– dB";
      text.current.classList.toggle("over", peak > 1);
    }
  };

  useEffect(() => {
    highest.current = 0;
    write();
  }, [sampleId]);

  // Moved without rendering, like the playhead.
  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let last = performance.now();
    const step = async () => {
      let peaks: number[] = [0, 0];
      if (playing) peaks = await api.takePeaks().catch(() => [0, 0]);
      if (!live) return;
      const now = performance.now();
      const fall = ((now - last) / 1000) * FALL;
      last = now;
      shown.current = shown.current.map((was, side) => Math.max(reach(peaks[side]), was - fall, 0));
      bars.forEach((bar, side) => {
        if (bar.current) bar.current.style.transform = `scaleX(${shown.current[side]})`;
      });
      const peak = Math.max(...peaks);
      if (peak > highest.current) {
        highest.current = peak;
        write();
      }
      if (playing || shown.current.some((level) => level > 0)) timer = setTimeout(step, POLL_MS);
    };
    // What was measured before belongs to another sample.
    const start = async () => {
      if (playing) await api.takePeaks().catch(() => {});
      if (live) await step();
    };
    void start();
    return () => {
      live = false;
      clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [playing, sampleId]);

  return (
    <span className="level" title={`Level of the sample, left and right, from ${FLOOR_DB} to 0 dB, and its highest peak so far. The volume does not change it`}>
      <span className="level-bars" aria-hidden="true">
        {bars.map((bar, side) => (
          <span key={side} className="level-bar">
            <span ref={bar} className="level-cover" />
          </span>
        ))}
      </span>
      <span ref={text} className="level-peak" data-testid="level-peak" />
    </span>
  );
}

export interface OutputControlsProps {
  playing: boolean;
  sampleId: number | null;
  /** In LUFS; null when it is not known. */
  loudness: number | null;
}

export default memo(function OutputControls({ playing, sampleId, loudness }: OutputControlsProps) {
  const [stored, store] = useStored("player.volume", (s) => volumeText(parseVolume(s)));
  const volume = parseVolume(stored);
  const set = (next: Volume) => store(volumeText(next));
  const gain = gainOf(volume);
  useEffect(() => {
    api.setVolume(gain).catch(() => {});
  }, [gain]);
  const silent = gain === 0;

  return (
    <span className="control-group output-controls">
      <button
        type="button"
        className="mute"
        aria-label="Mute"
        aria-pressed={volume.muted}
        title={volume.muted ? "Unmute" : "Mute"}
        onClick={() => set({ ...volume, muted: !volume.muted })}
      >
        <Icon name={silent ? "muted" : "volume"} size={18} />
      </button>
      <input
        type="range"
        className="volume"
        aria-label="Volume"
        title={`Volume ${volume.level}%, for listening only. Double-click for 100%`}
        min={0}
        max={100}
        value={volume.level}
        onChange={(e) => set({ level: Number(e.target.value), muted: false })}
        onDoubleClick={() => set({ level: 100, muted: false })}
      />
      <Meter playing={playing} sampleId={sampleId} />
      <span className="loudness" title="Loudness of the whole sample">
        {loudness === null ? "–" : db(loudness)} LUFS
      </span>
    </span>
  );
});
