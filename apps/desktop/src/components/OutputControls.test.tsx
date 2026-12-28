import { mockIPC } from "@tauri-apps/api/mocks";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { gainOf, parseVolume, reach } from "../lib/volume";
import OutputControls from "./OutputControls";

let volumes: number[];
let peaks: number[][];
let kept: Map<string, string>;

beforeEach(() => {
  volumes = [];
  peaks = [];
  kept = new Map();
  vi.stubGlobal("localStorage", { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => kept.set(k, v) });
  mockIPC((cmd, args) => {
    if (cmd === "set_volume") volumes.push((args as { volume: number }).volume);
    if (cmd === "take_peaks") return peaks.shift() ?? [0, 0];
  });
});
afterEach(() => vi.unstubAllGlobals());

const slider = () => screen.getByRole("slider", { name: "Volume" });
const show = (props = {}) => <OutputControls playing={false} sampleId={1} loudness={-9.84} {...props} />;

describe("OutputControls", () => {
  it("sets the volume, mutes, and remembers both", () => {
    const { unmount } = render(show());
    expect(slider()).toHaveValue("100");
    fireEvent.change(slider(), { target: { value: "50" } });
    fireEvent.click(screen.getByRole("button", { name: "Mute" }));
    expect(slider()).toHaveValue("50");
    unmount();
    render(show());
    expect(screen.getByRole("button", { name: "Mute" })).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(screen.getByRole("button", { name: "Mute" }));
    fireEvent.doubleClick(slider());
    expect(volumes).toEqual([1, 0.25, 0, 0, 0.25, 1]);
  });

  it("takes anything it cannot read for full volume", () => {
    for (const stored of [null, "", "loud", "NaN"]) expect(gainOf(parseVolume(stored))).toBe(1);
    expect(parseVolume("900")).toEqual({ level: 100, muted: false });
    expect(parseVolume("0")).toEqual({ level: 0, muted: false });
  });

  it("shows the level while it plays, the highest peak, and the loudness", async () => {
    // The first answer belongs to what played before.
    peaks = [[1, 1], [0.5, 0.25], [0.1, 0.1]];
    const { rerender } = render(show({ playing: true }));
    expect(screen.getByText("−9.8 LUFS")).toBeInTheDocument();
    const peak = screen.getByTestId("level-peak");
    await waitFor(() => expect(peak).toHaveTextContent("−6.0 dB"));
    const [left, right] = [...document.querySelectorAll<HTMLElement>(".level-cover")].map((bar) => Number(bar.style.transform.slice(7, -1)));
    expect(left).toBeGreaterThan(right);
    await waitFor(() => expect(peaks).toEqual([]));
    expect(peak).toHaveTextContent("−6.0 dB");
    rerender(show({ sampleId: 2, loudness: null }));
    expect(peak).toHaveTextContent("– dB");
    expect(screen.getByText("– LUFS")).toBeInTheDocument();
  });

  it("goes from -48 to 0 dB", () => {
    expect([0, 0.001, 1, 3].map(reach)).toEqual([0, 0, 1, 1]);
    expect(reach(10 ** (-24 / 20))).toBeCloseTo(0.5);
  });
});
