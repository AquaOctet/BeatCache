import { mockIPC } from "@tauri-apps/api/mocks";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import SettingsMenu from "./SettingsMenu";

const HOUR = 3_600_000;
const START = 1_800_000_000_000;
const PAGE = "https://gitlab.com/void-realm-solutions/sample-organizer-downloads/-/releases/";

let version: unknown;
let opened: unknown[];
let openFails: boolean;
const get = vi.fn<typeof fetch>();

const answer = (body: unknown, status = 200) =>
  get.mockImplementation(async () => new Response(JSON.stringify(body), { status }));
const releases = (...tags: string[]) => answer(tags.map((tag_name) => ({ tag_name, upcoming_release: false })));
const wait = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
const click = async (name: string | RegExp) => {
  fireEvent.click(screen.getByRole("button", { name }));
  await wait(0);
};
/** Starts the app and lets the first check happen, if there is one. */
const start = async (packaged = true) => {
  const app = render(<SettingsMenu packaged={packaged} />);
  await wait(0); // the version arrives
  await wait(10_000);
  return app;
};
const note = () => screen.queryByRole("button", { name: /^Download/ });

beforeEach(() => {
  vi.useFakeTimers({ now: START });
  // Node has its own, unusable `localStorage`, which hides the one of jsdom.
  const items = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => items.get(key) ?? null,
    setItem: (key: string, value: string) => void items.set(key, value),
  });
  version = "0.1.1";
  opened = [];
  openFails = false;
  mockIPC((cmd, args) => {
    if (cmd === "plugin:app|version") return version;
    if (cmd === "plugin:opener|open_url") {
      if (openFails) throw new Error("no browser");
      opened.push((args as { url: string }).url);
    }
  });
  get.mockReset();
  releases("v0.1.1");
  vi.stubGlobal("fetch", get);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("the automatic check", () => {
  it("comes after the interface, and sends nothing but the question", async () => {
    render(<SettingsMenu packaged />);
    await wait(0);
    expect(screen.getByRole("button", { name: "Settings" })).toBeVisible();
    expect(get).not.toHaveBeenCalled();
    await wait(10_000);
    expect(get).toHaveBeenCalledTimes(1);
    const [url, options] = get.mock.calls[0];
    expect(url).toBe("https://gitlab.com/api/v4/projects/90696613/releases?per_page=100");
    expect(options).toMatchObject({ credentials: "omit", referrerPolicy: "no-referrer", redirect: "error" });
    expect(options?.headers).toBeUndefined();
  });

  it("shows a newer version, and opens its page", async () => {
    releases("v0.2.0", "v0.10.0");
    await start();
    expect(screen.getByText("v0.10.0 is available")).toBeVisible();
    await click(/^Download/);
    expect(opened).toEqual([`${PAGE}v0.10.0`]);
  });

  it("shows nothing for the same or an older version", async () => {
    releases("v0.1.1", "v0.1.0");
    await start();
    expect(get).toHaveBeenCalled();
    expect(note()).toBeNull();
  });

  it("happens once a day over restarts, and remembers the result", async () => {
    releases("v0.2.0");
    (await start()).unmount();
    vi.setSystemTime(START + 23 * HOUR);
    const second = await start();
    expect(get).toHaveBeenCalledTimes(1);
    expect(note()).toBeVisible();
    second.unmount();
    vi.setSystemTime(START + 25 * HOUR);
    await start();
    expect(get).toHaveBeenCalledTimes(2);
  });

  it("happens again each day while the app stays open", async () => {
    await start();
    await wait(23 * HOUR);
    expect(get).toHaveBeenCalledTimes(1);
    releases("v0.2.0");
    await wait(2 * HOUR);
    expect(get).toHaveBeenCalledTimes(2);
    expect(note()).toBeVisible();
  });

  it("goes on after the clock was set back", async () => {
    (await start()).unmount();
    vi.setSystemTime(START - 1000 * HOUR);
    const second = await start();
    expect(get).toHaveBeenCalledTimes(2);
    second.unmount();
    await start();
    expect(get).toHaveBeenCalledTimes(2);
  });

  it.each([
    ["offline", () => get.mockRejectedValue(new TypeError("Load failed"))],
    ["404", () => answer({ message: "404 Not Found" }, 404)],
    ["rate limit", () => answer([{ tag_name: "v9.0.0", upcoming_release: false }], 429)],
    ["junk", () => get.mockImplementation(async () => new Response("<html>"))],
  ])("stays silent after a failure (%s), and tries again only at the next start", async (_, fail) => {
    fail();
    const first = await start();
    await wait(5 * HOUR);
    expect(get).toHaveBeenCalledTimes(1);
    expect(note()).toBeNull();
    await click("Settings");
    expect(screen.queryByText(/could not|no usable/i)).toBeNull();
    first.unmount();
    releases("v0.2.0");
    await start();
    expect(get).toHaveBeenCalledTimes(2);
    expect(note()).toBeVisible();
  });

  it("does not happen in a development build", async () => {
    await start(false);
    await wait(30 * HOUR);
    expect(get).not.toHaveBeenCalled();
  });

  it("can be turned off, also for later starts", async () => {
    const first = render(<SettingsMenu packaged />);
    await wait(0);
    await click("Settings");
    const box = screen.getByRole("checkbox", { name: "Check for updates automatically" });
    expect(box).toBeChecked();
    fireEvent.click(box);
    await wait(30 * HOUR);
    first.unmount();
    await start();
    expect(get).not.toHaveBeenCalled();
    await click("Settings");
    fireEvent.click(screen.getByRole("checkbox"));
    await wait(10_000);
    expect(get).toHaveBeenCalledTimes(1);
  });
});

describe("Check now", () => {
  const checkNow = async () => {
    await start(false);
    await click("Settings");
    await click("Check now");
  };

  it("says that there is nothing newer, before the first release too", async () => {
    answer([]);
    await checkNow();
    expect(screen.getByText("You have the newest version.").closest("[role=status]")).not.toBeNull();
  });

  it("finds a newer version", async () => {
    releases("v0.2.0");
    await checkNow();
    expect(screen.getAllByText(/v0\.2\.0 is available/).length).toBeGreaterThan(0);
  });

  it("says when GitLab cannot be reached", async () => {
    get.mockRejectedValue(new TypeError("Load failed"));
    await checkNow();
    expect(screen.getByText("Could not reach GitLab. Try again later.")).toBeVisible();
  });

  it("says when the answer is of no use", async () => {
    answer({ message: "Too many requests" }, 429);
    await checkNow();
    expect(screen.getByText("GitLab gave no usable answer. Try again later.")).toBeVisible();
  });

  it("gives up after ten seconds, also in the middle of the answer", async () => {
    get.mockImplementation(async (_, options) => {
      const body = new ReadableStream({
        start: (c) => options?.signal?.addEventListener("abort", () => c.error(options.signal?.reason)),
      });
      return new Response(body);
    });
    await checkNow();
    await wait(9_900);
    expect(screen.getByText("Checking…")).toBeVisible();
    await wait(200);
    expect(screen.getByText("Could not reach GitLab. Try again later.")).toBeVisible();
  });

  it("asks only once when clicked twice", async () => {
    let reply: (r: Response) => void = () => {};
    get.mockImplementation(() => new Promise((r) => (reply = r)));
    await checkNow();
    await click("Check now");
    expect(get).toHaveBeenCalledTimes(1);
    reply(new Response("[]"));
    await wait(0);
    expect(screen.getByText("You have the newest version.")).toBeVisible();
  });
});

describe("the note", () => {
  it("can be dismissed for that version only", async () => {
    releases("v0.2.0");
    const first = await start();
    await click("Dismiss v0.2.0");
    expect(note()).toBeNull();
    expect(screen.getByRole("button", { name: "Settings" })).toHaveFocus();
    first.unmount();
    releases("v0.3.0");
    const second = await start();
    expect(note()).toBeNull();
    // It can still be found by hand.
    await click("Settings");
    expect(screen.getByText("v0.2.0 is available")).toBeVisible();
    second.unmount();
    vi.setSystemTime(START + 48 * HOUR);
    await start();
    expect(screen.getByText("v0.3.0 is available")).toBeVisible();
  });

  it("goes away once that version is installed", async () => {
    releases("v0.2.0");
    (await start()).unmount();
    version = "0.2.0";
    await start();
    expect(note()).toBeNull();
  });

  it("is announced politely", async () => {
    releases("v0.2.0");
    render(<SettingsMenu packaged />);
    await wait(0);
    const region = screen.getByRole("status");
    expect(region).toBeEmptyDOMElement();
    await wait(10_000);
    expect(region).toHaveTextContent("v0.2.0 is available");
  });

  it("gives the address when the browser does not open", async () => {
    openFails = true;
    releases("v0.2.0");
    await start();
    await click(/^Download/);
    expect(screen.getByRole("dialog")).toHaveTextContent(`${PAGE}v0.2.0`);
  });
});

describe("the popover", () => {
  it("says what is sent, and closes with Escape", async () => {
    await start(false);
    const button = screen.getByRole("button", { name: "Settings" });
    expect(button).toHaveAttribute("aria-expanded", "false");
    await click("Settings");
    expect(button).toHaveAttribute("aria-expanded", "true");
    const dialog = screen.getByRole("dialog", { name: "Settings" });
    expect(dialog).toHaveFocus();
    expect(dialog).toHaveTextContent(
      "Asks GitLab for the newest version. Nothing about you or your samples is sent.",
    );
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(button).toHaveFocus();
  });

  it("closes on a click elsewhere, and leaves the focus there", async () => {
    await start(false);
    await click("Settings");
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("button", { name: "Settings" })).not.toHaveFocus();
  });
});

describe("the storage", () => {
  it("may hold junk", async () => {
    for (const junk of ["{", "null", "7", '{"at":"x","newest":"v0.2.0"}', '{"at":1,"newest":"https://evil.example"}']) {
      localStorage.setItem("updates.last", junk);
      localStorage.setItem("updates.auto", junk);
      localStorage.setItem("updates.dismissed", junk);
      get.mockClear();
      const app = await start();
      expect(get, junk).toHaveBeenCalledTimes(1);
      expect(note()).toBeNull();
      app.unmount();
    }
  });

  it("may throw", async () => {
    const denied = () => {
      throw new Error("denied");
    };
    vi.stubGlobal("localStorage", { getItem: denied, setItem: denied });
    releases("v0.2.0");
    await start();
    expect(note()).toBeVisible();
    await wait(20 * HOUR);
    expect(get).toHaveBeenCalledTimes(1);
    await click("Dismiss v0.2.0");
    expect(note()).toBeNull();
  });
});

it("leaves out the updates when the app's version is unknown, not the other settings", async () => {
  version = "";
  render(<SettingsMenu packaged>Theme</SettingsMenu>);
  await wait(10_000);
  expect(get).not.toHaveBeenCalled();
  await click("Settings");
  expect(screen.getByRole("dialog")).toHaveTextContent(/^Theme$/);
});
