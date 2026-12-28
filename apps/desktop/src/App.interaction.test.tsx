// The whole app against a fake engine at the IPC boundary, so the real list,
// panels, drag hook, and dialog plugin code run.

import { mockIPC } from "@tauri-apps/api/mocks";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import capability from "../src-tauri/capabilities/default.json";
import App from "./App";
import { ROW_HEIGHT } from "./components/SampleList";
import type { ProgressEvent, SampleRow, Tempo } from "./lib/api";

type Args = Record<string, any>;

const sample = (sampleId: number, relPath: string, rootId = 1): SampleRow => ({
  sampleId,
  rootId,
  relPath,
  name: relPath.split("/").pop() as string,
  state: "analyzed",
  category: null,
  duration: 1,
  key: null,
  loudnessLufs: null,
  brightness: null,
  isLoop: false,
  tempo: null,
});

let listing: SampleRow[];
let neighbors: SampleRow[];
let calls: [string, Args][];
let answers: Record<string, (args: Args) => unknown>;
let emit: (ev: ProgressEvent) => void;

const callsOf = (cmd: string) => calls.filter((c) => c[0] === cmd).map((c) => c[1]);
const inScope = (scope: Args) =>
  listing.filter(
    (r) => (scope.root === null || r.rootId === scope.root) && (!scope.folder || r.relPath.startsWith(`${scope.folder}/`)),
  );

beforeEach(() => {
  listing = [];
  neighbors = [];
  calls = [];
  answers = {
    list_roots: () => [{ id: 1, path: "/lib", state: "available" }],
    folder_tree: ({ prefix }) =>
      prefix ? [] : ["Drums", "Synths"].map((name) => ({ name, path: name, sampleCount: 1, waiting: 0, analyzed: 1, failed: 0, missing: 0 })),
    categories: () => [],
    search: ({ scope, offset, limit }) => {
      const all = inScope(scope);
      return { rows: all.slice(offset, offset + limit), total: all.length };
    },
    listing_all: ({ scope }) => inScope(scope).map((r) => [r.rootId, r.relPath]),
    listing_range: ({ scope, from, to }) => {
      const all = inScope(scope);
      const [a, b] = [from, to].map((p) => all.findIndex((r) => r.relPath === p.relPath)).sort((x, y) => x - y);
      return a < 0 ? null : all.slice(a, b + 1).map((r) => [r.rootId, r.relPath]);
    },
    listing_gone: ({ scope, keys }) => {
      const there = new Set(inScope(scope).map((r) => `${r.rootId}/${r.relPath}`));
      return keys.filter((key: string) => !there.has(key));
    },
    scope_summary: () => ({ total: 0, analyzed: 0 }),
    sample_detail: () => ({ hasVector: true, state: "analyzed" }),
    similar: () => ({ neighbors: neighbors.map((row, i) => ({ row, distance: i / 10 })), excludedWithoutVector: 0 }),
    peaks: () => [],
    hits: () => [0, 0.26, 0.5],
    player_state: () => ({ playing: "x" }),
    set_volume: () => null,
    take_peaks: () => [0, 0],
    start_drag: ({ paths }) => ({ count: paths.length, skipped: [] }),
    subscribe_progress: ({ channel }) => {
      emit = (ev) => act(() => channel.onmessage(ev));
    },
  };
  mockIPC((cmd, args) => {
    calls.push([cmd, args as Args]);
    return answers[cmd]?.(args as Args);
  });
  // jsdom has no layout: give the list a height and make it scrollable.
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(600);
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(900);
  vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(600);
  vi.spyOn(Element.prototype, "scrollHeight", "get").mockImplementation(function (this: Element) {
    return parseInt((this.firstElementChild as HTMLElement | null)?.style.height || "600");
  });
  Element.prototype.scrollTo = function (this: Element, options?: ScrollToOptions | number) {
    if (typeof options === "object" && options.top !== undefined) scrollList(options.top, this);
  } as typeof Element.prototype.scrollTo;
});
afterEach(() => vi.restoreAllMocks());

const list = () => screen.getByTestId("sample-list-body");
function scrollList(top: number, el: Element = list()) {
  el.scrollTop = top;
  fireEvent.scroll(el);
}
/** The list row showing this path. */
const row = async (relPath: string) =>
  (await waitFor(() => within(list()).getByTitle(relPath))).closest("[role=row]") as HTMLElement;
const selectedNames = () =>
  within(list())
    .getAllByRole("row")
    .filter((r) => r.getAttribute("aria-selected") === "true")
    .map((r) => r.querySelector(".col-name")?.textContent);
const press = (el: HTMLElement, init = {}) =>
  fireEvent.pointerDown(el, { button: 0, buttons: 1, clientX: 10, clientY: 10, ...init });
const release = () => fireEvent.pointerUp(window, { button: 0, buttons: 0, clientX: 10, clientY: 10 });
const click = (el: HTMLElement, init = {}) => {
  press(el, init);
  release();
};
const move = (clientX = 60) => fireEvent.pointerMove(window, { buttons: 1, clientX, clientY: 10 });
const dragOut = (el: HTMLElement) => {
  press(el);
  move();
};
/** The files of every native drag asked for. */
const drags = (): string[][] => callsOf("start_drag").map((c) => c.paths);
/** Holds back the answers to range lookups until they are called. */
const deferRanges = () => {
  const pending: (() => void)[] = [];
  const answer = answers.listing_range;
  answers.listing_range = (args) => new Promise((done) => pending.push(() => done(answer(args))));
  return pending;
};
const similarPanel = () => screen.getByRole("complementary", { name: "Similar sounds" });
const waveformName = () => document.querySelector(".waveform-name")?.textContent;

describe("removing a root (DESKTOP-01)", () => {
  const remove = async () => {
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "remove" }));
    await waitFor(() => expect(callsOf("plugin:dialog|message")).toHaveLength(1));
    return callsOf("plugin:dialog|message")[0];
  };

  it("asks what will be lost, with keeping as the default button", async () => {
    answers["plugin:dialog|message"] = () => "Keep folder";
    const question = await remove();
    expect(question.title).toContain("/lib");
    expect(question.message).toMatch(/analysis.*category corrections.*will be deleted/);
    expect(question.message).toMatch(/audio files stay/);
    // The first button is the one Return presses.
    expect(question.buttons).toEqual({ YesNoCancelCustom: ["Keep folder", "Remove folder", "Cancel"] });
  });

  it("keeps the folder name out of the body, which GTK reads as a format string", async () => {
    answers.list_roots = () => [{ id: 1, path: "/home/u/100% dub %s", state: "available" }];
    answers["plugin:dialog|message"] = () => "Keep folder";
    const question = await remove();
    expect(question.title).toContain("/home/u/100% dub %s");
    expect(question.message).not.toContain("%");
  });

  it.each([
    ["the default button", () => "Keep folder"],
    ["closing the dialog", () => "Cancel"],
    ["a failed dialog", () => Promise.reject("not allowed")],
  ])("removes nothing on %s", async (_, answer) => {
    answers["plugin:dialog|message"] = answer;
    await remove();
    await act(async () => {});
    expect(callsOf("remove_root")).toEqual([]);
  });

  it("removes the root, and what was picked from it, once confirmed", async () => {
    listing = [sample(1, "a.wav")];
    answers["plugin:dialog|message"] = () => "Remove folder";
    answers.remove_root = () => void (listing = []);
    render(<App />);
    click(await row("a.wav"));
    expect(waveformName()).toBe("a.wav");
    fireEvent.click(screen.getByRole("button", { name: "remove" }));
    await waitFor(() => expect(callsOf("remove_root")).toEqual([{ root: 1 }]));
    await waitFor(() => expect(waveformName()).toBe("Select a sample to preview"));
    expect(within(similarPanel()).queryByText(/Reference/)).toBeNull();
  });

  it("is allowed to show every dialog the frontend uses", () => {
    expect(capability.permissions).toEqual(expect.arrayContaining(["dialog:allow-open", "dialog:allow-message"]));
  });
});

describe("identical files in two folders (DESKTOP-02)", () => {
  beforeEach(() => {
    listing = [sample(1, "a/k.wav"), sample(2, "a/m.wav"), sample(1, "b/k.wav"), sample(3, "b/z.wav")];
  });

  it("steps through every row with the arrow keys", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    render(<App />);
    await row("a/k.wav");
    const seen = listing.map(() => {
      fireEvent.keyDown(list(), { key: "ArrowDown" });
      return list().querySelector(".sample-row.focused .col-name")?.getAttribute("title");
    });
    expect(seen).toEqual(["a/k.wav", "a/m.wav", "b/k.wav", "b/z.wav"]);
    expect(errors.mock.calls.filter(([text]) => String(text).includes("same key"))).toEqual([]);
  });

  it("selects and drags the copy that was pressed", async () => {
    render(<App />);
    const first = await row("a/k.wav");
    dragOut(first);
    await waitFor(() => expect(drags()).toEqual([["/lib/a/k.wav"]]));
    expect(first).toHaveAttribute("aria-selected", "true");
    expect(await row("b/k.wav")).toHaveAttribute("aria-selected", "false");
    expect(callsOf("play")).toEqual([{ sample: 1, start: 0 }]);
  });
});

describe("similar sounds (DESKTOP-03)", () => {
  beforeEach(() => {
    listing = [sample(1, "a.wav"), sample(2, "b.wav")];
    neighbors = [sample(11, "near1.wav"), sample(12, "near2.wav")];
  });

  it("previews one candidate after another against the same reference", async () => {
    render(<App />);
    click(await row("a.wav"));
    const panel = within(similarPanel());
    click(await panel.findByText("near1.wav"));
    expect(waveformName()).toBe("near1.wav");
    expect(callsOf("play").at(-1)).toEqual({ sample: 11, start: 0 });
    expect(panel.getByText("near1.wav").closest("li")).toHaveAttribute("aria-current", "true");
    click(panel.getByText("near2.wav"));
    expect(waveformName()).toBe("near2.wav");
    expect(panel.getByText(/Reference/)).toHaveTextContent("Reference: a.wav");
    expect(selectedNames()).toEqual(["a.wav"]);
    // Longer than the panel waits before it ranks again.
    await act(() => new Promise((r) => setTimeout(r, 300)));
    expect(callsOf("similar").map((c) => c.reference)).toEqual([1]);
  });

  it("changes the reference from the list or the explicit button", async () => {
    render(<App />);
    click(await row("a.wav"));
    const panel = within(similarPanel());
    fireEvent.click(await panel.findByRole("button", { name: "Use near2.wav as the reference" }));
    expect(panel.getByText(/Reference/)).toHaveTextContent("Reference: near2.wav");
    await waitFor(() => expect(callsOf("similar").at(-1)?.reference).toBe(12));
    click(await row("b.wav"));
    expect(panel.getByText(/Reference/)).toHaveTextContent("Reference: b.wav");
  });
});

describe("changing the listing (DESKTOP-04)", () => {
  it("keeps the picked sample in the waveform and the Similar panel", async () => {
    listing = [sample(1, "Drums/a.wav"), sample(2, "Synths/b.wav")];
    render(<App />);
    click(await row("Synths/b.wav"));
    fireEvent.click(await screen.findByText("Drums"));
    await waitFor(() => expect(within(list()).queryByTitle("Synths/b.wav")).toBeNull());
    await row("Drums/a.wav");
    expect(waveformName()).toBe("b.wav");
    expect(within(similarPanel()).getByText(/Reference/)).toHaveTextContent("Reference: b.wav");
    // Seeking still works on it.
    const track = screen.getByTestId("waveform-track");
    track.getBoundingClientRect = () => ({ left: 0, width: 100 }) as DOMRect;
    fireEvent.pointerDown(track, { button: 0, clientX: 50 });
    expect(callsOf("play").at(-1)).toEqual({ sample: 2, start: 0.5 });
  });

  it("drags the sample out of the player, whatever is selected in the list", async () => {
    listing = [sample(1, "Drums/a.wav"), sample(2, "Synths/b.wav")];
    render(<App />);
    dragOut(screen.getByTestId("waveform-track"));
    release();
    click(await row("Synths/b.wav"));
    fireEvent.click(await screen.findByText("Drums"));
    await waitFor(() => expect(within(list()).queryByTitle("Synths/b.wav")).toBeNull());
    const track = screen.getByTestId("waveform-track");
    dragOut(track);
    await waitFor(() => expect(drags()).toEqual([["/lib/Synths/b.wav"]]));
    release();
    // A click without travel only plays.
    click(track);
    dragOut(document.querySelector(".waveform-name") as HTMLElement);
    await waitFor(() => expect(drags()).toEqual([["/lib/Synths/b.wav"], ["/lib/Synths/b.wav"]]));
  });

  it("does not drag files selected in another folder", async () => {
    listing = [sample(1, "Drums/a.wav"), sample(2, "Drums/c.wav"), sample(3, "Synths/b.wav")];
    render(<App />);
    click(await row("Synths/b.wav"));
    fireEvent.click(await screen.findByText("Drums"));
    await waitFor(() => expect(within(list()).queryByTitle("Synths/b.wav")).toBeNull());
    click(await row("Drums/a.wav"), { ctrlKey: true });
    click(await row("Drums/c.wav"), { ctrlKey: true });
    dragOut(await row("Drums/a.wav"));
    await waitFor(() => expect(drags()).toEqual([["/lib/Drums/a.wav", "/lib/Drums/c.wav"]]));
  });
});

const many = (n: number) => Array.from({ length: n }, (_, i) => sample(i + 1, `s-${String(i).padStart(5, "0")}.wav`));
const name = (i: number) => `s-${String(i).padStart(5, "0")}.wav`;

describe("scrolling (DESKTOP-05)", () => {
  it("stays put when a scan moves the focused row", async () => {
    listing = many(2000);
    render(<App />);
    click(await row(name(3)));
    scrollList(250 * ROW_HEIGHT);
    await row(name(250));
    listing = [sample(9999, "new.wav"), ...listing];
    emit({ kind: "scan", events: [{ type: "changed", roots: [1], files: 1 }] });
    // Row 252 now shows what row 251 showed.
    await waitFor(
      () => expect(list().querySelector("[data-index='252'] .col-name")?.textContent).toBe(name(251)),
      { timeout: 4000 },
    );
    expect(list().scrollTop).toBe(250 * ROW_HEIGHT);
  });

  it("follows the arrow keys", async () => {
    listing = many(100);
    render(<App />);
    await row(name(0));
    for (let i = 0; i < 40; i++) fireEvent.keyDown(list(), { key: "ArrowDown" });
    expect(list().scrollTop).toBeGreaterThan(0);
    expect(await row(name(39))).toHaveClass("focused");
  });
});

describe("dragging files that are gone (DESKTOP-07)", () => {
  it("names the files that were left out, until dismissed", async () => {
    listing = [sample(1, "a.wav")];
    answers.start_drag = () => ({ count: 1, skipped: ["/lib/gone.wav"] });
    render(<App />);
    dragOut(await row("a.wav"));
    expect(await screen.findByText(/not found: \/lib\/gone\.wav/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Dismiss message" }));
    expect(screen.queryByText(/gone\.wav/)).toBeNull();
  });

  it("says why a drag failed, from the list and the Similar panel", async () => {
    listing = [sample(1, "a.wav")];
    neighbors = [sample(2, "near.wav")];
    answers.start_drag = ({ paths }) => Promise.reject(`no file at ${paths[0]}`);
    render(<App />);
    dragOut(await row("a.wav"));
    expect(await screen.findByText(/Drag failed: no file at \/lib\/a\.wav/)).toBeInTheDocument();
    dragOut(await within(similarPanel()).findByText("near.wav"));
    expect(await screen.findByText(/Drag failed: no file at \/lib\/near\.wav/)).toBeInTheDocument();
  });
});

describe("a drag whose files are still being checked", () => {
  it.each([
    ["the button is released", release],
    ["another press begins", () => fireEvent.pointerDown(document.body, { button: 0, buttons: 1 })],
    ["the window loses focus", () => fireEvent.blur(window)],
  ])("is called off when %s", async (_, end) => {
    listing = [sample(1, "a.wav")];
    let finish = () => {};
    answers.start_drag = () => new Promise((done) => (finish = () => done({ count: 0, skipped: [] })));
    render(<App />);
    dragOut(await row("a.wav"));
    await waitFor(() => expect(drags()).toHaveLength(1));
    expect(callsOf("cancel_drag")).toEqual([]);
    end();
    const { press: number } = callsOf("start_drag")[0];
    expect(number).toBeGreaterThan(0);
    expect(callsOf("cancel_drag")).toEqual([{ press: number }]);
    await act(async () => finish());
    end();
    expect(callsOf("cancel_drag")).toHaveLength(1);
  });

  it("gives every press a higher number", async () => {
    listing = [sample(1, "a.wav")];
    neighbors = [sample(2, "near.wav")];
    render(<App />);
    dragOut(await row("a.wav"));
    release();
    dragOut(await within(similarPanel()).findByText("near.wav"));
    await waitFor(() => expect(drags()).toHaveLength(2));
    const [first, second] = callsOf("start_drag").map((c) => c.press);
    expect(second).toBeGreaterThan(first);
  });
});

describe("Shift ranges over rows that are not loaded (DESKTOP-08)", () => {
  /** Focuses row 0, jumps to a far row and Shift-clicks it. */
  const selectFar = async (to = 20_000) => {
    listing = many(30_000);
    render(<App />);
    click(await row(name(0)));
    scrollList(to * ROW_HEIGHT);
    click(await row(name(to)), { shiftKey: true });
  };

  it("selects and drags every row in the range", async () => {
    await selectFar();
    expect(await screen.findByText(/20,001 selected/)).toBeInTheDocument();
  });

  it("drags the whole range when the press comes before the answer", async () => {
    const pending = deferRanges();
    await selectFar(1500);
    dragOut(await row(name(1500)));
    await act(async () => {});
    expect(callsOf("start_drag")).toEqual([]);
    await act(async () => pending[0]());
    // The button is still down, so the same drag goes on.
    move(70);
    await waitFor(() => expect(drags().map((d) => d.length)).toEqual([1501]));
    expect(screen.getByText(/1,501 selected/)).toBeInTheDocument();
  });

  it("drags the whole range from the Shift-press itself", async () => {
    listing = many(30_000);
    render(<App />);
    click(await row(name(0)));
    scrollList(1500 * ROW_HEIGHT);
    const end = await row(name(1500));
    press(end, { shiftKey: true });
    move();
    await screen.findByText(/1,501 selected/);
    move(70);
    await waitFor(() => expect(drags().map((d) => d.length)).toEqual([1501]));
  });

  describe("a drag given up before the answer", () => {
    /** Rows 0 to 1500 are being looked up; `answer` ends the lookup. */
    const lookingUp = async () => {
      const pending = deferRanges();
      listing = [...many(3000), sample(8000, "Drums/z.wav")];
      render(<App />);
      click(await row(name(0)));
      scrollList(1500 * ROW_HEIGHT);
      click(await row(name(1500)), { shiftKey: true });
      await waitFor(() => expect(pending).toHaveLength(1));
      return () => act(async () => pending.forEach((done) => done()));
    };

    it("does not replace a newer selection", async () => {
      const answer = await lookingUp();
      dragOut(await row(name(1505)));
      release();
      click(await row(name(1510)));
      await answer();
      expect(selectedNames()).toEqual([name(1510)]);
      expect(drags()).toEqual([]);
    });

    it("does not start under the next press", async () => {
      const answer = await lookingUp();
      dragOut(await row(name(1499)));
      release();
      press(await row(name(1510)));
      await answer();
      move();
      move(70);
      await act(async () => {});
      // Row 1510 is not in the range that was selected meanwhile.
      expect(drags()).toEqual([]);
      release();
      dragOut(await row(name(1510)));
      await waitFor(() => expect(drags()).toEqual([[`/lib/${name(1510)}`]]));
    });

    it("starts once when the user simply tries again", async () => {
      const answer = await lookingUp();
      dragOut(await row(name(1499)));
      release();
      dragOut(await row(name(1499)));
      await answer();
      move(70);
      move(80);
      await waitFor(() => expect(drags().map((d) => d.length)).toEqual([1501]));
    });

    it("does not select a row of the folder left behind", async () => {
      const answer = await lookingUp();
      dragOut(await row(name(1505)));
      release();
      fireEvent.click(await screen.findByText("Drums"));
      const z = await row("Drums/z.wav");
      await answer();
      click(z, { ctrlKey: true });
      dragOut(await row("Drums/z.wav"));
      await waitFor(() => expect(drags()).toEqual([["/lib/Drums/z.wav"]]));
    });

    it.each([
      ["the window loses focus", () => fireEvent.blur(window)],
      ["the pointer is cancelled", () => fireEvent.pointerCancel(window)],
    ])("ends when %s", async (_, end) => {
      const answer = await lookingUp();
      dragOut(await row(name(1499)));
      end();
      await answer();
      move(70);
      await act(async () => {});
      expect(drags()).toEqual([]);
    });
  });

  it("starts no drag when the lookup fails", async () => {
    let fail = () => {};
    answers.listing_range = () => new Promise((_, no) => (fail = () => no("database is busy")));
    await selectFar(1500);
    dragOut(await row(name(1500)));
    await act(async () => fail());
    move(70);
    expect(screen.getByText(/database is busy/)).toBeInTheDocument();
    expect(callsOf("start_drag")).toEqual([]);
  });

  it("does not let a late answer replace a newer selection", async () => {
    const pending = deferRanges();
    await selectFar();
    await waitFor(() => expect(pending).toHaveLength(1));
    expect(screen.getByText(/selecting…/)).toBeInTheDocument();
    click(await row(name(20_002)));
    await act(async () => pending[0]());
    expect(selectedNames()).toEqual([name(20_002)]);
    expect(screen.queryByText(/selecting…/)).toBeNull();
  });

  it("looks up one range at a time and ends on the last one asked for", async () => {
    const pending = deferRanges();
    await selectFar();
    for (let i = 0; i < 5; i++) fireEvent.keyDown(list(), { key: "ArrowDown", shiftKey: true });
    expect(pending).toHaveLength(1);
    await act(async () => pending[0]());
    expect(pending).toHaveLength(2);
    await act(async () => pending[1]());
    expect(pending).toHaveLength(2);
    expect(await screen.findByText(/20,006 selected/)).toBeInTheDocument();
  });

  it("reports a failed lookup and keeps the selection", async () => {
    answers.listing_range = () => Promise.reject("database is busy");
    await selectFar();
    expect(await screen.findByText(/database is busy/)).toBeInTheDocument();
    expect(screen.queryByText(/selecting…| selected/)).toBeNull();
  });

  /** Scrolls through the first `n` rows, so that all of them are loaded. */
  const loadRows = async (n: number) => {
    for (let i = 0; i < n; i += 200) {
      scrollList(i * ROW_HEIGHT);
      await row(name(i));
    }
  };
  const changed = () => emit({ kind: "scan", events: [{ type: "changed", roots: [1], files: 1 }] });
  const dragged = async (el: HTMLElement) => {
    dragOut(el);
    await waitFor(() => expect(callsOf("start_drag")).toHaveLength(1));
    return callsOf("start_drag")[0].paths.map((p: string) => p.slice("/lib/".length));
  };

  it("asks the engine when a scan has outdated loaded rows", async () => {
    listing = many(1400);
    render(<App />);
    click(await row(name(0)));
    await loadRows(1400);
    listing = listing.filter((_, i) => i < 400 || i >= 600);
    const end = await row(name(1200));
    // Shift-clicked at once: the list has not been refreshed yet.
    changed();
    click(end, { shiftKey: true });
    await screen.findByText(/1,001 selected/);
    scrollList(995 * ROW_HEIGHT);
    expect(await dragged(await row(name(1200)))).toEqual(listing.slice(0, 1001).map((r) => r.relPath));
  });

  it("still asks once only the rows on screen were refreshed", async () => {
    listing = many(1400);
    render(<App />);
    click(await row(name(0)));
    await loadRows(1400);
    listing = [...listing.slice(0, 300), ...Array.from({ length: 100 }, (_, i) => sample(5000 + i, `s-00299-${i}.wav`)), ...listing.slice(300)];
    changed();
    await waitFor(() => expect(screen.getByText("1,500 samples")).toBeInTheDocument(), { timeout: 4000 });
    click(await row(name(1110)), { shiftKey: true });
    expect(await screen.findByText(/1,211 selected/)).toBeInTheDocument();
  });

  it("ranges from the row that was clicked, not from what stands in its place now", async () => {
    listing = many(200);
    render(<App />);
    click(await row(name(3)));
    listing = [...Array.from({ length: 1000 }, (_, i) => sample(5000 + i, `a-${i}.wav`)), ...listing];
    changed();
    const end = await waitFor(() => within(list()).getByTitle("a-10.wav"), { timeout: 4000 });
    click(end.closest("[role=row]") as HTMLElement, { shiftKey: true });
    expect(await screen.findByText(/994 selected/)).toBeInTheDocument();
  });

  it("selects the clicked row alone, and says so, when the first row is gone", async () => {
    listing = many(200);
    render(<App />);
    click(await row(name(3)));
    listing = listing.filter((_, i) => i !== 3);
    changed();
    await waitFor(() => expect(screen.getByText("199 samples")).toBeInTheDocument(), { timeout: 4000 });
    click(await row(name(6)), { shiftKey: true });
    expect(await screen.findByText(/no longer in the list/)).toBeInTheDocument();
    expect(selectedNames()).toEqual([name(6)]);
    // The next range starts from it.
    click(await row(name(8)), { shiftKey: true });
    await waitFor(() => expect(selectedNames()).toEqual([name(6), name(7), name(8)]));
  });
});

describe("a selected file that leaves the listing", () => {
  const later = { timeout: 3000 };
  const footer = () => document.querySelector(".sample-list-count")?.textContent;
  const changed = () => emit({ kind: "scan", events: [{ type: "changed", roots: [1], files: 1 }] });
  const drop = (...names: string[]) => (listing = listing.filter((r) => !names.includes(r.relPath)));
  const selectRange = async (from: string, to: string) => {
    render(<App />);
    click(await row(from));
    click(await row(to), { shiftKey: true });
  };

  it("is not selected, counted or dragged after a correction under a filter", async () => {
    listing = ["a.wav", "b.wav", "c.wav", "d.wav"].map((n, i) => ({ ...sample(i + 1, n), category: "kick" }));
    answers.categories = () => [{ id: "kick", name: "Kick" }, { id: "snare", name: "Snare" }];
    answers.correct_category = () => (drop("b.wav"), false);
    await selectRange("a.wav", "d.wav");
    expect(footer()).toBe("4 samples · 4 selected");
    // No event of the engine follows a correction.
    fireEvent.change(within(await row("b.wav")).getByRole("combobox"), { target: { value: "snare" } });
    await waitFor(() => expect(footer()).toBe("3 samples · 3 selected"), later);
    dragOut(await row("a.wav"));
    await waitFor(() => expect(drags()).toEqual([["/lib/a.wav", "/lib/c.wav", "/lib/d.wav"]]));
  });

  it("does not hold up a drag of rows that are on screen", async () => {
    answers.listing_gone = () => new Promise(() => {});
    listing = [sample(1, "a.wav"), sample(2, "b.wav"), sample(3, "c.wav")];
    await selectRange("a.wav", "c.wav");
    dragOut(await row("a.wav"));
    // At once: nothing was awaited since the pointer moved.
    expect(drags()).toEqual([["/lib/a.wav", "/lib/b.wav", "/lib/c.wav"]]);
    release();
    // What the user sees counts, also when a scan has just changed it.
    changed();
    dragOut(await row("b.wav"));
    expect(drags()).toHaveLength(2);
    expect(callsOf("listing_gone")).toEqual([]);
  });

  describe("in a selection that is partly not loaded", () => {
    const selectAll = async () => {
      listing = many(1500);
      render(<App />);
      await row(name(0));
      fireEvent.keyDown(list(), { key: "a", ctrlKey: true });
      await waitFor(() => expect(footer()).toMatch(/1,500 selected/));
    };

    it("is not dragged, and only what is not loaded is looked up", async () => {
      await selectAll();
      drop(name(1200));
      dragOut(await row(name(0)));
      await waitFor(() => expect(drags().map((d) => d.length)).toEqual([1499]));
      expect(drags()[0]).not.toContain(`/lib/${name(1200)}`);
      const [{ keys }] = callsOf("listing_gone");
      expect(keys).toContain(`1/${name(1200)}`);
      expect(keys).not.toContain(`1/${name(0)}`);
      expect(screen.getByText(/1 selected file was not dragged/)).toBeInTheDocument();
      expect(footer()).toMatch(/1,499 selected/);
    });

    it("calls the drag off when the button is released before the answer", async () => {
      await selectAll();
      let answer = () => {};
      answers.listing_gone = () => new Promise((done) => (answer = () => done([])));
      dragOut(await row(name(0)));
      await waitFor(() => expect(callsOf("listing_gone")).toHaveLength(1));
      expect(drags()).toEqual([]);
      release();
      await act(async () => answer());
      // The backend refuses a press that has ended.
      const [{ press: ended }] = callsOf("cancel_drag");
      expect(callsOf("start_drag").filter((c) => c.press !== ended)).toEqual([]);
    });
  });

  it("is found out by the engine when its row is not loaded", async () => {
    listing = many(3000);
    render(<App />);
    await row(name(0));
    fireEvent.keyDown(list(), { key: "a", ctrlKey: true });
    await waitFor(() => expect(footer()).toMatch(/3,000 selected/));
    drop(name(2000), name(2001));
    changed();
    await waitFor(() => expect(footer()).toBe("2,998 samples · 2,998 selected"), later);
  });

  it("does not come back with the answer of a range lookup", async () => {
    listing = many(3000);
    const pending = deferRanges();
    render(<App />);
    click(await row(name(0)));
    click(await row(name(3)), { ctrlKey: true });
    scrollList(1500 * ROW_HEIGHT);
    click(await row(name(1500)), { shiftKey: true });
    await waitFor(() => expect(pending).toHaveLength(1));
    // The row is in the answer, which was read before it went.
    const answer = pending[0];
    const before = listing;
    drop(name(3));
    changed();
    await waitFor(() => expect(footer()).toMatch(/^2,999 samples/), later);
    const now = listing;
    listing = before;
    await act(async () => {
      answer();
      listing = now;
    });
    await waitFor(() => expect(footer()).toMatch(/^2,999 samples · 1,498 selected$/), later);
  });

  it("is dropped when only scrolling back shows that it is gone", async () => {
    listing = many(3000);
    render(<App />);
    await row(name(0));
    scrollList(1500 * ROW_HEIGHT);
    await row(name(1500));
    drop(name(3));
    changed();
    await waitFor(() => expect(footer()).toMatch(/^2,999 samples/), later);
    // The rows at the top are still the old ones for a moment.
    scrollList(0);
    click(await row(name(3)));
    click(await row(name(2)), { ctrlKey: true });
    await waitFor(() => expect(within(list()).queryByTitle(name(3))).toBeNull());
    await waitFor(() => expect(selectedNames()).toEqual([name(2)]));
    fireEvent.keyDown(list(), { key: "x" });
    expect(footer()).toBe("2,999 samples");
  });

  it("costs no query while nothing, or only rows on screen, are selected", async () => {
    listing = many(3000);
    render(<App />);
    await row(name(0));
    const searches = () => callsOf("search").length;
    for (const pick of [() => {}, async () => click(await row(name(1)))]) {
      await pick();
      const before = searches();
      changed();
      await waitFor(() => expect(searches()).toBeGreaterThan(before), later);
      await act(async () => {});
      expect(callsOf("listing_gone")).toEqual([]);
    }
  });

  it("is looked for once at a time, and again when more changed meanwhile", async () => {
    listing = many(3000);
    render(<App />);
    await row(name(0));
    fireEvent.keyDown(list(), { key: "a", ctrlKey: true });
    await waitFor(() => expect(footer()).toMatch(/3,000 selected/));
    const pending: (() => void)[] = [];
    const answer = answers.listing_gone;
    answers.listing_gone = (args) => {
      const gone = answer(args);
      return new Promise((done) => pending.push(() => done(gone)));
    };
    changed();
    await waitFor(() => expect(pending).toHaveLength(1), later);
    drop(name(2000));
    changed();
    await waitFor(() => expect(footer()).toMatch(/^2,999 samples/), later);
    expect(pending).toHaveLength(1);
    await act(async () => pending[0]());
    await waitFor(() => expect(pending).toHaveLength(2));
    await act(async () => pending[1]());
    expect(footer()).toBe("2,999 samples · 2,999 selected");
  });
});

describe("selecting everything", () => {
  const selectAll = async (n: number) => {
    listing = many(n);
    render(<App />);
    click(await row(name(0)));
    fireEvent.keyDown(list(), { key: "a", ctrlKey: true });
  };

  it("takes the whole listing, loaded or not", async () => {
    await selectAll(1400);
    expect(await screen.findByText(/1,400 selected/)).toBeInTheDocument();
    expect(waveformName()).toBe(name(0));
    dragOut(await row(name(5)));
    await waitFor(() => expect(drags().map((d) => d.length)).toEqual([1400]));
  });

  it("does not let a late answer replace a newer selection", async () => {
    let finish = () => {};
    const answer = answers.listing_all;
    answers.listing_all = (args) => new Promise((done) => (finish = () => done(answer(args))));
    await selectAll(1400);
    await waitFor(() => expect(callsOf("listing_all")).toHaveLength(1));
    click(await row(name(2)));
    await act(async () => finish());
    expect(selectedNames()).toEqual([name(2)]);
    expect(screen.queryByText(/ selected|selecting…/)).toBeNull();
  });

  it("refuses to drag more files than the system can take at once", async () => {
    await selectAll(139_000);
    expect(await screen.findByText(/139,000 selected/)).toBeInTheDocument();
    dragOut(await row(name(5)));
    expect(await screen.findByText(/139,000 files are selected.*at most 2,000/)).toBeInTheDocument();
    expect(callsOf("start_drag")).toEqual([]);
  });

  it("drags exactly the limit", async () => {
    await selectAll(2000);
    await screen.findByText(/2,000 selected/);
    dragOut(await row(name(5)));
    await waitFor(() => expect(drags().map((d) => d.length)).toEqual([2000]));
  });
});

describe("scan failures (DESKTOP-10)", () => {
  it("shows an error event", async () => {
    render(<App />);
    await screen.findByText("Drums");
    emit({ kind: "scan", events: [{ type: "error", root: 1, message: "/lib: permission denied" }] });
    expect(await screen.findByText(/permission denied/)).toBeInTheDocument();
  });
});

describe("several messages", () => {
  const error = (message: string) => ({ type: "error" as const, root: 1, message });

  it("loses none of them and shows none twice", async () => {
    render(<App />);
    await screen.findByText("Drums");
    emit({ kind: "scan", events: [error("cannot read /lib/a"), error("cannot read /lib/b")] });
    emit({ kind: "scan", events: [error("cannot read /lib/b")] });
    expect(screen.getByText(/cannot read/)).toHaveTextContent("/lib/b");
    fireEvent.click(screen.getByRole("button", { name: "1 more" }));
    expect(screen.getByText(/cannot read/)).toHaveTextContent("/lib/a");
    expect(screen.queryByRole("button", { name: /more$/ })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Dismiss message" }));
    expect(screen.queryByText(/cannot read/)).toBeNull();
  });
});

describe("retraining that cannot proceed", () => {
  it("says why next to the button, until it works", async () => {
    answers.retrain = () => Promise.reject("retraining needs examples from at least two categories: set one");
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    fireEvent.click(screen.getByRole("button", { name: "Retrain now" }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Retraining needs examples from at least two categories: set one");
    expect(alert.closest("main")).not.toBeNull();
    answers.retrain = () => null;
    fireEvent.click(screen.getByRole("button", { name: "Retrain now" }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });
});

describe("progress with offline folders", () => {
  const counts = (root: number, c = {}) => ({ root, waiting: 0, done: 0, failed: 0, offlineWaiting: 0, offlineTotal: 0, ...c });

  it.each([
    [[counts(1)], "Nothing indexed yet"],
    [[counts(1, { done: 5 })], "Analysis complete: 5 done"],
    [[counts(1, { offlineWaiting: 120, offlineTotal: 300 })], "120 samples waiting for an offline folder"],
    [[counts(1, { offlineWaiting: 1, offlineTotal: 1 })], "1 sample waiting for an offline folder"],
    [[counts(1, { offlineTotal: 1 })], "1 sample in an offline folder"],
    [
      [counts(1, { offlineWaiting: 1000, offlineTotal: 1000 }), counts(2, { offlineWaiting: 200, offlineTotal: 200 }), counts(3, { done: 5 })],
      "5 done · 1,200 samples waiting for offline folders",
    ],
    [
      [counts(1, { waiting: 3, done: 5 }), counts(2, { offlineWaiting: 2, offlineTotal: 9 })],
      "Analyzing: 3 waiting, 5 done · 2 samples waiting for an offline folder",
    ],
  ])("shows them: case %#", async (roots, text) => {
    render(<App />);
    await screen.findByText("Drums");
    emit({ kind: "progress", roots, predictions: 0 });
    expect(document.querySelector(".progress-summary > span")).toHaveTextContent(new RegExp(`^${text}$`));
    // The bar is only there while something is being analyzed.
    expect(screen.queryByLabelText("Analysis progress") !== null).toBe(text.startsWith("Analyzing"));
  });

  it("notices when only the offline counts change", async () => {
    render(<App />);
    await screen.findByText("Drums");
    emit({ kind: "progress", roots: [counts(1)], predictions: 0 });
    emit({ kind: "progress", roots: [counts(1, { offlineWaiting: 2, offlineTotal: 2 })], predictions: 0 });
    expect(screen.getByText(/2 samples waiting/)).toBeInTheDocument();
  });

  it("forgets the counts of a removed folder", async () => {
    answers["plugin:dialog|message"] = () => "Remove folder";
    render(<App />);
    await screen.findByText("Drums");
    emit({ kind: "progress", roots: [counts(1, { done: 5 })], predictions: 0 });
    expect(screen.getByText(/5 done/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "remove" }));
    await waitFor(() => expect(screen.queryByText(/5 done/)).toBeNull());
  });
});

describe("a folder that goes offline and returns", () => {
  /** Two folders with one sample each; `set` changes the state of the second. */
  const start = async () => {
    const rows = [sample(1, "a.wav"), sample(2, "b.wav", 2)];
    let state: "available" | "offline" = "available";
    const reachable = () => rows.filter((r) => r.rootId === 1 || state === "available");
    listing = reachable();
    answers.list_roots = () => [
      { id: 1, path: "/lib", state: "available" },
      { id: 2, path: "/drive", state },
    ];
    answers.folder_tree = ({ root, prefix }) =>
      prefix ? [] : [{ name: `in ${root}`, path: "x", sampleCount: 1, waiting: 0, analyzed: 1, failed: 0, missing: 0 }];
    answers.similar = ({ reference }) => ({
      neighbors: reachable().filter((r) => r.sampleId !== reference).map((row) => ({ row, distance: 0 })),
      excludedWithoutVector: 0,
    });
    answers.peaks = ({ sample: id }) =>
      id === 2 && state === "offline" ? Promise.reject("the folder /drive is offline") : [];
    render(<App />);
    await screen.findByText("in 2");
    return (next: typeof state) => {
      state = next;
      listing = reachable();
      emit({ kind: "scan", events: [{ type: "rootState", root: 2, state }] });
    };
  };
  const later = { timeout: 3000 };

  it("refreshes the tree, the list and the Similar panel both times", async () => {
    const set = await start();
    click(await row("a.wav"));
    await within(similarPanel()).findByText("b.wav");

    set("offline");
    expect(await screen.findByText(/1 folder is offline/)).toHaveTextContent(/hidden until it is back.*nothing was deleted.*on purpose.*remove/i);
    expect(screen.queryByText("in 2")).toBeNull();
    await waitFor(() => expect(within(similarPanel()).queryByText("b.wav")).toBeNull(), later);
    await waitFor(() => expect(within(list()).queryByTitle("b.wav")).toBeNull(), later);

    set("available");
    await screen.findByText("in 2");
    expect(screen.queryByText(/is offline/)).toBeNull();
    await within(similarPanel()).findByText("b.wav", {}, later);
    await waitFor(() => expect(within(list()).getByTitle("b.wav")).toBeInTheDocument(), later);
  });

  it("keeps the hidden sample picked but out of the selection", async () => {
    const set = await start();
    click(await row("a.wav"));
    click(await row("b.wav"), { ctrlKey: true });
    await waitFor(() => expect(callsOf("peaks").map((c) => c.sample)).toEqual([2]));

    set("offline");
    await waitFor(() => expect(within(list()).queryByTitle("b.wav")).toBeNull(), later);
    expect(waveformName()).toBe("b.wav");
    expect(await screen.findByText("the folder /drive is offline")).toBeInTheDocument();
    dragOut(await row("a.wav"));
    await waitFor(() => expect(drags()).toEqual([["/lib/a.wav"]]));
    release();

    set("available");
    await waitFor(() => expect(within(list()).getByTitle("b.wav")).toBeInTheDocument(), later);
    await waitFor(() => expect(screen.queryByText("the folder /drive is offline")).toBeNull());
    expect(selectedNames()).toEqual(["a.wav"]);
    expect(document.querySelector(".error-text")).toBeNull();
  });

  it("drops a removed folder from the Similar panel", async () => {
    const set = await start();
    click(await row("a.wav"));
    await within(similarPanel()).findByText("b.wav");
    answers["plugin:dialog|message"] = () => "Remove folder";
    answers.remove_root = () => {
      answers.list_roots = () => [{ id: 1, path: "/lib", state: "available" }];
      set("offline");
    };
    fireEvent.click(screen.getAllByRole("button", { name: "remove" })[1]);
    await waitFor(() => expect(callsOf("remove_root")).toEqual([{ root: 2 }]));
    await waitFor(() => expect(within(similarPanel()).queryByText("b.wav")).toBeNull(), later);
  });
});

describe("pressing a row of a multi-selection (DESKTOP-11)", () => {
  const selectAll = async () => {
    listing = [sample(1, "a.wav"), sample(2, "b.wav"), sample(3, "c.wav")];
    render(<App />);
    click(await row("a.wav"));
    click(await row("c.wav"), { shiftKey: true });
    expect(selectedNames()).toEqual(["a.wav", "b.wav", "c.wav"]);
    calls = [];
  };

  it("reduces the selection to it on a plain click, and previews it once", async () => {
    await selectAll();
    click(await row("b.wav"));
    expect(selectedNames()).toEqual(["b.wav"]);
    expect(callsOf("play")).toEqual([{ sample: 2, start: 0 }]);
    dragOut(await row("b.wav"));
    await waitFor(() => expect(drags()).toEqual([["/lib/b.wav"]]));
  });

  it("drags the whole selection when the pointer moves", async () => {
    await selectAll();
    dragOut(await row("b.wav"));
    release();
    await waitFor(() => expect(drags()).toEqual([["/lib/a.wav", "/lib/b.wav", "/lib/c.wav"]]));
    expect(selectedNames()).toEqual(["a.wav", "b.wav", "c.wav"]);
  });
});

describe("key filter (DESKTOP-24)", () => {
  it("filters by major and minor keys together", async () => {
    render(<App />);
    await screen.findByText("Drums");
    fireEvent.click(screen.getByRole("button", { name: "Filters" }));
    const keys = within(screen.getByRole("group", { name: "Keys" }));
    fireEvent.click(keys.getByRole("button", { name: "C" }));
    fireEvent.click(keys.getByRole("button", { name: "minor" }));
    fireEvent.click(keys.getByRole("button", { name: "F#m" }));
    await waitFor(() => expect(callsOf("search").at(-1)?.filter.keys).toEqual(["C", "F#m"]));
    // The major selection is still visible from the minor keys.
    expect(keys.getByRole("button", { name: "major" })).toHaveAttribute("title", "Show major keys (filtering by C)");
  });
});

it("counts files as the list does, not identical ones once", async () => {
  answers.scope_summary = ({ scope }) => (scope.root === null ? { total: 9, analyzed: 9 } : { total: 7, analyzed: 7 });
  render(<App />);
  expect(await screen.findByPlaceholderText(/^Search (7|14) samples$/)).toBeInTheDocument();
  expect(document.querySelector(".root-count")).toHaveTextContent(/^7$/);
});

describe("filters above the list", () => {
  const lastFilter = () => callsOf("search").at(-1)?.filter;
  const button = (name: string) => screen.getByRole("button", { name });

  it("show what is set in the panel, take it back one by one, and open the panel again", async () => {
    render(<App />);
    await screen.findByText("Drums");
    fireEvent.click(button("Filters"));
    fireEvent.change(screen.getByLabelText("BPM min"), { target: { value: "120" } });
    fireEvent.change(screen.getByLabelText("BPM max"), { target: { value: "135" } });
    fireEvent.click(button("One-shots"));
    expect(button("Filters 2")).toBeInTheDocument();
    await waitFor(() => expect(lastFilter()).toMatchObject({ bpm: [120, 135], isLoop: false }));

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    button("Remove One-shots").focus();
    fireEvent.click(button("Remove One-shots"));
    expect(button("Remove BPM 120 to 135")).toHaveFocus();
    await waitFor(() => expect(lastFilter()).toMatchObject({ bpm: [120, 135], isLoop: null }));
    fireEvent.click(button("BPM 120 to 135"));
    expect(screen.getByLabelText("BPM min")).toHaveValue(120);
    button("Clear filters").focus();
    fireEvent.click(button("Clear filters"));
    expect(button("Filters")).toHaveFocus();
    await waitFor(() => expect(lastFilter()).toMatchObject({ bpm: null }));
    expect(screen.queryByRole("button", { name: "Clear filters" })).toBeNull();
  });

  it("have a chip for all loops, which All turns off", async () => {
    render(<App />);
    await screen.findByText("Drums");
    const chips = within(screen.getByRole("group", { name: "Categories" }));
    const chip = (name: string) => chips.getByRole("button", { name });
    fireEvent.click(chip("Loops"));
    await waitFor(() => expect(lastFilter()?.isLoop).toBe(true));
    expect(chip("All")).toHaveAttribute("aria-pressed", "false");
    fireEvent.click(chip("All"));
    await waitFor(() => expect(lastFilter()?.isLoop).toBe(null));
    expect(chip("All")).toHaveAttribute("aria-pressed", "true");
  });
});

describe("extra columns", () => {
  it("are off at first, and sorting falls back when theirs goes away", async () => {
    render(<App />);
    await screen.findByText("Drums");
    expect(screen.queryByRole("button", { name: "LUFS" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    const loudness = screen.getByRole("checkbox", { name: "Loudness" });
    fireEvent.click(loudness);
    fireEvent.click(screen.getByRole("button", { name: "LUFS" }));
    await waitFor(() => expect(callsOf("search").at(-1)?.sort.key).toBe("loudness"));
    fireEvent.click(loudness);
    await waitFor(() => expect(callsOf("search").at(-1)?.sort.key).toBe("path"));
    expect(screen.queryByRole("button", { name: "LUFS" })).toBeNull();
  });
});

describe("tempo of the shown loop", () => {
  const loop = (sampleId: number, relPath: string, tempo: Tempo): SampleRow => ({
    ...sample(sampleId, relPath),
    duration: 4,
    isLoop: true,
    tempo,
  });
  const named = (bpm: number): Tempo => ({ bpm, source: "name", auto: bpm, autoSource: "name" });
  const info = () => document.querySelector(".waveform-info")?.textContent;
  const tap = (name: "Halve tempo" | "Double tempo" | "Reset tempo") => fireEvent.click(screen.getByRole("button", { name }));
  /** Holds back the answers to `correct_bpm`; `fail` rejects one. */
  const deferSaves = () => {
    const pending: { done: () => Promise<void>; fail: () => Promise<void> }[] = [];
    answers.correct_bpm = () =>
      new Promise<void>((resolve, reject) =>
        pending.push({
          done: () => act(async () => resolve()),
          fail: () => act(async () => reject("the disk is full")),
        }),
      );
    return pending;
  };

  beforeEach(() => {
    // The same audio under two names, and another loop.
    listing = [loop(1, "a 120bpm.wav", named(120)), loop(1, "b 60bpm.wav", named(60)), loop(2, "c.wav", named(100))];
    neighbors = [loop(1, "b 60bpm.wav", named(60)), loop(3, "d.wav", named(90))];
  });

  it("changes every copy of the sample at once, and no other", async () => {
    const saves = deferSaves();
    render(<App />);
    click(await row("a 120bpm.wav"));
    expect(info()).toContain("120 BPM (from name)");
    tap("Double tempo");
    expect(info()).toContain("240 BPM (set by you)");
    expect(callsOf("correct_bpm")).toEqual([{ sample: 1, bpm: 240 }]);

    click(await row("b 60bpm.wav"));
    expect(info()).toContain("240 BPM (set by you)");
    click(await row("c.wav"));
    expect(info()).toContain("100 BPM (from name)");
    click(await within(similarPanel()).findByText("d.wav"));
    expect(info()).toContain("90 BPM (from name)");
    click(within(similarPanel()).getByText("b 60bpm.wav"));
    expect(info()).toContain("240 BPM (set by you)");
    await saves[0].done();
    expect(info()).toContain("240 BPM (set by you)");

    // Each name has its own automatic tempo.
    tap("Reset tempo");
    expect(info()).toContain("60 BPM (from name)");
    click(await row("a 120bpm.wav"));
    expect(info()).toContain("120 BPM (from name)");
  });

  it("keeps the choice when a page asked for before it arrives", async () => {
    render(<App />);
    click(await row("a 120bpm.wav"));
    let answer = () => {};
    const old = listing;
    answers.search = () => new Promise((done) => (answer = () => done({ rows: old.map((r) => ({ ...r })), total: 3 })));
    const before = callsOf("search").length;
    emit({ kind: "scan", events: [] });
    await waitFor(() => expect(callsOf("search").length).toBeGreaterThan(before), { timeout: 3000 });
    tap("Halve tempo");
    await act(async () => answer());
    expect(info()).toContain("60 BPM (set by you)");
  });

  it("resets a choice made before this start", async () => {
    listing = [loop(1, "a.wav", { bpm: 65, source: "you", auto: 130, autoSource: "folder" })];
    render(<App />);
    click(await row("a.wav"));
    expect(info()).toContain("65 BPM (set by you)");
    tap("Double tempo");
    expect(callsOf("correct_bpm")).toEqual([{ sample: 1, bpm: null }]);
    expect(info()).toContain("130 BPM (from folder)");
  });

  it("puts the old tempo back and says so when it was not saved", async () => {
    const saves = deferSaves();
    render(<App />);
    click(await row("a 120bpm.wav"));
    tap("Halve tempo");
    await saves[0].fail();
    expect(info()).toContain("120 BPM (from name)");
    expect(screen.getByText(/the disk is full/)).toBeInTheDocument();

    tap("Halve tempo");
    await saves[1].done();
    tap("Halve tempo");
    // Failing late does not touch the sample shown by then.
    click(await row("c.wav"));
    await saves[2].fail();
    expect(info()).toContain("100 BPM (from name)");
    click(await row("a 120bpm.wav"));
    expect(info()).toContain("60 BPM (set by you)");
  });

  it("ends on the last of several quick choices", async () => {
    const saves = deferSaves();
    render(<App />);
    click(await row("a 120bpm.wav"));
    tap("Double tempo");
    tap("Double tempo");
    tap("Reset tempo");
    tap("Halve tempo");
    tap("Halve tempo");
    expect(info()).toContain("30 BPM (set by you)");
    // One at a time, so that none can overtake another.
    expect(callsOf("correct_bpm")).toEqual([{ sample: 1, bpm: 240 }]);
    await saves[0].fail();
    expect(info()).toContain("30 BPM (set by you)");
    expect(callsOf("correct_bpm")).toEqual([{ sample: 1, bpm: 240 }, { sample: 1, bpm: 30 }]);
    await saves[1].done();
    expect(info()).toContain("30 BPM (set by you)");
    expect(callsOf("correct_bpm")).toHaveLength(2);
  });

  /** The BPM column, row by row. */
  const bpms = () => [...list().querySelectorAll(".sample-row .col-bpm")].map((c) => c.textContent);
  const loads = () => ["search", "folder_tree", "listing_gone"].map((cmd) => callsOf(cmd).length);
  /** Longer than a refresh of the list waits. */
  const settle = () => act(() => new Promise((r) => setTimeout(r, 2200)));

  it("shows the choice in the list at once, for every copy, and takes it back", async () => {
    const saves = deferSaves();
    render(<App />);
    click(await row("a 120bpm.wav"));
    expect(bpms()).toEqual(["120", "60", "100"]);
    tap("Double tempo");
    expect(bpms()).toEqual(["240", "240", "100"]);
    await saves[0].done();
    tap("Reset tempo");
    expect(bpms()).toEqual(["120", "60", "100"]);
    await saves[1].done();
    tap("Halve tempo");
    await saves[2].fail();
    expect(bpms()).toEqual(["120", "60", "100"]);
  });

  it("loads nothing again when the list does not depend on the BPM", async () => {
    render(<App />);
    click(await row("a 120bpm.wav"));
    await within(similarPanel()).findByText("d.wav");
    const before = loads();
    tap("Double tempo");
    await settle();
    expect(loads()).toEqual(before);
    expect(info()).toContain("240 BPM (set by you)");
  });

  it("loads the list again when it is sorted by BPM, once the choice is saved", async () => {
    const saves = deferSaves();
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: /^BPM/ }));
    await waitFor(() => expect(callsOf("search").at(-1)?.sort.key).toBe("bpm"));
    click(await row("a 120bpm.wav"));
    const before = callsOf("search").length;
    tap("Double tempo");
    await settle();
    expect(callsOf("search")).toHaveLength(before);

    listing = [listing[2], listing[0], listing[1]];
    await saves[0].done();
    await waitFor(() => expect(bpms()).toEqual(["100", "240", "240"]));
    expect(info()).toContain("240 BPM (set by you)");

    // A choice that was not saved changed nothing.
    const after = callsOf("search").length;
    tap("Halve tempo");
    await saves[1].fail();
    await settle();
    expect(callsOf("search")).toHaveLength(after);
  }, 10_000);

  it("loads a page again that was asked for before the choice was saved", async () => {
    render(<App />);
    click(await row("a 120bpm.wav"));
    const old = [listing[1], listing[2], listing[0]];
    let answer = () => {};
    const quick = answers.search;
    answers.search = () => new Promise((done) => (answer = () => done({ rows: old, total: 3 })));
    fireEvent.click(screen.getByRole("button", { name: /^BPM/ }));
    await waitFor(() => expect(callsOf("search").at(-1)?.sort.key).toBe("bpm"));
    listing = [...listing].reverse();
    answers.search = quick;
    tap("Double tempo");
    await settle();
    await act(async () => answer());
    await settle();
    expect(bpms()).toEqual(["100", "240", "240"]);
  }, 15_000);

  it("loads a page again that was asked for before a category was corrected", async () => {
    answers.categories = () => [{ id: "kick", name: "Kick" }];
    answers.correct_category = () => false;
    render(<App />);
    await row("a 120bpm.wav");
    const old = [...listing];
    let answer = () => {};
    const quick = answers.search;
    answers.search = () => new Promise((done) => (answer = () => done({ rows: old, total: 3 })));
    emit({ kind: "scan", events: [] });
    await settle();
    answers.search = quick;
    listing = listing.slice(1);
    fireEvent.change(screen.getByLabelText("Category for c.wav"), { target: { value: "kick" } });
    await settle();
    await act(async () => answer());
    await settle();
    expect(within(list()).queryByTitle("a 120bpm.wav")).toBeNull();
  }, 15_000);

  it("keeps the shown loop when a choice takes it out of a BPM filter", async () => {
    render(<App />);
    fireEvent.click(screen.getByRole("button", { name: "Filters" }));
    fireEvent.change(screen.getByLabelText("BPM max"), { target: { value: "130" } });
    await waitFor(() => expect(callsOf("search").at(-1)?.filter.bpm).toEqual([0, 130]));
    click(await row("a 120bpm.wav"));
    answers.correct_bpm = () => void (listing = listing.filter((r) => r.sampleId !== 1));
    tap("Double tempo");
    await waitFor(() => expect(within(list()).queryByTitle("a 120bpm.wav")).toBeNull(), { timeout: 3000 });
    expect(bpms()).toEqual(["100"]);
    expect(selectedNames()).toEqual([]);
    expect(info()).toContain("240 BPM (set by you)");
    tap("Reset tempo");
    expect(info()).toContain("120 BPM (from name)");
  });

  it("keeps the tempo of a shown sample that is not in the list when another folder is removed", async () => {
    answers["plugin:dialog|message"] = () => "Remove folder";
    answers.remove_root = () => null;
    answers.list_roots = () => [
      { id: 1, path: "/lib", state: "available" },
      { id: 2, path: "/other", state: "available" },
    ];
    neighbors = [{ ...loop(9, "far.wav", named(90)), rootId: 2 }];
    render(<App />);
    click(await row("a 120bpm.wav"));
    click(await within(similarPanel()).findByText("far.wav"));
    tap("Double tempo");
    await act(async () => {});
    fireEvent.click(screen.getAllByRole("button", { name: "remove" })[0]);
    await waitFor(() => expect(callsOf("remove_root")).toEqual([{ root: 1 }]));
    await act(async () => {});
    expect(info()).toContain("180 BPM (set by you)");
  });

  it("keeps a tempo choice in the list when another folder is removed", async () => {
    answers["plugin:dialog|message"] = () => "Remove folder";
    answers.remove_root = () => null;
    answers.list_roots = () => [
      { id: 1, path: "/lib", state: "available" },
      { id: 2, path: "/other", state: "available" },
    ];
    render(<App />);
    click(await row("a 120bpm.wav"));
    tap("Double tempo");
    await act(async () => {});
    // The list is not answered again, as when the engine is slow.
    answers.search = () => new Promise(() => {});
    fireEvent.click(screen.getAllByRole("button", { name: "remove" })[1]);
    await waitFor(() => expect(callsOf("remove_root")).toEqual([{ root: 2 }]));
    await act(async () => {});
    click(await row("c.wav"));
    click(await row("a 120bpm.wav"));
    expect(info()).toContain("240 BPM (set by you)");
  });

  it("does not hand a choice on to a new sample with the id of a removed one", async () => {
    answers["plugin:dialog|message"] = () => "Remove folder";
    render(<App />);
    click(await row("a 120bpm.wav"));
    tap("Double tempo");
    await waitFor(() => expect(callsOf("correct_bpm")).toHaveLength(1));
    await act(async () => {});
    answers.remove_root = () => void (listing = [loop(1, "new.wav", named(80))]);
    fireEvent.click(screen.getByRole("button", { name: "remove" }));
    await waitFor(() => expect(callsOf("remove_root")).toHaveLength(1));
    click(await row("new.wav"));
    expect(info()).toContain("80 BPM (from name)");
  });
});

describe("loops at the project's tempo", () => {
  const loop = (sampleId: number, relPath: string, bpm: number): SampleRow => ({
    ...sample(sampleId, relPath),
    duration: 4,
    isLoop: true,
    tempo: { bpm, source: "name", auto: bpm, autoSource: "name" },
  });
  const heard = (bpm: number, repeat = false, projectBpm = 100, mode = "repitch", oneShot = false) => ({
    tempo: { bpm, projectBpm, mode, oneShot },
    repeat,
  });
  const check = (name: string) => fireEvent.click(screen.getByRole("checkbox", { name }));
  const setBpm = (value: string) => {
    const field = screen.getByRole("spinbutton", { name: "Project BPM" });
    fireEvent.change(field, { target: { value } });
    fireEvent.keyDown(field, { key: "Enter" });
  };
  const settle = () => act(async () => {});

  let kept: Map<string, string>;
  beforeEach(() => {
    kept = new Map([["project.bpm", "100"]]);
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => kept.get(key) ?? null,
      setItem: (key: string, value: string) => void kept.set(key, value),
    });
    listing = [loop(1, "a.wav", 120), sample(2, "kick.wav"), loop(3, "c.wav", 90)];
    answers.play = ({ start }) => ({ at: start, seconds: 4, speed: 0.25 });
    answers.change_heard = () => ({ at: 0.5, seconds: 4, speed: 0.25 });
  });
  afterEach(() => vi.unstubAllGlobals());

  it("asks for nothing new while everything is off", async () => {
    render(<App />);
    dragOut(await row("a.wav"));
    await waitFor(() => expect(drags()).toHaveLength(1));
    expect(callsOf("play")).toEqual([{ sample: 1, start: 0 }]);
    expect(Object.keys(callsOf("start_drag")[0]).sort()).toEqual(["paths", "press"]);
    await act(() => new Promise((done) => setTimeout(done, 400)));
    expect(callsOf("prepare_loop")).toEqual([]);
    expect(callsOf("change_heard")).toEqual([]);
  });

  it("plays loops at it, one-shots as they are, and keeps the settings", async () => {
    const { unmount } = render(<App />);
    check("Project BPM on");
    check("Loop");
    unmount();
    render(<App />);
    click(await row("a.wav"));
    click(await row("kick.wav"));
    expect(callsOf("play")).toEqual([
      { sample: 1, start: 0, heard: heard(120, true) },
      { sample: 2, start: 0 },
    ]);
  });

  it("takes a typed BPM for a one-shot, which then follows the project", async () => {
    kept.set("project.on", "true");
    render(<App />);
    click(await row("kick.wav"));
    await settle();
    expect(screen.getByText("No BPM, so it plays as it is")).toBeInTheDocument();
    const field = screen.getByRole("spinbutton", { name: "Sample BPM" });
    fireEvent.change(field, { target: { value: "7" } });
    expect(field).toBeInvalid();
    fireEvent.change(field, { target: { value: "70" } });
    fireEvent.keyDown(field, { key: "Enter" });
    await settle();
    expect(callsOf("correct_bpm")).toEqual([{ sample: 2, bpm: 70 }]);
    expect(callsOf("change_heard")).toEqual([{ sample: 2, heard: heard(70, false, 100, "repitch", true) }]);
    dragOut(await row("kick.wav"));
    await waitFor(() => expect(drags()).toHaveLength(1));
    expect(callsOf("start_drag")[0]).toMatchObject({ project: { bpm: 100, choices: { 2: 70 } } });
    setBpm("70");
    await settle();
    expect(screen.getByText("Already fits 70 BPM")).toBeInTheDocument();
    fireEvent.change(field, { target: { value: "" } });
    fireEvent.blur(field);
    await settle();
    expect(callsOf("correct_bpm").at(-1)).toEqual({ sample: 2, bpm: null });
  });

  it("stretches what is playing, rendered ahead and dragged", async () => {
    kept.set("project.on", "true");
    render(<App />);
    click(await row("a.wav"));
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Stretch" }));
    await settle();
    expect(callsOf("change_heard")).toEqual([{ sample: 1, heard: heard(120, false, 100, "stretch") }]);
    await waitFor(() => expect(callsOf("prepare_loop").at(-1)?.tempo.mode).toBe("stretch"));
    dragOut(await row("a.wav"));
    await waitFor(() => expect(drags()).toHaveLength(1));
    expect(callsOf("start_drag")[0]).toMatchObject({ project: { bpm: 100, mode: "stretch" } });
    release();
    // The player hands over what it plays, too.
    dragOut(screen.getByTestId("waveform-track"));
    await waitFor(() => expect(drags()).toHaveLength(2));
    expect(callsOf("start_drag")[1]).toMatchObject({ paths: ["/lib/a.wav"], project: { bpm: 100, mode: "stretch" } });
    expect(kept.get("project.mode")).toBe("stretch");
  });

  it("quantizes what is playing and dragged, without a project BPM", async () => {
    const { container } = render(<App />);
    click(await row("a.wav"));
    await settle();
    expect(callsOf("hits")).toEqual([]);
    check("Quantize");
    await settle();
    fireEvent.change(screen.getByRole("combobox", { name: "Quantize strength" }), { target: { value: "50" } });
    await settle();
    const quantize = { to: "1/16", strength: 50 };
    const tempo = { ...heard(120).tempo, mode: "original", quantize };
    expect(callsOf("change_heard").at(-1)).toEqual({ sample: 1, heard: { tempo, repeat: false } });
    await waitFor(() => expect(callsOf("prepare_loop").at(-1)).toEqual({ sample: 1, tempo }));
    await waitFor(() => expect(container.querySelector(".hit-marks")).not.toBeNull());
    dragOut(await row("a.wav"));
    await waitFor(() => expect(drags()).toHaveLength(1));
    expect(callsOf("start_drag")[0]).toMatchObject({ project: { mode: "original", quantize } });
    expect(kept.get("quantize.strength")).toBe("50");
    check("Quantize");
    await settle();
    expect(callsOf("change_heard").at(-1)).toEqual({ sample: 1, heard: { tempo: null, repeat: false } });
    expect(container.querySelector(".hit-marks")).toBeNull();
  });

  it("applies every change to what is playing, from where it is", async () => {
    render(<App />);
    click(await row("a.wav"));
    await settle();
    check("Project BPM on");
    await settle();
    setBpm("110");
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Double tempo" }));
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Original" }));
    await settle();
    expect(callsOf("change_heard")).toEqual([
      { sample: 1, heard: heard(120) },
      { sample: 1, heard: heard(120, false, 110) },
      { sample: 1, heard: heard(240, false, 110) },
      { sample: 1, heard: { tempo: null, repeat: false } },
    ]);
    expect(callsOf("play")).toHaveLength(1);
  });

  it("waits for the answer before the next change, and skips those in between", async () => {
    kept.set("project.on", "true");
    let answer = () => {};
    answers.play = () => new Promise((done) => (answer = () => done({ at: 0, seconds: 4, speed: 0.25 })));
    render(<App />);
    click(await row("a.wav"));
    setBpm("110");
    setBpm("111");
    setBpm("112");
    await settle();
    expect(callsOf("change_heard")).toEqual([]);
    await act(async () => answer());
    expect(callsOf("change_heard")).toEqual([{ sample: 1, heard: heard(120, false, 112) }]);
  });

  it("changes nothing after a stop or for the sample before", async () => {
    kept.set("project.on", "true");
    let answer = () => {};
    answers.play = () => new Promise((done) => (answer = () => done(null)));
    render(<App />);
    click(await row("a.wav"));
    setBpm("110");
    click(await row("c.wav"));
    await act(async () => answer());
    setBpm("115");
    fireEvent.click(screen.getByRole("button", { name: "Pause" }));
    await act(async () => answer());
    setBpm("120");
    await settle();
    expect(callsOf("change_heard")).toEqual([]);
  });

  it("does not take a loop that is still being rendered for one that has ended", async () => {
    kept.set("project.on", "true");
    let answer = () => {};
    answers.play = () => new Promise((done) => (answer = () => done({ at: 0, seconds: 4, speed: 0.25 })));
    answers.player_state = () => ({ playing: null });
    render(<App />);
    click(await row("a.wav"));
    await act(() => new Promise((done) => setTimeout(done, 700)));
    expect(callsOf("player_state")).toEqual([]);
    await act(async () => answer());
    await waitFor(() => expect(callsOf("player_state").length).toBeGreaterThan(0), { timeout: 2000 });
  });

  it("renders the shown loop ahead, once the choice has settled", async () => {
    kept.set("project.on", "true");
    render(<App />);
    click(await row("a.wav"));
    click(await row("c.wav"));
    await waitFor(() => expect(callsOf("prepare_loop")).toHaveLength(1));
    expect(callsOf("prepare_loop")).toEqual([{ sample: 3, tempo: { bpm: 90, projectBpm: 100, mode: "repitch", oneShot: false } }]);
  });

  it.each([
    ["a one-shot is chosen", async () => click(await row("kick.wav"))],
    ["it is switched off", async () => check("Project BPM on")],
    ["another loop is chosen", async () => click(await row("c.wav"))],
  ])("ends rendering ahead when %s", async (_, action) => {
    kept.set("project.on", "true");
    answers.prepare_loop = () => new Promise(() => {});
    render(<App />);
    click(await row("a.wav"));
    await waitFor(() => expect(callsOf("prepare_loop")).toHaveLength(1));
    expect(callsOf("cancel_prepare")).toEqual([]);
    await action();
    await waitFor(() => expect(callsOf("cancel_prepare")).toHaveLength(1));
  });

  it("has nothing to end once the loop is ready", async () => {
    kept.set("project.on", "true");
    render(<App />);
    click(await row("a.wav"));
    await waitFor(() => expect(callsOf("prepare_loop")).toHaveLength(1));
    await settle();
    click(await row("kick.wav"));
    await settle();
    expect(callsOf("cancel_prepare")).toEqual([]);
  });

  it("drags at it, with the tempos chosen in this session", async () => {
    kept.set("project.on", "true");
    answers.correct_bpm = () => new Promise(() => {});
    render(<App />);
    click(await row("a.wav"));
    fireEvent.click(screen.getByRole("button", { name: "Halve tempo" }));
    dragOut(await row("a.wav"));
    await waitFor(() => expect(drags()).toHaveLength(1));
    expect(callsOf("start_drag")[0]).toMatchObject({ paths: ["/lib/a.wav"], project: { bpm: 100, mode: "repitch", choices: { 1: 60 } } });
  });

  it("marks no text on the way out while the loops are rendered", async () => {
    kept.set("project.on", "true");
    answers.start_drag = () => new Promise(() => {});
    render(<App />);
    const pressed = await row("a.wav");
    const root = document.documentElement;
    expect(root).not.toHaveClass("dragging-out");
    window.getSelection()?.selectAllChildren(document.body);
    dragOut(pressed);
    expect(root).toHaveClass("dragging-out");
    expect(window.getSelection()?.rangeCount).toBe(0);
    release();
    expect(root).not.toHaveClass("dragging-out");
    // The release after a native drag may never arrive.
    dragOut(pressed);
    fireEvent.pointerMove(window, { buttons: 0 });
    expect(root).not.toHaveClass("dragging-out");
  });

  it("says when loops were left out or not ready", async () => {
    kept.set("project.on", "true");
    answers.start_drag = () => ({ count: 1, skipped: [], unreadable: ["/lib/a.wav: junk"], unfinished: false });
    render(<App />);
    dragOut(await row("a.wav"));
    expect(await screen.findByText(/could not be read: \/lib\/a.wav: junk/)).toBeTruthy();
    release();
    answers.start_drag = () => ({ count: 0, skipped: [], unreadable: [], unfinished: true });
    dragOut(await row("c.wav"));
    expect(await screen.findByText(/were not ready when you let go/)).toBeTruthy();
  });
});

describe("the space key", () => {
  const row = async (name: string) => (await screen.findByText(name)).closest("[role=row]") as Element;
  const click = (at: Element) => fireEvent.pointerDown(at, { button: 0 });
  const space = (at: Element = document.body, init = {}) => fireEvent.keyDown(at, { key: " ", ...init });
  const button = (name: string) => screen.getByRole("button", { name });

  beforeEach(() => {
    listing = [{ ...sample(1, "a.wav"), duration: 100 }, sample(2, "b.wav")];
    answers.play = () => null;
    answers.stop = () => null;
  });

  it("pauses, and goes on from there", async () => {
    render(<App />);
    click(await row("a.wav"));
    await act(() => new Promise((done) => setTimeout(done, 300)));
    // Not twice for a key that is held down.
    space();
    space(document.body, { repeat: true });
    expect(callsOf("stop")).toHaveLength(1);
    expect(button("Play")).toBeEnabled();
    await act(() => new Promise((done) => setTimeout(done, 100)));
    space();
    const [first, second] = callsOf("play");
    expect(first).toMatchObject({ sample: 1, start: 0 });
    expect(second.sample).toBe(1);
    expect(second.start).toBeGreaterThanOrEqual(0.003);
    expect(second.start).toBeLessThan(0.02);
    // The button does the same.
    fireEvent.click(button("Pause"));
    fireEvent.click(button("Play"));
    expect(callsOf("play")[2].start).toBeGreaterThanOrEqual(second.start);
    // Another sample, and the same one clicked again, start at the beginning.
    space();
    click(await row("b.wav"));
    click(await row("a.wav"));
    expect(callsOf("play").slice(3).map((c) => [c.sample, c.start])).toEqual([[2, 0], [1, 0]]);
  });

  it("plays a sample that has ended again", async () => {
    listing[1] = { ...listing[1], duration: 0.05 };
    render(<App />);
    click(await row("b.wav"));
    await act(() => new Promise((done) => setTimeout(done, 100)));
    space();
    expect(callsOf("stop")).toEqual([]);
    expect(callsOf("play").map((c) => c.start)).toEqual([0, 0]);
  });

  it("is left alone where it types, and on a button reached with Tab", async () => {
    render(<App />);
    click(await row("a.wav"));
    const search = screen.getByRole("searchbox", { name: "Text search" });
    expect(space(search)).toBe(true);
    const mute = button("Mute");
    fireEvent.keyDown(mute, { key: "Tab" });
    expect(space(mute)).toBe(true);
    expect(callsOf("stop")).toEqual([]);
    // After a click the button only happens to have the focus.
    fireEvent.pointerDown(mute);
    expect(space(mute)).toBe(false);
    expect(callsOf("stop")).toHaveLength(1);
    expect(space(screen.getByRole("slider", { name: "Volume" }))).toBe(false);
    expect(callsOf("play")).toHaveLength(2);
  });
});
