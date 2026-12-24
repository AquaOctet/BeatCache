// Asks GitLab for the newest version: by itself at most once a day, or when the
// user says so. Sends nothing about the user, and installs nothing.

import { useCallback, useEffect, useRef, useState } from "react";
import { isDue, isNewer, isVersion, newestRelease, RELEASES_API } from "./updates";

const TIMEOUT_MS = 10_000;
/** Leaves the first seconds to the library. */
const START_DELAY_MS = 3000;
/** How often an open app looks whether a day has passed. One long timer would
 * stand still while the computer sleeps. */
const TICK_MS = 60 * 60 * 1000;

const AUTO = "updates.auto";
const LAST = "updates.last";
const DISMISSED = "updates.dismissed";

function load(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function save(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // It then lasts until the app is closed.
  }
}

/** The last check that worked: when, and the newest version it found. */
interface Last {
  at: number | null;
  newest: string | null;
}

function loadLast(): Last {
  try {
    const { at, newest } = JSON.parse(load(LAST) ?? "") as Record<string, unknown>;
    if (typeof at === "number" && (newest === null || isVersion(newest))) return { at, newest };
  } catch {
    // Nothing stored, or junk.
  }
  return { at: null, newest: null };
}

/** Rejects with a message for the user. */
async function fetchNewest(): Promise<string | null> {
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), TIMEOUT_MS);
  let ok: boolean;
  let body: string;
  try {
    const response = await fetch(RELEASES_API, {
      credentials: "omit",
      referrerPolicy: "no-referrer",
      redirect: "error",
      cache: "no-store",
      signal: abort.signal,
    });
    ok = response.ok;
    body = await response.text();
  } catch {
    throw "Could not reach GitLab. Try again later.";
  } finally {
    clearTimeout(timer);
  }
  try {
    if (!ok) throw new Error("refused");
    return newestRelease(JSON.parse(body));
  } catch {
    throw "GitLab gave no usable answer. Try again later.";
  }
}

export type ManualCheck = "idle" | "checking" | "done" | { failed: string };

/** `current` is the app's version as vX.Y.Z, null while it is not known. */
export function useUpdateCheck(current: string | null, packaged: boolean) {
  const [auto, setAutoState] = useState(() => load(AUTO) !== "off");
  const [last, setLast] = useState(loadLast);
  const [dismissed, setDismissed] = useState(() => load(DISMISSED));
  const [manual, setManual] = useState<ManualCheck>("idle");
  /** The last try since the app started, whether it worked or not. */
  const tried = useRef<number | null>(null);
  const running = useRef<Promise<string | null> | null>(null);
  const lastAt = useRef(last.at);

  const check = useCallback(async () => {
    tried.current = Date.now();
    running.current ??= fetchNewest().finally(() => (running.current = null));
    const newest = await running.current;
    const found = { at: Date.now(), newest };
    lastAt.current = found.at;
    save(LAST, JSON.stringify(found));
    setLast(found);
  }, []);

  useEffect(() => {
    if (!auto || !packaged || current === null) return;
    const checkIfDue = () => {
      // A failed check is only tried again at the next start, or a day later.
      if (isDue(tried.current ?? lastAt.current, Date.now())) check().catch(() => {});
    };
    const first = setTimeout(checkIfDue, START_DELAY_MS);
    const later = setInterval(checkIfDue, TICK_MS);
    return () => {
      clearTimeout(first);
      clearInterval(later);
    };
  }, [auto, packaged, current, check]);

  const newer = current !== null && last.newest !== null && isNewer(last.newest, current) ? last.newest : null;
  return {
    auto,
    setAuto: (on: boolean) => {
      save(AUTO, on ? "on" : "off");
      setAutoState(on);
    },
    /** The newest version, if it is newer than this one. */
    newer,
    /** The same, unless the user dismissed it. */
    noted: newer !== dismissed ? newer : null,
    dismiss: () => {
      if (newer === null) return;
      save(DISMISSED, newer);
      setDismissed(newer);
    },
    manual,
    checkNow: () => {
      setManual("checking");
      check().then(
        () => setManual("done"),
        (message: unknown) => setManual({ failed: String(message) }),
      );
    },
    /** Forgets how the last manual check went. */
    clearManual: () => setManual((m) => (m === "checking" ? m : "idle")),
  };
}
