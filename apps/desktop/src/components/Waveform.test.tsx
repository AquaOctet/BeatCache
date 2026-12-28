import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.resolve([])),
  Channel: class {
    onmessage: unknown = null;
  },
}));

import Waveform from "./Waveform";
import type { SampleRow, Tempo } from "../lib/api";

const sample: SampleRow = {
  sampleId: 7,
  rootId: 1,
  relPath: "Loops/break.wav",
  name: "break.wav",
  state: "analyzed",
  category: "loop",
  duration: 4,
  key: null,
  loudnessLufs: -12,
  brightness: 2400,
  isLoop: true,
  tempo: null,
};

function track() {
  const el = screen.getByTestId("waveform-track");
  el.getBoundingClientRect = () => ({ left: 100, top: 0, width: 400, height: 96, right: 500, bottom: 96, x: 100, y: 0, toJSON: () => ({}) });
  return el;
}

describe("Waveform", () => {
  it("plays from the clicked position as a fraction of the sample", () => {
    const onPlay = vi.fn();
    render(<Waveform sample={sample} playing={false} onPlay={onPlay} onPause={() => {}} />);
    fireEvent.pointerDown(track(), { button: 0, clientX: 300 });
    expect(onPlay).toHaveBeenCalledWith(7, 0.5);
    // Clicks outside the track clamp to its ends.
    fireEvent.pointerDown(track(), { button: 0, clientX: 900 });
    expect(onPlay).toHaveBeenLastCalledWith(7, 1);
    // The play button still starts from the beginning.
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(onPlay).toHaveBeenLastCalledWith(7, undefined);
  });

  it("ignores clicks when no sample is focused", () => {
    const onPlay = vi.fn();
    render(<Waveform sample={null} playing={false} onPlay={onPlay} onPause={() => {}} />);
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
        onPause={() => {}}
      />,
    );
    const head = container.querySelector(".waveform-playhead") as HTMLElement;
    expect(head.style.display).toBe("block");
    // A few milliseconds of a four-second sample have elapsed by now.
    expect(parseFloat(head.style.left)).toBeGreaterThanOrEqual(25);
    expect(parseFloat(head.style.left)).toBeLessThan(27);
  });
});

describe("timing grid", () => {
  const loop = (tempo: Partial<Tempo> | null = {}, duration: number | null = 4): SampleRow => ({
    ...sample,
    duration,
    tempo: tempo && { bpm: 120, source: "name", auto: 120, autoSource: "name", ...tempo },
  });
  let width = 800;
  let resized: (() => void)[] = [];
  beforeEach(() => {
    const stored = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => stored.set(key, value),
    });
    width = 800;
    resized = [];
    vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(() => width);
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private callback: () => void) {}
        observe() {
          resized.push(this.callback);
        }
        disconnect() {
          resized = resized.filter((r) => r !== this.callback);
        }
      },
    );
  });
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  const show = (row: SampleRow | null, props = {}) => {
    const all = { playing: false, onPlay: vi.fn(), onPause: vi.fn(), onCorrectBpm: vi.fn(), ...props };
    const view = render(<Waveform sample={row} {...all} />);
    return { ...all, ...view, change: (next: SampleRow) => view.rerender(<Waveform sample={next} {...all} />) };
  };
  const info = () => document.querySelector(".waveform-info")?.textContent;
  const lines = (kind: string) => (document.querySelector(`.grid-${kind}`)?.getAttribute("d") ?? "").split("M").length - 1;
  const labels = () => [...document.querySelectorAll(".waveform-grid text")].map((t) => t.textContent);
  const button = (name: string) => screen.getByRole("button", { name });
  const menu = () => screen.getByRole("combobox", { name: "Grid" });
  const snapBox = () => screen.getByRole("checkbox", { name: "Snap" });

  it.each([
    [loop({ bpm: 130, source: "name" }, 3.692), "3.69 s · 2 bars · 130 BPM (from name)"],
    [loop({ source: "folder" }, 2), "2.00 s · 1 bar · 120 BPM (from folder)"],
    [loop({ bpm: 130.0108, source: "length" }, 3.692), "3.69 s · 2 bars · 130 BPM (from length)"],
    [loop({ bpm: 92.5, source: "you" }, 1.2973), "1.30 s · 0.5 bars · 92.5 BPM (set by you)"],
    // Within the 1% the engine allows.
    [loop({}, 64.5), "64.5 s · 32 bars · 120 BPM (from name)"],
    [loop({}, 5), "5.00 s · 2.5 bars · 120 BPM (from name)"],
    [loop({}, null), "120 BPM (from name)"],
    [loop(null, 0.45), "0.45 s"],
    [loop(null, 0.012), "0.012 s"],
    [loop(null, null), ""],
    [loop(null, NaN), ""],
    [null, ""],
  ])("tells length, bars and tempo: case %#", (row, text) => {
    show(row);
    expect(info()).toBe(text);
  });

  it("halves and doubles the tempo, and goes back to the automatic one", () => {
    const { onCorrectBpm, change } = show(loop());
    expect(screen.queryByRole("button", { name: "Reset tempo" })).toBeNull();
    fireEvent.click(button("Halve tempo"));
    expect(onCorrectBpm).toHaveBeenLastCalledWith(7, 60);
    fireEvent.click(button("Double tempo"));
    expect(onCorrectBpm).toHaveBeenLastCalledWith(7, 240);

    change(loop({ bpm: 60, source: "you" }));
    fireEvent.click(button("Double tempo"));
    expect(onCorrectBpm).toHaveBeenLastCalledWith(7, null);
    fireEvent.click(button("Halve tempo"));
    expect(onCorrectBpm).toHaveBeenLastCalledWith(7, 30);
    fireEvent.click(button("Reset tempo"));
    expect(onCorrectBpm).toHaveBeenLastCalledWith(7, null);
  });

  it("offers no tempo outside 20 to 500 BPM", () => {
    const { change, onCorrectBpm } = show(loop({ bpm: 39 }));
    const offered = (name: string) => {
      onCorrectBpm.mockClear();
      fireEvent.click(button(name));
      expect(button(name)).toHaveAttribute("aria-disabled", String(!onCorrectBpm.mock.calls.length));
      return onCorrectBpm.mock.calls.length === 1;
    };
    expect([offered("Halve tempo"), offered("Double tempo")]).toEqual([false, true]);
    change(loop({ bpm: 251 }));
    expect([offered("Halve tempo"), offered("Double tempo")]).toEqual([true, false]);
    change(loop({ bpm: 40 }));
    expect(offered("Halve tempo")).toBe(true);
    change(loop({ bpm: 250 }));
    expect(offered("Double tempo")).toBe(true);
  });

  it("goes back to the automatic tempo although a stored one came back a bit different", () => {
    const auto = 130.0108342361863;
    const { onCorrectBpm, change } = show(loop({ bpm: auto * 2 * (1 + 2 ** -52), source: "you", auto }));
    fireEvent.click(button("Halve tempo"));
    expect(onCorrectBpm).toHaveBeenLastCalledWith(7, null);
    change(loop({ bpm: 65.05, source: "you", auto: 130 }));
    fireEvent.click(button("Double tempo"));
    expect(onCorrectBpm).toHaveBeenLastCalledWith(7, 130.1);
  });

  it("keeps the keyboard focus after Reset and at the limits", () => {
    const { change } = show(loop({ bpm: 130, source: "you", auto: 260 }));
    button("Double tempo").focus();
    change(loop({ bpm: 260, source: "name", auto: 260 }));
    expect(button("Double tempo")).toHaveFocus();

    change(loop({ bpm: 60, source: "you" }));
    button("Reset tempo").focus();
    fireEvent.click(button("Reset tempo"));
    change(loop());
    expect(button("Halve tempo")).toHaveFocus();
  });

  it("leaves out a number that would not fit at the right edge", () => {
    width = 100;
    show(loop({}, 4.25));
    fireEvent.change(menu(), { target: { value: "1" } });
    expect(lines("bar")).toBe(3);
    expect(labels()).toEqual(["1", "2"]);
  });

  it("draws the chosen grid and keeps the choice", () => {
    const { unmount } = show(loop());
    expect(menu()).toHaveValue("auto");
    expect([...menu().querySelectorAll("option")].map((o) => o.textContent)).toEqual(["Auto", "1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"]);
    expect([lines("bar"), lines("beat"), lines("sub")]).toEqual([2, 6, 56]);
    expect(labels()).toEqual(["1", "2"]);
    fireEvent.change(menu(), { target: { value: "8" } });
    expect([lines("bar"), lines("beat"), lines("sub")]).toEqual([2, 6, 8]);
    fireEvent.click(snapBox());
    unmount();
    show(loop());
    expect(menu()).toHaveValue("8");
    expect(snapBox()).not.toBeChecked();
  });

  it("starts from the defaults when the stored choice is unknown", () => {
    localStorage.setItem("player.grid", "7");
    localStorage.setItem("player.snap", "what");
    show(loop());
    expect(menu()).toHaveValue("auto");
    expect(snapBox()).toBeChecked();
  });

  it("works without storage", () => {
    const denied = () => {
      throw new Error("denied");
    };
    vi.stubGlobal("localStorage", { getItem: denied, setItem: denied });
    show(loop());
    fireEvent.change(menu(), { target: { value: "4" } });
    fireEvent.click(snapBox());
    expect(menu()).toHaveValue("4");
    expect(snapBox()).not.toBeChecked();
  });

  it("plays from the nearest line, or from the click with Snap off", () => {
    const { onPlay } = show(loop());
    fireEvent.change(menu(), { target: { value: "4" } });
    fireEvent.pointerDown(track(), { button: 0, clientX: 215 });
    expect(onPlay).toHaveBeenLastCalledWith(7, 0.25);
    fireEvent.pointerDown(track(), { button: 0, clientX: 500 });
    expect(onPlay).toHaveBeenLastCalledWith(7, 0.875);
    fireEvent.click(snapBox());
    fireEvent.pointerDown(track(), { button: 0, clientX: 220 });
    expect(onPlay).toHaveBeenLastCalledWith(7, 0.3);
  });

  it("shows seconds, without snapping, when there is no tempo", () => {
    const { onPlay } = show(loop(null, 0.45));
    expect(labels()).toEqual(["0 s", "0.05 s", "0.1 s", "0.15 s", "0.2 s", "0.25 s", "0.3 s", "0.35 s", "0.4 s"]);
    for (const control of [button("Halve tempo"), button("Double tempo"), menu(), snapBox()]) expect(control).toBeDisabled();
    fireEvent.pointerDown(track(), { button: 0, clientX: 220 });
    expect(onPlay).toHaveBeenLastCalledWith(7, 0.3);
  });

  it("draws nothing without a length", () => {
    show(loop({}, null));
    expect(document.querySelectorAll(".waveform-grid path, .waveform-grid text")).toHaveLength(0);
    expect(menu()).toBeDisabled();
    expect(button("Halve tempo")).toBeEnabled();
  });

  it("draws again when the width changes", () => {
    const { unmount } = show(loop());
    expect(lines("sub")).toBe(56);
    width = 200;
    act(() => resized.forEach((r) => r()));
    expect(lines("sub")).toBe(8);
    unmount();
    expect(resized).toEqual([]);
  });

  it("moves the playhead at the speed heard, and starts over where the loop does", () => {
    const now = vi.spyOn(performance, "now").mockReturnValue(1000);
    const left = (playback: object, elapsed: number) => {
      now.mockReturnValue(1000 + elapsed * 1000);
      const { container, unmount } = show(loop(), { playing: false, playback: { start: 0.5, at: 1000, ...playback } });
      const at = parseFloat((container.querySelector(".waveform-playhead") as HTMLElement).style.left);
      unmount();
      return at;
    };
    expect(left({ speed: 0.5 }, 0.5)).toBeCloseTo(75);
    expect(left({ speed: 0.5 }, 3)).toBeCloseTo(100);
    expect(left({ speed: 0.5, repeatAt: 1 }, 1.5)).toBeCloseTo(25);
    // Ten minutes later it is still in step.
    expect(left({ speed: 0.5, repeatAt: 1 }, 600.5)).toBeCloseTo(75);
    expect(left({ speed: 0.5, repeatAt: 0.8 }, 1)).toBeCloseTo(20);
    // Not started yet.
    expect(left({ speed: 0 }, 3)).toBeCloseTo(50);
    now.mockRestore();
  });

  it("does not draw again while the playhead moves", () => {
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal("requestAnimationFrame", (f: FrameRequestCallback) => frames.push(f));
    vi.stubGlobal("cancelAnimationFrame", () => {});
    const { container } = show(loop(), { playing: true, playback: { start: 0, at: performance.now() } });
    const changed: MutationRecord[] = [];
    const seen = new MutationObserver(() => {});
    seen.observe(container, { subtree: true, childList: true, attributes: true, characterData: true });
    for (let i = 0; i < 5; i++) frames.shift()?.(0);
    changed.push(...seen.takeRecords());
    seen.disconnect();
    expect(changed.length).toBeGreaterThan(0);
    expect(changed.every((c) => (c.target as Element).className === "waveform-playhead")).toBe(true);
  });
});
