import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import html from "../../index.html?raw";

const KEY = "theme";
const shown = () => document.documentElement.dataset.theme;

/** The desktop's light/dark setting; returns a function that changes it. */
function desktop(light: boolean) {
  const listeners = new Set<() => void>();
  const query = {
    matches: light,
    addEventListener: (_: string, fn: () => void) => listeners.add(fn),
  };
  vi.stubGlobal("matchMedia", (text: string) => {
    expect(text).toBe("(prefers-color-scheme: light)");
    return query;
  });
  return (next: boolean) => {
    query.matches = next;
    listeners.forEach((fn) => fn());
  };
}

/** The module as a fresh start of the app loads it. */
async function start() {
  vi.resetModules();
  return import("./theme");
}

/** Node has its own, unusable `localStorage`, which hides the one of jsdom. */
const workingStorage = () => {
  const items = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => items.get(key) ?? null,
    setItem: (key: string, value: string) => void items.set(key, value),
    removeItem: (key: string) => void items.delete(key),
  });
};
const brokenStorage = () => {
  const fail = () => {
    throw new Error("denied");
  };
  vi.stubGlobal("localStorage", { getItem: fail, setItem: fail, removeItem: fail });
};

beforeEach(() => {
  workingStorage();
  delete document.documentElement.dataset.theme;
});
afterEach(() => vi.unstubAllGlobals());

describe("theme choice", () => {
  it("follows the desktop's setting while set to System", async () => {
    const change = desktop(true);
    const { chooseTheme } = await start();
    expect(shown()).toBe("light");
    change(false);
    expect(shown()).toBe("dark");
    chooseTheme("warm");
    change(true);
    expect(shown()).toBe("warm");
    chooseTheme("system");
    expect(shown()).toBe("light");
  });

  it("keeps the choice for the next start", async () => {
    desktop(true);
    (await start()).chooseTheme("grey");
    expect((await start()).savedTheme()).toBe("grey");
    expect(shown()).toBe("grey");
    (await start()).chooseTheme("system");
    expect((await start()).savedTheme()).toBe("system");
  });

  it("uses System for an unknown name", async () => {
    desktop(true);
    localStorage.setItem(KEY, "no-such-theme");
    expect((await start()).savedTheme()).toBe("system");
    expect(shown()).toBe("light");
  });

  it("still switches when localStorage throws", async () => {
    desktop(false);
    brokenStorage();
    const { chooseTheme } = await start();
    expect(shown()).toBe("dark");
    chooseTheme("light");
    expect(shown()).toBe("light");
  });

  it("works without matchMedia", async () => {
    vi.stubGlobal("matchMedia", undefined);
    await start();
    expect(shown()).toBe("dark");
  });
});

describe("the script in index.html", () => {
  // It runs before the first paint and cannot import the module.
  const runScript = async () => {
    const { THEMES } = await start();
    delete document.documentElement.dataset.theme;
    const code = /<script>([\s\S]*?)<\/script>/.exec(html)?.[1] ?? "";
    new Function(code.replace("__THEMES__", JSON.stringify(THEMES.map((t) => t.id))))();
    return shown();
  };

  it("comes before anything that can paint", () => {
    expect(html.indexOf("<script>")).toBeGreaterThan(0);
    expect(html.indexOf("<script>")).toBeLessThan(html.indexOf("<body>"));
  });

  it.each([true, false])("picks the same theme as the app (desktop light: %s)", async (light) => {
    desktop(light);
    const { THEMES } = await start();
    for (const saved of [null, "system", "no-such-theme", ...THEMES.map((t) => t.id)]) {
      if (saved === null) localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, saved);
      await start();
      const app = shown();
      expect(await runScript()).toBe(app);
    }
    brokenStorage();
    expect(await runScript()).toBe(light ? "light" : "dark");
  });
});
