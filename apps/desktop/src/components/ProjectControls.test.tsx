import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Project } from "../lib/project";
import type { SampleRow } from "../lib/api";
import ProjectControls, { SampleChange } from "./ProjectControls";

const project: Project = { bpm: 120, on: true, mode: "repitch", repeat: false, quantize: { on: false, to: "1/16", strength: 100 } };
const onChange = vi.fn();
const field = () => screen.getByRole("spinbutton", { name: "Project BPM" }) as HTMLInputElement;
const type = (value: string) => fireEvent.change(field(), { target: { value } });
const show = (p = project) => render(<ProjectControls project={p} onChange={onChange} />);

beforeEach(() => {
  vi.useFakeTimers();
  onChange.mockClear();
});
afterEach(() => vi.useRealTimers());

describe("the project BPM field", () => {
  it("counts once typing pauses, not for every digit", () => {
    show();
    for (const text of ["1", "12", "128", "128.", "128.5"]) {
      type(text);
      act(() => void vi.advanceTimersByTime(100));
    }
    expect(field().value).toBe("128.5");
    expect(onChange).not.toHaveBeenCalled();
    act(() => void vi.advanceTimersByTime(400));
    expect(onChange.mock.calls).toEqual([[{ bpm: 128.5 }]]);
  });

  it("takes it at once with Enter", () => {
    show();
    type("90");
    fireEvent.keyDown(field(), { key: "Enter" });
    expect(onChange.mock.calls).toEqual([[{ bpm: 90 }]]);
  });

  it("marks what cannot be used, and goes back when it is left", () => {
    show();
    type("999");
    expect(field().getAttribute("aria-invalid")).toBe("true");
    act(() => void vi.advanceTimersByTime(1000));
    fireEvent.blur(field());
    expect(field().value).toBe("120");
    expect(onChange).not.toHaveBeenCalled();
  });

  it("steps with the arrow keys, within its range", () => {
    show({ ...project, bpm: 249.5 });
    fireEvent.keyDown(field(), { key: "ArrowDown" });
    expect(field().value).toBe("248.5");
    fireEvent.keyDown(field(), { key: "ArrowUp" });
    fireEvent.keyDown(field(), { key: "ArrowUp" });
    expect(field().value).toBe("250");
  });
});

describe("the other project controls", () => {
  it("are named and report their change", () => {
    show();
    fireEvent.click(screen.getByRole("checkbox", { name: "Project BPM on" }));
    fireEvent.click(screen.getByRole("button", { name: "Original" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "Loop" }));
    expect(onChange.mock.calls).toEqual([[{ on: false }], [{ mode: "original" }], [{ repeat: true }]]);
  });

  it("offer no mode while the project BPM is off, but still Loop", () => {
    show({ ...project, on: false });
    expect(screen.getByRole("button", { name: "Re-pitch" })).toHaveProperty("disabled", true);
    expect(screen.getByRole("checkbox", { name: "Loop" })).toHaveProperty("disabled", false);
  });
});

describe("the Quantize controls", () => {
  const quantize = { on: true, to: "1/16", strength: 100 } as const;

  it("report each change with the rest as it was", () => {
    show({ ...project, on: false, quantize });
    fireEvent.click(screen.getByRole("checkbox", { name: "Quantize" }));
    fireEvent.change(screen.getByRole("combobox", { name: "Quantize to" }), { target: { value: "1/8T" } });
    fireEvent.change(screen.getByRole("combobox", { name: "Quantize strength" }), { target: { value: "50" } });
    expect(onChange.mock.calls).toEqual([
      [{ quantize: { ...quantize, on: false } }],
      [{ quantize: { ...quantize, to: "1/8T" } }],
      [{ quantize: { ...quantize, strength: 50 } }],
    ]);
  });

  it("cannot be set while it is off", () => {
    show();
    expect(screen.getByRole("combobox", { name: "Quantize to" })).toHaveProperty("disabled", true);
    expect(screen.getByRole("combobox", { name: "Quantize strength" })).toHaveProperty("disabled", true);
  });

  const loop = { isLoop: true, duration: 2, tempo: { bpm: 130, source: "name", auto: 130, autoSource: "name" } } as SampleRow;
  it.each([
    ["it is on", { quantize, on: false }, loop, "Hits to 1/16"],
    ["it is weaker", { quantize: { ...quantize, strength: 50 }, on: false }, loop, "Hits to 1/16, 50%"],
    ["the project has a BPM too", { quantize }, loop, "130 → 120 BPMHits to 1/16"],
    ["the sample is long", { quantize, on: false }, { ...loop, duration: 30 }, "Too long to quantize"],
    ["there is no BPM", { quantize, on: false }, { ...loop, tempo: null }, "No BPM, so it plays as it is"],
    ["everything is off", { on: false }, loop, ""],
  ])("say what happens when %s", (_, change, sample, text) => {
    const { container } = render(<SampleChange project={{ ...project, ...change } as Project} sample={sample} />);
    expect(container.textContent).toBe(text);
  });
});
