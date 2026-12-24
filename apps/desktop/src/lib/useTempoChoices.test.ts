import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api, type SampleRow } from "./api";
import { useTempoChoices } from "./useTempoChoices";

const loop = {
  sampleId: 1,
  isLoop: true,
  tempo: { bpm: 120, source: "name", auto: 120, autoSource: "name" },
} as SampleRow;

describe("useTempoChoices", () => {
  let saves: { done: () => void; fail: () => void }[];
  const onSaved = vi.fn();
  beforeEach(() => {
    onSaved.mockClear();
    saves = [];
    vi.spyOn(api, "correctBpm").mockImplementation(
      () => new Promise<void>((done, fail) => saves.push({ done, fail: () => fail("full") })),
    );
  });
  const start = () => {
    const { result } = renderHook(() => useTempoChoices(() => {}, onSaved));
    return {
      choose: (bpm: number | null) => act(async () => void result.current.choose(1, bpm)),
      forget: () => act(() => result.current.forget()),
      end: (how: "done" | "fail") => act(async () => saves.at(-1)?.[how]()),
      bpm: () => result.current.withChoice(loop).tempo?.bpm,
      withChoice: (row: SampleRow) => result.current.withChoice(row),
    };
  };

  it("gives a one-shot no tempo", async () => {
    const { choose, withChoice } = start();
    await choose(60);
    expect(withChoice({ ...loop, isLoop: false, tempo: null }).tempo).toBeNull();
    // A loop without an automatic tempo gets the choice, and loses it again.
    const none = { ...loop, tempo: null };
    expect(withChoice(none).tempo).toEqual({ bpm: 60, source: "you", auto: null, autoSource: null });
    await choose(null);
    expect(withChoice(none).tempo).toBeNull();
  });

  it("forgets what was saved, also as the value to go back to", async () => {
    const { choose, forget, end, bpm } = start();
    await choose(60);
    await end("done");
    forget();
    expect(bpm()).toBe(120);
    await choose(240);
    await end("fail");
    expect(bpm()).toBe(120);
  });

  it("forgets a choice still being saved once that ends", async () => {
    const { choose, forget, end, bpm } = start();
    await choose(60);
    forget();
    expect(bpm()).toBe(60);
    await end("done");
    expect(bpm()).toBe(120);
  });

  it("keeps a choice made after that", async () => {
    const { choose, forget, end, bpm } = start();
    await choose(60);
    forget();
    await choose(240);
    await end("done");
    await end("done");
    expect(bpm()).toBe(240);
  });

  it("tells of every save, also when a later one fails", async () => {
    const { choose, end } = start();
    await choose(60);
    await choose(240);
    expect(onSaved).not.toHaveBeenCalled();
    await end("done");
    expect(onSaved).toHaveBeenCalledTimes(1);
    await end("fail");
    expect(onSaved).toHaveBeenCalledTimes(1);
  });
});
