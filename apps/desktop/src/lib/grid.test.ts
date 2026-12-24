import { describe, expect, it } from "vitest";
import { gridLines, snap, timeLines, type Division, type GridLine } from "./grid";

const count = (lines: GridLine[], kind: GridLine["kind"]) => lines.filter((l) => l.kind === kind).length;
/** Smallest distance between two lines, in pixels. */
const gap = (lines: GridLine[], width: number) =>
  Math.min(...lines.slice(1).map((l, i) => (l.at - lines[i].at) * width));
const DIVISIONS: Division[] = [1, 2, 4, 8, 16, 32, 64];
const BAD = [NaN, 0, -1, Infinity, null as unknown as number, undefined as unknown as number];

describe("gridLines", () => {
  it("draws two bars of four beats for 4 s at 120 BPM", () => {
    const lines = gridLines(4, 120, 4, 800);
    expect(lines.map((l) => l.at)).toEqual([0, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875]);
    expect(lines.map((l) => l.kind)).toEqual(["bar", "beat", "beat", "beat", "bar", "beat", "beat", "beat"]);
    expect(lines.filter((l) => l.label).map((l) => [l.at, l.label])).toEqual([[0, "1"], [0.5, "2"]]);
  });

  it.each(DIVISIONS)("draws 1/%i as that many lines a bar", (division) => {
    const lines = gridLines(4, 120, division, 4000);
    expect(lines).toHaveLength(2 * division);
    expect(count(lines, "bar")).toBe(2);
    expect(count(lines, "bar") + count(lines, "beat")).toBe(2 * Math.min(4, division));
  });

  it("picks the finest value with lines at least 12 px apart for Auto", () => {
    expect(gridLines(4, 120, "auto", 16 * 2 * 12)).toHaveLength(32);
    expect(gridLines(4, 120, "auto", 16 * 2 * 12 - 1)).toHaveLength(16);
    expect(gridLines(4, 120, "auto", 100_000)).toHaveLength(128);
  });

  it("keeps 12 px for Auto also when only bars are left", () => {
    // 100 bars.
    const lines = gridLines(200, 120, "auto", 800);
    expect(lines).toHaveLength(50);
    expect(gap(lines, 800)).toBeGreaterThanOrEqual(12);
  });

  it("draws a too dense choice at the next coarser value", () => {
    expect(gridLines(4, 120, 64, 128 * 4)).toHaveLength(128);
    expect(gridLines(4, 120, 64, 128 * 4 - 1)).toHaveLength(64);
  });

  it("draws every 2nd, 4th, ... bar when even bars are too dense", () => {
    // 100 bars of 2 s.
    const lines = gridLines(200, 120, 4, 110);
    expect(lines).toHaveLength(25);
    expect(count(lines, "bar")).toBe(25);
    expect(lines[1].at).toBeCloseTo(0.04);
    expect(lines[0].label).toBe("1");
    expect(lines.slice(1).every((l) => l.label === undefined || (Number(l.label) - 1) % 4 === 0)).toBe(true);
  });

  it("numbers bars only where there is room", () => {
    const labelled = gridLines(200, 120, "auto", 800).filter((l) => l.label);
    expect(labelled.length).toBeGreaterThan(5);
    expect(gap(labelled, 800)).toBeGreaterThanOrEqual(24);
  });

  it("draws no line at the end of a loop that is a hair too long", () => {
    expect(gridLines(4.0004, 120, 4, 800)).toHaveLength(8);
    expect(gridLines(4.03, 120, 1, 800)).toHaveLength(2);
    // Half a beat more is not the end of the loop.
    expect(gridLines(4.25, 120, 4, 800)).toHaveLength(9);
  });

  // The engine takes such files for whole bars.
  describe.each([16, 32])("%i bars with a tail", (bars) => {
    describe.each([1.003, 1.008, 1])("times %d", (longer) => {
      const duration = bars * 2 * longer;
      it.each([4, 16, 64, "auto"] as const)("has no line and no snap target after them at %s", (choice) => {
        for (const width of [200, 900, 100_000]) {
          const end = 1 / longer;
          const lines = gridLines(duration, 120, choice, width);
          expect(lines.at(-1)?.at).toBeLessThan(end - 1e-6);
          const last = snap(1, duration, 120, choice, width);
          expect(last).toBeLessThan(end - 1e-6);
          expect(last).toBeGreaterThanOrEqual((lines.at(-1)?.at ?? 1) - 1e-9);
        }
        const all = choice === "auto" ? 64 : choice;
        expect(gridLines(duration, 120, choice, 100_000)).toHaveLength(bars * all);
      });
    });
  });

  it("stays bounded for an hour at 1/64", () => {
    for (const width of [1, 50, 333, 800, 2000]) {
      const lines = gridLines(3600, 174, 64, width);
      expect(lines.length).toBeGreaterThan(0);
      expect(lines.length).toBeLessThan(width / 4 + 2);
    }
  });

  it("draws nothing for bad input", () => {
    for (const bad of BAD) {
      expect(gridLines(bad, 120, 4, 800)).toEqual([]);
      expect(gridLines(4, bad, 4, 800)).toEqual([]);
      expect(gridLines(4, 120, "auto", bad)).toEqual([]);
    }
    expect(gridLines(1e300, 1e300, 64, 800)).toEqual([]);
    expect(gridLines(1e300, 120, 64, 800).length).toBeLessThan(202);
  });
});

describe("timeLines", () => {
  it.each([
    [4, 800, ["0 s", "0.5 s", "1 s", "1.5 s", "2 s", "2.5 s", "3 s", "3.5 s"]],
    [0.45, 600, ["0 s", "0.05 s", "0.1 s", "0.15 s", "0.2 s", "0.25 s", "0.3 s", "0.35 s", "0.4 s"]],
    [90, 400, ["0 s", "20 s", "40 s", "60 s", "80 s"]],
  ])("labels %d s across %d px", (duration, width, labels) => {
    const lines = timeLines(duration, width);
    expect(lines.map((l) => l.label)).toEqual(labels);
    expect(gap(lines, width)).toBeGreaterThanOrEqual(60 - 1e-6);
  });

  it("is bounded and safe", () => {
    expect(timeLines(1e6, 1000).length).toBeLessThan(18);
    expect(timeLines(0.0001, 1000).length).toBeLessThan(18);
    for (const extreme of [1e-300, 1e300, 1e308]) expect(timeLines(extreme, 800).length).toBeLessThan(18);
    for (const bad of BAD) {
      expect(timeLines(bad, 800)).toEqual([]);
      expect(timeLines(4, bad)).toEqual([]);
    }
  });
});

describe("snap", () => {
  it("goes to the nearest line", () => {
    expect(snap(0.3, 4, 120, 4, 800)).toBe(0.25);
    expect(snap(0.32, 4, 120, 4, 800)).toBe(0.375);
    expect(snap(0.3, 4, 120, 1, 800)).toBe(0.5);
    expect(snap(0, 4, 120, 4, 800)).toBe(0);
  });

  it("uses the chosen value also when fewer lines are drawn", () => {
    expect(gridLines(4, 120, 64, 100)).toHaveLength(16);
    expect(snap(3.2 / 128, 4, 120, 64, 100)).toBe(3 / 128);
  });

  it("uses what Auto draws", () => {
    // 1/8 at this width.
    expect(snap(0.07, 4, 120, "auto", 200)).toBe(0.0625);
  });

  it("uses only the bars Auto draws in a long file", () => {
    // 100 bars, every 2nd drawn.
    const drawn = gridLines(200, 120, "auto", 800).map((l) => l.at);
    expect(snap(0.0101, 200, 120, "auto", 800)).toBeCloseTo(0.02);
    for (let x = 0; x <= 1; x += 0.0137) expect(drawn).toContain(snap(x, 200, 120, "auto", 800));
  });

  it("never returns the end", () => {
    expect(snap(1, 4, 120, 4, 800)).toBe(0.875);
    expect(snap(1, 4.0004, 120, 4, 800)).toBeLessThan(0.9);
    // Shorter than one step: only the start is left.
    expect(snap(1, 0.1, 120, 1, 800)).toBe(0);
  });

  it("changes nothing for bad input", () => {
    for (const bad of BAD) {
      expect(snap(0.3, bad, 120, 4, 800)).toBe(0.3);
      expect(snap(0.3, 4, bad, 4, 800)).toBe(0.3);
      expect(snap(0.3, 4, 120, "auto", bad)).toBe(0.3);
    }
  });
});
