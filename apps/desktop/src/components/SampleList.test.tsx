import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.resolve(0)),
  Channel: class {
    onmessage: unknown = null;
  },
}));

import SampleList from "./SampleList";
import { rowKey, type SampleRow } from "../lib/api";

function makeRows(n: number): SampleRow[] {
  const rows: SampleRow[] = [];
  for (let i = 0; i < n; i++) {
    rows.push({
      sampleId: i + 1,
      rootId: 1,
      relPath: `Drums/sample-${i}.wav`,
      name: `sample-${i}.wav`,
      state: i % 7 === 0 ? "waiting" : "analyzed",
      category: i % 7 === 0 ? null : i % 5 === 0 ? null : "kick",
      duration: 0.5,
      key: "C",
      loudnessLufs: -12,
      brightness: 2400,
      isLoop: false,
      tempo: null,
    });
  }
  return rows;
}

const noop = () => {};
const baseProps = {
  categories: [{ id: "kick", name: "Kick" }, { id: "snare", name: "Snare" }],
  selected: new Set<string>(),
  focusedKey: null,
  sort: { key: "path" as const, descending: false },
  onSortChange: noop,
  onSelect: noop,
  onSelectRange: noop,
  onSelectAll: noop,
  currentSelection: () => new Set<string>(),
  onDrag: () => Promise.resolve(),
  onCorrect: noop,
  onAnalyzeNow: noop,
  onStop: noop,
  withChoice: (row: SampleRow) => row,
};

describe("SampleList", () => {
  it("renders 20,000 rows with only the visible window in the DOM", () => {
    const rows = makeRows(20_000);
    render(
      <SampleList {...baseProps} rows={rows} total={rows.length} initialRect={{ width: 900, height: 600 }} />,
    );
    const rendered = screen.getAllByRole("row").filter((r) => r.dataset.index !== undefined);
    expect(rendered.length).toBeGreaterThan(5);
    expect(rendered.length).toBeLessThan(100);
    expect(screen.getByText("sample-0.wav")).toBeInTheDocument();
    expect(screen.queryByText("sample-19999.wav")).not.toBeInTheDocument();
    expect(screen.getByText(/20,000 samples/)).toBeInTheDocument();
  });

  it("shows placeholders for rows not loaded yet and reports the visible range", () => {
    // 5,000 matches, only the first 30 loaded: the rest are empty slots.
    const rows: (SampleRow | undefined)[] = makeRows(30);
    rows.length = 5000;
    const onVisibleRange = vi.fn();
    render(
      <SampleList
        {...baseProps}
        rows={rows}
        total={5000}
        onVisibleRange={onVisibleRange}
        initialRect={{ width: 900, height: 1400 }}
      />,
    );
    const rendered = screen.getAllByRole("row").filter((r) => r.dataset.index !== undefined);
    expect(rendered.length).toBeGreaterThan(30);
    expect(rendered[0]).toHaveTextContent("sample-0.wav");
    expect(rendered.at(-1)).toHaveClass("pending");
    expect(screen.getByText(/5,000 samples/)).toBeInTheDocument();
    expect(onVisibleRange).toHaveBeenCalled();
    const [start, end] = onVisibleRange.mock.calls.at(-1) as [number, number];
    expect(start).toBe(0);
    expect(end).toBeGreaterThan(30);
  });

  it("starts a drag only after the pointer moves, never on a plain click", () => {
    const rows = makeRows(5);
    const onDrag = vi.fn(() => Promise.resolve());
    const onSelect = vi.fn();
    render(
      <SampleList
        {...baseProps}
        rows={rows}
        total={5}
        onSelect={onSelect}
        onDrag={onDrag}
        initialRect={{ width: 900, height: 300 }}
      />,
    );
    const row = screen.getAllByRole("row").filter((r) => r.dataset.index === "1")[0];

    // A click selects and previews but opens no drag session.
    fireEvent.pointerDown(row, { button: 0, clientX: 100, clientY: 50 });
    fireEvent.pointerUp(window, { clientX: 100, clientY: 50 });
    fireEvent.pointerMove(window, { buttons: 0, clientX: 160, clientY: 90 });
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(onDrag).not.toHaveBeenCalled();

    // A press that travels past the threshold with the button held drags.
    fireEvent.pointerDown(row, { button: 0, clientX: 100, clientY: 50 });
    fireEvent.pointerMove(window, { buttons: 1, clientX: 102, clientY: 51 });
    expect(onDrag).not.toHaveBeenCalled();
    fireEvent.pointerMove(window, { buttons: 1, clientX: 120, clientY: 60 });
    expect(onDrag).toHaveBeenCalledTimes(1);
    expect(onDrag).toHaveBeenCalledWith(["1/Drums/sample-1.wav"], expect.any(Number));
    // One drag per press.
    fireEvent.pointerMove(window, { buttons: 1, clientX: 140, clientY: 70 });
    expect(onDrag).toHaveBeenCalledTimes(1);
  });

  it("shows the BPM as the player does, and none without a tempo", () => {
    const rows = makeRows(4);
    [130.0043, 92.5, 46.25].forEach((bpm, i) => {
      rows[i] = { ...rows[i], isLoop: true, tempo: { bpm, source: "length", auto: bpm, autoSource: "length" } };
    });
    render(<SampleList {...baseProps} rows={rows} total={4} initialRect={{ width: 900, height: 300 }} />);
    const shown = screen.getAllByRole("row").filter((r) => r.dataset.index !== undefined);
    expect(shown.map((r) => r.querySelector(".col-num")?.textContent)).toEqual(["130", "92.5", "46.3", ""]);
  });

  it("stops from the row that is heard, and only from its button", () => {
    const [onStop, onSelect] = [vi.fn(), vi.fn()];
    const rows = makeRows(2);
    render(
      <SampleList {...baseProps} rows={rows} total={2} playingKey={rowKey(rows[0])} onStop={onStop} onSelect={onSelect} initialRect={{ width: 900, height: 300 }} />,
    );
    const [first, second] = screen.getAllByRole("row").filter((r) => r.dataset.index !== undefined);
    fireEvent.pointerDown(first.querySelector(".row-play") as Element, { button: 0 });
    expect(onStop).toHaveBeenCalledTimes(1);
    expect(onSelect).not.toHaveBeenCalled();
    fireEvent.pointerDown(second.querySelector(".row-play") as Element, { button: 0 });
    fireEvent.pointerDown(first.querySelector(".col-name") as Element, { button: 0 });
    expect(onStop).toHaveBeenCalledTimes(1);
    expect(onSelect).toHaveBeenCalledTimes(2);
  });

  it("shows an uncertain badge distinct from the waiting state badge", () => {
    const rows = makeRows(2);
    // row 0 is waiting (no category); make row 1 analyzed but uncertain.
    rows[1] = { ...rows[1], state: "analyzed", category: null };
    render(<SampleList {...baseProps} rows={rows} total={2} initialRect={{ width: 900, height: 300 }} />);
    const first = screen.getAllByRole("row").filter((r) => r.dataset.index !== undefined);
    expect(first[0]).toHaveTextContent("waiting");
    expect(first[0]).not.toHaveTextContent("uncertain");
    expect(first[1]).toHaveTextContent("uncertain");
    expect(first[1]).not.toHaveTextContent("waiting");
  });

  it("goes on from where the focused row was when it moves out of the loaded rows", () => {
    const rows = makeRows(20);
    const onSelect = vi.fn();
    const list = (shown: (SampleRow | undefined)[], focusedKey: string | null) => (
      <SampleList
        {...baseProps}
        rows={shown as SampleRow[]}
        total={shown.length}
        focusedKey={focusedKey}
        onSelect={onSelect}
        initialRect={{ width: 900, height: 600 }}
      />
    );
    const key = rowKey(rows[5]);
    const { rerender } = render(list(rows, key));
    const moved: (SampleRow | undefined)[] = [...rows.slice(0, 5), ...rows.slice(6), undefined];
    rerender(list(moved, key));
    const body = screen.getByTestId("sample-list-body");
    fireEvent.keyDown(body, { key: "ArrowDown" });
    expect(onSelect.mock.lastCall?.[1]).toBe(rows[6]);
    fireEvent.keyDown(body, { key: "ArrowUp" });
    expect(onSelect.mock.lastCall?.[1]).toBe(rows[4]);
    // Another listing starts at its first row.
    rerender(list([], key));
    rerender(list(moved, key));
    fireEvent.keyDown(body, { key: "ArrowDown" });
    expect(onSelect.mock.lastCall?.[1]).toBe(rows[0]);
  });
});
