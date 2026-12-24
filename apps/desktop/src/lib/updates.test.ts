import { describe, expect, it } from "vitest";
import capability from "../../src-tauri/capabilities/default.json";
import { DAY, isDue, isNewer, isVersion, newestRelease, releasePage } from "./updates";

const release = (tag_name: string, more = {}) => ({ tag_name, upcoming_release: false, ...more });

describe("versions", () => {
  it("are vX.Y.Z and nothing else", () => {
    for (const good of ["v0.1.1", "v10.0.200"]) expect(isVersion(good), good).toBe(true);
    for (const bad of [
      "0.1.1",
      "v1.2",
      "v1.2.3.4",
      "v1.2.3-rc.1",
      "v1.2.3+5",
      "V1.2.3",
      "v01.2.3",
      " v1.2.3",
      "v1.2.3\n",
      "v1.2.3/../../evil",
      "v1.2.99999999999999999999",
      "",
      null,
      undefined,
      7,
      ["v1.2.3"],
    ]) {
      expect(isVersion(bad), String(bad)).toBe(false);
    }
  });

  it("compare as numbers", () => {
    expect(isNewer("v0.10.0", "v0.9.0")).toBe(true);
    expect(isNewer("v0.9.0", "v0.10.0")).toBe(false);
    expect(isNewer("v1.0.0", "v0.99.99")).toBe(true);
    expect(isNewer("v0.1.10", "v0.1.9")).toBe(true);
    expect(isNewer("v0.1.1", "v0.1.1")).toBe(false);
  });
});

describe("newestRelease", () => {
  it("picks the highest version, wherever it stands", () => {
    expect(newestRelease([release("v0.9.0"), release("v0.10.0"), release("v0.2.0")])).toBe("v0.10.0");
  });

  it("passes over other tags, pre-releases and upcoming releases", () => {
    expect(
      newestRelease([
        release("v0.2.0"),
        release("v0.3.0-rc.1"),
        release("nightly"),
        release("v9.0.0", { upcoming_release: true }),
      ]),
    ).toBe("v0.2.0");
  });

  it("is null while there is no release", () => {
    expect(newestRelease([])).toBeNull();
    expect(newestRelease([release("nightly")])).toBeNull();
  });

  it("refuses an answer that is not a list of releases", () => {
    for (const junk of [
      null,
      "v9.9.9",
      { message: "404 Not Found" },
      [null],
      ["v9.9.9"],
      [release("v0.2.0"), { tag_name: 3, upcoming_release: false }],
      [release("v0.2.0", { upcoming_release: "no" })],
    ]) {
      expect(() => newestRelease(junk), JSON.stringify(junk)).toThrow();
    }
  });
});

describe("releasePage", () => {
  const page = "https://gitlab.com/void-realm-solutions/sample-organizer-downloads/-/releases/v0.2.0";

  it("is the page of that version in the downloads project", () => {
    expect(releasePage("v0.2.0")).toBe(page);
  });

  it("is the only kind of address the app may open", () => {
    const opener = capability.permissions.filter((p) => JSON.stringify(p).includes("opener:"));
    expect(opener).toEqual([
      { identifier: "opener:allow-open-url", allow: [{ url: page.replace("v0.2.0", "v*") }] },
    ]);
  });
});

describe("isDue", () => {
  const now = 1_800_000_000_000;
  it("asks once a day", () => {
    expect(isDue(null, now)).toBe(true);
    expect(isDue(now, now)).toBe(false);
    expect(isDue(now - DAY + 1, now)).toBe(false);
    expect(isDue(now - DAY, now)).toBe(true);
  });

  it("asks again when the clock was set back", () => {
    expect(isDue(now + 1, now)).toBe(true);
  });
});
