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

/** Where rows, and so most text and all badges, can stand. */
const ROWS = ["--bg", "--panel", "--hover", "--selection"];
/** Colours, the backgrounds they are used on, and the contrast they need. */
const PAIRS: [string[], string[], number][] = [
  [["--fg", "--muted"], [...ROWS, "--raised", "--field", "--notice"], 4.5],
  [["--danger"], [...ROWS, "--raised"], 4.5],
  [["--warning", "--ok", "--badge-uncertain", "--badge-missing", "--badge-loop"], ROWS, 4.5],
  [["--accent"], ["--bg", "--panel", "--raised", "--selection"], 4.5],
  [["--on-accent"], ["--accent"], 4.5],
  [["--focus"], [...ROWS, "--raised", "--field", "--notice"], 3],
  // A button on a notice or on a highlighted row has the same border.
  [["--control-border"], [...ROWS, "--raised", "--field", "--notice"], 3],
  [["--accent"], ["--meter", ...ROWS], 3],
  [["--waveform", "--waveform-playing"], ["--waveform-bg"], 3],
  [["--playhead"], ["--waveform-bg", "--waveform-playing"], 3],
  [["--grid-bar"], ["--waveform-bg"], 3],
  [["--grid-label"], ["--waveform-bg"], 4.5],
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
    expect([...used].filter((name) => !names.includes(name))).toEqual([]);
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

  it.each(THEMES)("$name ranks the grid lines bar, beat, sub", ({ id }) => {
    const [bar, beat, sub] = ["--grid-bar", "--grid-beat", "--grid-sub"].map((line) =>
      contrast(block(id).get(line) ?? "", block(id).get("--waveform-bg") ?? ""),
    );
    expect(bar).toBeGreaterThan(beat);
    expect(beat).toBeGreaterThan(sub);
    expect(sub).toBeGreaterThan(1.2);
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
