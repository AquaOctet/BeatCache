// Every theme defines every variable, and the colours are readable on each
// background they are used on.

import { describe, expect, it } from "vitest";
import { THEMES } from "./lib/theme";
import styles from "./styles.css?raw";
import css from "./themes.css?raw";

const plain = (text: string) => text.replace(/\/\*[\s\S]*?\*\//g, "");
const blocks = new Map(
  [...plain(css).matchAll(/([^{}]+)\{([^{}]*)\}/g)].map(([, selector, body]) => [
    /data-theme="([^"]+)"/.exec(selector)?.[1] ?? selector.trim(),
    new Map([...body.matchAll(/([\w-]+)\s*:\s*([^;]+);/g)].map(([, name, value]) => [name, value.trim()])),
  ]),
);
const names = [...new Set([...blocks.values()].flatMap((b) => [...b.keys()]))].sort();
const block = (theme: string) => blocks.get(theme) ?? new Map<string, string>();

function luminance(hex: string): number {
  if (!/^#[0-9a-f]{6}$/i.test(hex)) throw new Error(`not a #rrggbb colour: ${hex}`);
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
function contrast(a: string, b: string): number {
  const [low, high] = [luminance(a), luminance(b)].sort((x, y) => x - y);
  return (high + 0.05) / (low + 0.05);
}

/** A #rrggbbaa colour as it looks on this background. */
function over(colour: string, background: string): string {
  if (!/^#[0-9a-f]{8}$/i.test(colour)) throw new Error(`not a #rrggbbaa colour: ${colour}`);
  const part = (hex: string, i: number) => parseInt(hex.slice(i, i + 2), 16);
  const alpha = part(colour, 7) / 255;
  const mix = (i: number) => Math.round(part(colour, i) * alpha + part(background, i) * (1 - alpha));
  return `#${[1, 3, 5].map((i) => mix(i).toString(16).padStart(2, "0")).join("")}`;
}

/** Where rows, and so most text and all badges, can stand. */
const ROWS = ["--bg", "--panel", "--hover", "--selection"];
/** Colours, the backgrounds they are used on, and the contrast they need. */
/** Sizes in the list, set in styles.css or by SampleList. */
const LAYOUT = ["category", "number", "state", "more", "width"].map((name) => `--list-${name}`);

const PAIRS: [string[], string[], number][] = [
  [["--fg", "--muted"], [...ROWS, "--raised", "--field", "--notice"], 4.5],
  [["--danger"], [...ROWS, "--raised"], 4.5],
  [["--warning", "--ok", "--badge-uncertain", "--badge-missing", "--badge-loop"], ROWS, 4.5],
  [["--badge-uncertain", "--accent"], ["--field"], 4.5],
  [["--accent"], ["--bg", "--panel", "--raised", "--selection"], 4.5],
  [["--on-accent"], ["--accent"], 4.5],
  [["--focus"], [...ROWS, "--raised", "--field", "--notice"], 3],
  // A button on a notice or on a highlighted row has the same border.
  [["--control-border"], [...ROWS, "--raised", "--field", "--notice"], 3],
  [["--accent"], ["--meter", ...ROWS], 3],
  [["--waveform", "--waveform-playing"], ["--waveform-bg"], 3],
  [["--playhead"], ["--waveform-bg", "--waveform-playing"], 3],
  // The numbers stand in the strip above the waveform.
  [["--grid-label"], ["--panel"], 4.5],
];

describe("themes.css", () => {
  it("has one block for each theme in the list", () => {
    expect([...blocks.keys()].sort()).toEqual(THEMES.map((t) => t.id).sort());
  });

  it.each(THEMES)("$name defines every variable and its color-scheme", ({ id, scheme }) => {
    expect([...block(id).keys()].sort()).toEqual(names);
    expect(block(id).get("color-scheme")).toBe(scheme);
  });

  it("defines every variable the styles use", () => {
    const used = new Set([...plain(styles).matchAll(/var\((--[\w-]+)/g)].map((m) => m[1]));
    expect([...used].filter((name) => !names.includes(name) && !LAYOUT.includes(name))).toEqual([]);
  });

  it.each(THEMES)("$name is readable", ({ id }) => {
    const theme = block(id);
    const low: string[] = [];
    for (const [colours, backgrounds, min] of PAIRS) {
      for (const colour of colours) {
        for (const on of backgrounds) {
          const ratio = contrast(theme.get(colour) ?? "", theme.get(on) ?? "");
          if (ratio < min) low.push(`${colour} on ${on}: ${ratio.toFixed(2)}, needs ${min}`);
        }
      }
    }
    expect(low).toEqual([]);
  });

  it.each(THEMES)("$name shows which row the pointer is on", ({ id }) => {
    const color = (name: string) => block(id).get(name) ?? "";
    for (const under of ["--bg", "--panel"]) {
      expect(contrast(color("--hover"), color(under)), under).toBeGreaterThan(1.05);
    }
  });

  it("High contrast has at least 7:1 for text and 4.5:1 for the rest, area borders included", () => {
    const theme = block("contrast");
    const pairs: typeof PAIRS = [...PAIRS, [["--border"], ["--bg", "--panel"], 3]];
    const low = pairs.flatMap(([colours, backgrounds, min]) =>
      colours.flatMap((colour) =>
        backgrounds
          .map((on) => ({ colour, on, ratio: contrast(theme.get(colour) ?? "", theme.get(on) ?? "") }))
          .filter(({ ratio }) => ratio < (min === 4.5 ? 7 : 4.5)),
      ),
    );
    expect(low).toEqual([]);
  });

  // The lines are translucent, so that they show on the waveform too and never
  // cut it up.
  it.each(THEMES)("$name grades the grid lines, on the waveform and beside it", ({ id }) => {
    const theme = block(id);
    const ratios = (on: string) => {
      const background = theme.get(on) ?? "";
      return ["--grid-bar", "--grid-beat", "--grid-sub"].map((line) => contrast(over(theme.get(line) ?? "", background), background));
    };
    for (const on of ["--waveform-bg", "--waveform", "--waveform-playing"]) {
      const [bar, beat, sub] = ratios(on);
      expect(bar / beat, on).toBeGreaterThan(1.15);
      expect(beat / sub, on).toBeGreaterThan(1.1);
      expect(sub, on).toBeGreaterThan(1.05);
    }
    expect(ratios("--waveform-bg")[0]).toBeGreaterThanOrEqual(3);
    // What the lines leave of the waveform still stands out from its background.
    for (const wave of ["--waveform", "--waveform-playing"]) {
      for (const line of ["--grid-bar", "--grid-beat", "--grid-sub"]) {
        const covered = over(theme.get(line) ?? "", theme.get(wave) ?? "");
        expect(contrast(covered, theme.get("--waveform-bg") ?? ""), `${line} on ${wave}`).toBeGreaterThanOrEqual(3);
      }
    }
  });
});

describe("colours outside themes.css", () => {
  const sources = import.meta.glob<string>(["./**/*.{ts,tsx,css}", "!./**/*.test.*", "!./themes.css", "!./test/**"], {
    query: "?raw",
    import: "default",
    eager: true,
  });
  const literal = /["'`:\s(](#[0-9a-f]{3,8}|(?:rgb|hsl|hwb|lab|lch|oklab|oklch|color-mix)a?\(.*?\))/gi;
  const named = /:[^;{]*\b(white|black|gr[ae]y|silver|red|green|blue|yellow|orange|purple|pink|brown|cyan|teal|navy)\b/gi;

  it("there are none", () => {
    expect(sources["./styles.css"]).toContain("var(--");
    const found = Object.entries(sources).flatMap(([file, text]) => [
      ...[...plain(text).matchAll(literal)].map((m) => `${file}: ${m[1]}`),
      ...(file.endsWith(".css") ? [...plain(text).matchAll(named)].map((m) => `${file}: ${m[1]}`) : []),
    ]);
    expect(found).toEqual([]);
  });
});
