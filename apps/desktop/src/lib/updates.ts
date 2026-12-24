// What the update check needs to know about versions and releases. Nothing here
// touches the network or the storage; see useUpdateCheck.ts for that.

/** The public project that holds the installers. The app's code is elsewhere. */
export const RELEASES_API = "https://gitlab.com/api/v4/projects/90696613/releases?per_page=100";
const PROJECT_PAGE = "https://gitlab.com/void-realm-solutions/sample-organizer-downloads";

export const DAY = 24 * 60 * 60 * 1000;

const NUMBER = "(0|[1-9][0-9]{0,5})";
const VERSION = new RegExp(`^v${NUMBER}\\.${NUMBER}\\.${NUMBER}$`);

/** Only vX.Y.Z: anything else, such as a pre-release, is not offered to users. */
export const isVersion = (tag: unknown): tag is string => typeof tag === "string" && VERSION.test(tag);

export function isNewer(a: string, b: string): boolean {
  const [x, y] = [a, b].map((v) => v.slice(1).split(".").map(Number));
  const i = x.findIndex((n, at) => n !== y[at]);
  return i >= 0 && x[i] > y[i];
}

/**
 * The highest released version in GitLab's answer, or null when there is none.
 * Throws when the answer is not a list of releases.
 */
export function newestRelease(answer: unknown): string | null {
  if (!Array.isArray(answer)) throw new Error("not a list");
  let newest: string | null = null;
  for (const release of answer as unknown[]) {
    const { tag_name: tag, upcoming_release: upcoming = false } = (release ?? {}) as Record<string, unknown>;
    if (typeof tag !== "string" || typeof upcoming !== "boolean") throw new Error("not a release");
    if (!upcoming && isVersion(tag) && (newest === null || isNewer(tag, newest))) newest = tag;
  }
  return newest;
}

/** Built here, so that no address from the answer is ever opened. */
export const releasePage = (version: string) => `${PROJECT_PAGE}/-/releases/${version}`;

/** Once a day. A last check in the future means that the clock was set back. */
export const isDue = (last: number | null, now: number) => last === null || last > now || now - last >= DAY;
