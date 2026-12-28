import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.resolve([[-0.5, 0.5]])),
  Channel: class {},
}));

import ThemeMenu from "./ThemeMenu";
import Waveform from "./Waveform";
import { chooseTheme, THEMES } from "../lib/theme";
import type { SampleRow } from "../lib/api";

afterEach(() => {
  act(() => chooseTheme("system"));
  vi.restoreAllMocks();
});

describe("ThemeMenu", () => {
  it("offers System and every theme, and switches to the chosen one", () => {
    render(<ThemeMenu />);
    const menu = screen.getByRole("combobox", { name: "Theme" }) as HTMLSelectElement;
    expect([...menu.options].map((o) => o.text)).toEqual(["System", ...THEMES.map((t) => t.name)]);
    const grouped = [...menu.querySelectorAll("optgroup")].map((g) => [g.label, g.children.length]);
    expect(grouped).toEqual([
      ["Dark themes", THEMES.filter((t) => t.scheme === "dark").length],
      ["Light themes", THEMES.filter((t) => t.scheme === "light").length],
    ]);
    expect(menu.value).toBe("system");
    fireEvent.change(menu, { target: { value: "warm" } });
    expect(menu.value).toBe("warm");
    expect(document.documentElement.dataset.theme).toBe("warm");
  });
});

describe("Waveform colours", () => {
  it("are read again when the theme changes, but not while the playhead moves", async () => {
    const fills: string[] = [];
    const ctx = { scale() {}, clearRect() {}, fillRect: () => fills.push(ctx.fillStyle), fillStyle: "" };
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(ctx as never);
    const read = vi.spyOn(window, "getComputedStyle").mockImplementation(
      () => ({ getPropertyValue: (name: string) => ` ${document.documentElement.dataset.theme} ${name}` }) as never,
    );
    const sample = { sampleId: 1, rootId: 1, relPath: "a.wav", name: "a.wav", duration: 60 } as SampleRow;
    render(
      <Waveform sample={sample} playing playback={{ start: 0, at: performance.now() }} onPlay={() => {}} onPause={() => {}} />,
    );
    await vi.waitFor(() => expect(fills).toEqual(["dark --waveform-playing"]));
    const reads = read.mock.calls.length;
    await new Promise((r) => setTimeout(r, 100));
    expect(read.mock.calls.length).toBe(reads);
    act(() => chooseTheme("light"));
    expect(fills.at(-1)).toBe("light --waveform-playing");
  });
});
