import { describe, expect, it } from "vitest";
import type { SampleRow } from "./api";
import { describeChange, dragAs, heardAs, loopTempo, parseProjectBpm, type Project } from "./project";

const on: Project = { bpm: 128, on: true, mode: "repitch", repeat: false, quantize: { on: false, to: "1/16", strength: 100 } };
const loop = {
  sampleId: 1,
  isLoop: true,
  tempo: { bpm: 130, source: "name", auto: 130, autoSource: "name" },
} as SampleRow;

describe("the project's tempo", () => {
  it.each([
    ["128", 128],
    [" 128,5 ", 128.5],
    ["128.", 128],
    ["99.999", 100],
    ["40", 40],
    ["250", 250],
    ["39.9", null],
    ["251", null],
    ["", null],
    ["12x", null],
    ["1e2", null],
    ["Infinity", null],
  ])("reads %j as %s", (text, bpm) => expect(parseProjectBpm(text)).toBe(bpm));

  it("changes everything with a BPM, and only when it is on", () => {
    expect(loopTempo(loop, on)).toEqual({ bpm: 130, projectBpm: 128, mode: "repitch", oneShot: false });
    expect(loopTempo({ ...loop, isLoop: false }, on)).toEqual({ bpm: 130, projectBpm: 128, mode: "repitch", oneShot: false });
    expect(loopTempo(loop, { ...on, mode: "stretch" })).toEqual({ bpm: 130, projectBpm: 128, mode: "stretch", oneShot: false });
    expect(loopTempo({ ...loop, tempo: null }, on)).toBeNull();
    expect(loopTempo(loop, { ...on, on: false })).toBeNull();
    expect(loopTempo(loop, { ...on, mode: "original" })).toBeNull();
  });

  it("repeats loops and what has a BPM in every mode, and no other one-shots", () => {
    const off = { ...on, on: false, repeat: true };
    expect(heardAs(loop, off)).toEqual({ tempo: null, repeat: true });
    expect(heardAs({ ...loop, tempo: null }, off)).toEqual({ tempo: null, repeat: true });
    expect(heardAs({ ...loop, isLoop: false }, off)).toEqual({ tempo: null, repeat: true });
    expect(heardAs({ ...loop, isLoop: false, tempo: null }, { ...on, repeat: true })).toBeUndefined();
    expect(heardAs(loop, { ...on, on: false })).toBeUndefined();
  });

  it("knows a one-shot, which has no tempo of its own", () => {
    const own = { bpm: 70, source: "you", auto: null, autoSource: null } as const;
    expect(loopTempo({ ...loop, isLoop: false, tempo: own }, on)?.oneShot).toBe(true);
    expect(loopTempo({ ...loop, tempo: own }, on)?.oneShot).toBe(false);
  });

  it("quantizes short samples with a BPM, also at their own tempo", () => {
    const short = { ...loop, duration: 2 };
    const quantize = { to: "1/8", strength: 75 } as const;
    const both: Project = { ...on, quantize: { ...quantize, on: true } };
    const alone: Project = { ...both, on: false };
    const tempo = { bpm: 130, projectBpm: 128, oneShot: false };
    expect(loopTempo(short, both)).toEqual({ ...tempo, mode: "repitch", quantize });
    expect(loopTempo(short, alone)).toEqual({ ...tempo, mode: "original", quantize });
    expect(loopTempo({ ...short, duration: 30 }, both)).toEqual({ ...tempo, mode: "repitch" });
    expect(loopTempo({ ...short, duration: 30 }, alone)).toBeNull();
    expect(loopTempo({ ...short, duration: null }, alone)).toBeNull();
    expect(loopTempo({ ...short, tempo: null }, alone)).toBeNull();
    expect(heardAs(short, alone)).toEqual({ tempo: { ...tempo, mode: "original", quantize }, repeat: false });

    expect(dragAs(both, {})).toEqual({ bpm: 128, mode: "repitch", quantize, choices: {} });
    expect(dragAs(alone, { 1: 90 })).toEqual({ bpm: 128, mode: "original", quantize, choices: { 1: 90 } });
    expect(dragAs(on, {})).toEqual({ bpm: 128, mode: "repitch", choices: {} });
    expect(dragAs({ ...on, on: false }, {})).toBeUndefined();
  });

  it("says what happens to a loop", () => {
    const told = (bpm: number, projectBpm: number) => {
      const { change, counted } = describeChange({ bpm, projectBpm, mode: "repitch" });
      return change + counted;
    };
    expect(told(130, 128)).toBe("130 → 128");
    expect(told(174, 90)).toBe("174 → 90 · half time");
    expect(told(70, 140)).toBe("70 → 140 · double time");
    expect(describeChange({ bpm: 100, projectBpm: 110, mode: "repitch" }).title).toBe("Plays at 110% of its speed");
    expect(describeChange({ bpm: 100, projectBpm: 110, mode: "stretch" }).title).toBe("Plays at 110% of its speed, at the same pitch");
    expect([128, 64, 256, 129].map((bpm) => describeChange({ bpm, projectBpm: 128, mode: "repitch" }).same)).toEqual([true, true, true, false]);
  });
});
