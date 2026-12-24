import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
  Channel: class {
    onmessage: unknown = null;
  },
}));

import { absolutePath, api, emptyFilter, isFilterActive, toEngineFilter, type FilterState } from "./api";

describe("toEngineFilter", () => {
  it("serializes an empty filter into the engine's no-constraint shape", () => {
    expect(toEngineFilter(emptyFilter)).toEqual({
      categories: [],
      isLoop: null,
      bpm: null,
      keys: [],
      duration: null,
      loudness: null,
      text: null,
      showMissing: false,
    });
  });

  it("turns partial ranges into inclusive tuples and trims text", () => {
    const f: FilterState = {
      ...emptyFilter,
      text: "  kick HARD ",
      categories: ["kick", "snare"],
      isLoop: false,
      bpm: { min: 120, max: null },
      duration: { min: null, max: 2.5 },
      loudness: { min: -20, max: -6 },
      keys: ["C", "F#m"],
      showMissing: true,
    };
    expect(toEngineFilter(f)).toEqual({
      categories: ["kick", "snare"],
      isLoop: false,
      bpm: [120, 10_000],
      keys: ["C", "F#m"],
      duration: [0, 2.5],
      loudness: [-20, -6],
      text: "kick HARD",
      showMissing: true,
    });
  });

  it("reports whether any constraint is set", () => {
    expect(isFilterActive(emptyFilter)).toBe(false);
    expect(isFilterActive({ ...emptyFilter, showMissing: true })).toBe(false);
    expect(isFilterActive({ ...emptyFilter, categories: ["kick"] })).toBe(true);
    expect(isFilterActive({ ...emptyFilter, bpm: { min: null, max: 90 } })).toBe(true);
  });
});

describe("api.search", () => {
  beforeEach(() => invoke.mockReset());

  it("invokes the search command with scope, engine filter, sort, and paging", async () => {
    invoke.mockResolvedValue({ rows: [], total: 0 });
    await api.search(
      { root: 7, folder: "Drums/Kicks" },
      { ...emptyFilter, categories: ["kick"], bpm: { min: 100, max: 130 } },
      { key: "bpm", descending: true },
      500,
      250,
    );
    expect(invoke).toHaveBeenCalledWith("search", {
      scope: { root: 7, folder: "Drums/Kicks" },
      filter: {
        categories: ["kick"],
        isLoop: null,
        bpm: [100, 130],
        keys: [],
        duration: null,
        loudness: null,
        text: null,
        showMissing: false,
      },
      sort: { key: "bpm", descending: true },
      offset: 500,
      limit: 250,
    });
  });

  it("passes a library-wide scope as a null root", async () => {
    invoke.mockResolvedValue({ rows: [], total: 0 });
    await api.search({ root: null, folder: null }, emptyFilter, { key: "path", descending: false }, 0, 10);
    expect(invoke.mock.calls[0][1]).toMatchObject({ scope: { root: null, folder: null } });
  });
});

describe("absolutePath", () => {
  it("joins the root path and the relative path with a single slash", () => {
    const roots = new Map([[1, { id: 1, path: "/Users/me/Samples/", state: "available" as const }]]);
    const row = {
      sampleId: 5, rootId: 1, relPath: "Drums/kick.wav", name: "kick.wav", state: "analyzed" as const,
      category: "kick", duration: 1, bpm: null, key: null, loudnessLufs: null, brightness: null, isLoop: null,
      tempo: null,
    };
    expect(absolutePath(roots, row)).toBe("/Users/me/Samples/Drums/kick.wav");
    expect(absolutePath(new Map(), row)).toBeNull();
  });
});
