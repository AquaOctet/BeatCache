import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.resolve([])),
  Channel: class {
    onmessage: unknown = null;
  },
}));

import Waveform from "./Waveform";
import type { SampleRow } from "../lib/api";

const sample: SampleRow = {
  sampleId: 7,
  rootId: 1,
  relPath: "Loops/break.wav",
  name: "break.wav",
  state: "analyzed",
  category: "loop",
  duration: 4,
  bpm: 120,
  key: null,
  loudnessLufs: -12,
  brightness: 2400,
  isLoop: true,
};

function track() {
  const el = screen.getByTestId("waveform-track");
  el.getBoundingClientRect = () => ({ left: 100, top: 0, width: 400, height: 96, right: 500, bottom: 96, x: 100, y: 0, toJSON: () => ({}) });
  return el;
}

describe("Waveform", () => {
  it("plays from the clicked position as a fraction of the sample", () => {
    const onPlay = vi.fn();
    render(<Waveform sample={sample} playing={false} onPlay={onPlay} onStop={() => {}} />);
    fireEvent.pointerDown(track(), { button: 0, clientX: 300 });
    expect(onPlay).toHaveBeenCalledWith(7, 0.5);
    // Clicks outside the track clamp to its ends.
    fireEvent.pointerDown(track(), { button: 0, clientX: 900 });
    expect(onPlay).toHaveBeenLastCalledWith(7, 1);
    // The play button still starts from the beginning.
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(onPlay).toHaveBeenLastCalledWith(7);
  });

  it("ignores clicks when no sample is focused", () => {
    const onPlay = vi.fn();
    render(<Waveform sample={null} playing={false} onPlay={onPlay} onStop={() => {}} />);
    fireEvent.pointerDown(track(), { button: 0, clientX: 300 });
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("places the playhead from the start point of the current playback", () => {
    const { container } = render(
      <Waveform
        sample={sample}
        playing={false}
        playback={{ start: 0.25, at: performance.now() }}
        onPlay={() => {}}
        onStop={() => {}}
      />,
    );
    const head = container.querySelector(".waveform-playhead") as HTMLElement;
    expect(head.style.display).toBe("block");
    // A few milliseconds of a four-second sample have elapsed by now.
    expect(parseFloat(head.style.left)).toBeGreaterThanOrEqual(25);
    expect(parseFloat(head.style.left)).toBeLessThan(27);
  });
});
