import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Project } from "../lib/project";
import ProjectControls from "./ProjectControls";

const project: Project = { bpm: 120, on: true, mode: "repitch", repeat: false };
const onChange = vi.fn();
const field = () => screen.getByRole("spinbutton", { name: "Project BPM" }) as HTMLInputElement;
const type = (value: string) => fireEvent.change(field(), { target: { value } });
const show = (p = project) => render(<ProjectControls project={p} onChange={onChange} sample={null} />);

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
