// App shell: left folder tree, top filter bar, center virtualized list,
// bottom waveform, right similar panel, footer progress. Filters live here so
// they persist across folder and root changes (R13, AE3).

import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import {
  api,
  emptyFilter,
  absolutePath,
  keyPath,
  MAX_DRAG_FILES,
  rowKey,
  type Category,
  type DragProject,
  type FilterState,
  type ListingPos,
  type ListingQuery,
  type ProgressEvent,
  type Root,
  type RootProgress,
  type SampleRow,
  type Scope,
  type ScopeSummary,
  type Sort,
  type LoopTempo,
  type Started,
} from "./lib/api";
import { dragAs, heardAs, loopTempo, quantizeOf, useProject } from "./lib/project";
import { EXTRA_COLUMNS, parseColumns, type ExtraColumn } from "./lib/columns";
import { useAppVersion } from "./lib/useAppVersion";
import { useSpaceKey } from "./lib/useSpaceKey";
import { useStored } from "./lib/useStored";
import type { OnDrag } from "./lib/useFileDrag";
import { useTempoChoices } from "./lib/useTempoChoices";
import FolderTree from "./components/FolderTree";
import FilterMenu from "./components/FilterMenu";
import { ActiveFilters, CategoryChips } from "./components/FilterBar";
import Icon from "./components/Icon";
import SampleList from "./components/SampleList";
import Waveform, { headAt, type Playback } from "./components/Waveform";
import ProjectControls, { SampleChange } from "./components/ProjectControls";
import SimilarPanel from "./components/SimilarPanel";
import ProgressBar from "./components/ProgressBar";
import ThemeMenu from "./components/ThemeMenu";
import SettingsMenu from "./components/SettingsMenu";
import logo from "./assets/logo.png";

/** Rows per page; pages load on demand as the list scrolls to them. */
const PAGE = 200;
/** Minimum spacing between list refreshes driven by engine events. */
const REFRESH_MS = 2000;
/** Quiet time before loading the pages scrolled to, so a scrollbar drag
 * across a large library does not query every page it passes. */
const SCROLL_SETTLE_MS = 80;
/** Minimum spacing between folder tree refreshes driven by engine events. */
const TREE_REFRESH_MS = 5000;
/** Quiet time before the shown loop is rendered ahead for a drag. */
const PREPARE_MS = 300;
/** Debounce for text typed into the filter bar. */
const TEXT_DEBOUNCE_MS = 150;

function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

/**
 * A sample the user picked. It stays picked when the listing no longer has it;
 * the listing only refreshes its fields.
 */
function usePicked(rows: (SampleRow | undefined)[]) {
  const [picked, setPicked] = useState<SampleRow | null>(null);
  const root = picked?.rootId;
  const path = picked?.relPath;
  const listed = useMemo(
    () => (path === undefined ? undefined : rows.find((r) => r?.relPath === path && r.rootId === root)),
    [rows, root, path],
  );
  useEffect(() => {
    if (listed) setPicked(listed);
  }, [listed]);
  return [listed ?? picked, setPicked] as const;
}

/** A selection the engine has to work out. */
interface Lookup {
  run: () => Promise<Set<string> | null>;
  /** Called when `run` found that an end of the range is gone. */
  onGone?: () => void;
}

/** Names the files a drag left out, without filling the window. */
function skippedMessage(paths: string[]): string {
  const shown = paths.slice(0, 5).join(", ");
  const more = paths.length > 5 ? ` and ${(paths.length - 5).toLocaleString("en-US")} more` : "";
  return `Not dragged because the file was not found: ${shown}${more}`;
}

/** Names the loops a drag left out because they could not be rendered. */
function unreadableMessage(loops: string[]): string {
  const more = loops.length > 1 ? ` (and ${(loops.length - 1).toLocaleString("en-US")} more)` : "";
  return `Not dragged because the loop could not be read: ${loops[0]}${more}`;
}

/** Messages kept at most; a scan can report every folder it cannot read. */
const MAX_MESSAGES = 100;

/** Adds a message, the newest last and none twice, or drops the shown one or
 * all of them. */
function messagesReducer(messages: string[], action: string | { drop: "shown" | "all" }): string[] {
  if (typeof action === "string") return [...messages.filter((m) => m !== action), action].slice(-MAX_MESSAGES);
  return action.drop === "all" ? [] : messages.slice(0, -1);
}

export default function App() {
  const [roots, setRoots] = useState<Root[]>([]);
  const [categories, setCategories] = useState<Category[]>([]);
  const [scope, setScope] = useState<Scope>({ root: null, folder: null });
  const [filter, setFilter] = useState<FilterState>(emptyFilter);
  const [sort, setSort] = useState<Sort>({ key: "path", descending: false });
  /** Sparse: one slot per match in the scope, filled page by page. */
  const [rows, setRows] = useState<SampleRow[]>([]);
  const [total, setTotal] = useState(0);
  const [loading, setLoading] = useState(false);
  const [summary, setSummary] = useState<ScopeSummary | null>(null);
  /** Keys of the selected rows (`rowKey`). */
  const [selected, setSelected] = useState<Set<string>>(new Set());
  /** The row the list's keyboard navigation starts from. */
  const [focused, setFocused] = usePicked(rows);
  /** What the Similar panel ranks against; previewing a neighbor keeps it. */
  const [reference, setReference] = usePicked(rows);
  /** What the waveform shows: the last sample picked or previewed. */
  const [picked, setCurrent] = usePicked(rows);
  /** Rows and selection, for code that runs later than the render it was made in. */
  const latestRows = useRef(rows);
  latestRows.current = rows;
  const latestSelection = useRef(selected);
  /** The lookup whose answer becomes the selection; null once superseded. */
  const wanted = useRef<Lookup | null>(null);
  const lookingUp = useRef(false);
  const [selecting, setSelecting] = useState(false);
  const [project, setProject] = useProject();
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [columns, setColumns] = useStored("list.columns", parseColumns);
  const version = useAppVersion();
  const [playingRow, setPlayingRow] = useState<SampleRow | null>(null);
  const playingId = playingRow?.sampleId ?? null;
  /** For the playhead. */
  const [playback, setPlayback] = useState<(Playback & { sampleId: number }) | null>(null);
  const [progress, setProgress] = useState<RootProgress[]>([]);
  const [messages, setLastError] = useReducer(messagesReducer, []);
  const [retrainSuggested, setRetrainSuggested] = useState(false);
  const [retraining, setRetraining] = useState(false);
  const [retrainError, setRetrainError] = useState<string | null>(null);
  const lastPredictions = useRef<number | null>(null);
  const [listTick, setListTick] = useState(0);
  const [treeTick, setTreeTick] = useState(0);

  const rootsMap = useMemo(() => new Map(roots.map((r) => [r.id, r])), [roots]);
  const queryFilter = useDebounced(filter, TEXT_DEBOUNCE_MS);
  /** Bumped whenever scope, filter, or sort change; stale pages are dropped. */
  const generation = useRef(0);
  const query = useRef<ListingQuery>({ scope, filter: queryFilter, sort });
  query.current = { scope, filter: queryFilter, sort };
  /** Pages whose rows are current, and pages being fetched. */
  const freshPages = useRef(new Set<number>());
  const inflightPages = useRef(new Set<number>());
  /** Counts refreshes: a page asked for before one is loaded again after it. */
  const refreshes = useRef(0);
  /** Row keys of the pages loaded since the last change to the library. Unlike
   * `freshPages` this is emptied at once, not when the list refreshes, because a
   * selection must not be built from rows known to be outdated. */
  const currentPages = useRef(new Map<number, string[]>());
  const libraryVersion = useRef(0);
  const outdateRows = useCallback(() => {
    libraryVersion.current += 1;
    currentPages.current = new Map();
  }, []);
  const visibleRange = useRef({ start: 0, end: 0 });
  const knownTotal = useRef(0);
  const scrollTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const loadRoots = useCallback(async () => {
    try {
      setRoots(await api.listRoots());
    } catch (e) {
      setLastError(String(e));
    }
  }, []);

  // Throttled refresh of the list and tree on engine events.
  const refreshTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastRefresh = useRef(0);
  const treeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastTreeRefresh = useRef(0);
  const scheduleRefresh = useCallback(() => {
    outdateRows();
    if (!refreshTimer.current) {
      const wait = Math.max(0, REFRESH_MS - (Date.now() - lastRefresh.current));
      refreshTimer.current = setTimeout(() => {
        refreshTimer.current = null;
        lastRefresh.current = Date.now();
        setListTick((t) => t + 1);
      }, wait);
    }
    if (!treeTimer.current) {
      const wait = Math.max(0, TREE_REFRESH_MS - (Date.now() - lastTreeRefresh.current));
      treeTimer.current = setTimeout(() => {
        treeTimer.current = null;
        lastTreeRefresh.current = Date.now();
        setTreeTick((t) => t + 1);
      }, wait);
    }
  }, [outdateRows]);

  const onBpmSaved = useCallback(() => {
    const { filter, sort } = query.current;
    // The row may belong elsewhere now, or not in the list at all.
    if (sort.key === "bpm" || filter.bpm.min !== null || filter.bpm.max !== null) scheduleRefresh();
  }, [scheduleRefresh]);
  const { choices, choose: onCorrectBpm, withChoice, forget: forgetTempos } = useTempoChoices(setLastError, onBpmSaved);
  const current = useMemo(() => withChoice(picked), [withChoice, picked]);

  useEffect(() => {
    void loadRoots();
    api.categories().then(setCategories).catch(() => setCategories([]));
  }, [loadRoots]);

  // Progress + scanner events from the engine (one channel, KTD12).
  useEffect(() => {
    let live = true;
    const onEvent = (ev: ProgressEvent) => {
      if (!live) return;
      if (ev.kind === "progress") {
        // A new category head changes categories but no counts.
        if (lastPredictions.current !== null && lastPredictions.current !== ev.predictions) scheduleRefresh();
        lastPredictions.current = ev.predictions;
        setProgress((prev) => {
          const changed =
            prev.length !== ev.roots.length ||
            prev.some((p, i) => {
              const n = ev.roots[i];
              return (
                p.root !== n.root ||
                p.waiting !== n.waiting ||
                p.done !== n.done ||
                p.failed !== n.failed ||
                p.offlineWaiting !== n.offlineWaiting ||
                p.offlineTotal !== n.offlineTotal
              );
            });
          if (changed) scheduleRefresh();
          return changed ? ev.roots : prev;
        });
      } else {
        let rootsChanged = false;
        for (const e of ev.events) {
          if (e.type === "rootState" || e.type === "rootReconciled") rootsChanged = true;
          if (e.type === "error") setLastError(e.message);
        }
        if (rootsChanged) void loadRoots();
        scheduleRefresh();
      }
    };
    api.subscribeProgress(onEvent).catch((e) => live && setLastError(String(e)));
    return () => {
      live = false;
      if (refreshTimer.current) clearTimeout(refreshTimer.current);
      refreshTimer.current = null;
      if (treeTimer.current) clearTimeout(treeTimer.current);
      treeTimer.current = null;
    };
  }, [loadRoots, scheduleRefresh]);

  // The selection is always part of the current listing. A row can leave that
  // for many reasons (a correction, new analysis, a deleted file, an offline
  // folder), so nobody has to say why: whenever the listing may have changed
  // this asks what is left, and a drag asks again about rows not loaded.
  const deselect = useCallback((gone: string[]) => {
    const next = new Set(latestSelection.current);
    for (const key of gone) next.delete(key);
    if (next.size === latestSelection.current.size) return;
    latestSelection.current = next;
    setSelected(next);
  }, []);
  const confirming = useRef(false);
  const confirmAgain = useRef(false);
  /** Drops selected rows that are not in the listing any more. Rows on pages
   * known to be current need no query, and only one query runs at a time. */
  const confirmSelection = useCallback(async () => {
    confirmAgain.current = true;
    if (confirming.current) return;
    confirming.current = true;
    while (confirmAgain.current) {
      confirmAgain.current = false;
      if (latestSelection.current.size === 0) continue;
      const listed = new Set([...currentPages.current.values()].flat());
      const unsure = [...latestSelection.current].filter((key) => !listed.has(key));
      if (unsure.length === 0) continue;
      const gen = generation.current;
      try {
        const gone = await api.listingGone(query.current, unsure);
        if (gen === generation.current) deselect(gone);
        else confirmAgain.current = true;
      } catch (e) {
        setLastError(String(e));
      }
    }
    confirming.current = false;
  }, [deselect]);

  const reload = useRef(async () => {});
  // Fetches one page and writes it into its slots. The list keeps whatever
  // it already shows until the page arrives, so a refresh never blanks or
  // shrinks it.
  const fetchPage = useCallback(async (page: number) => {
    const gen = generation.current;
    const version = libraryVersion.current;
    const refresh = refreshes.current;
    const key = page;
    if (inflightPages.current.has(key)) return;
    inflightPages.current.add(key);
    try {
      const q = query.current;
      const res = await api.search(q.scope, q.filter, q.sort, page * PAGE, PAGE);
      if (gen !== generation.current) return;
      if (refresh === refreshes.current) freshPages.current.add(page);
      const keys = res.rows.map(rowKey);
      if (version === libraryVersion.current) currentPages.current.set(page, keys);
      if (latestSelection.current.size > 0) {
        // An outdated row may have been selected after the last refresh.
        const listed = new Set(keys);
        const replaced = latestRows.current.filter(
          (_, i) => i >= res.total || (i >= page * PAGE && i < (page + 1) * PAGE),
        );
        const isGone = (key: string) => latestSelection.current.has(key) && !listed.has(key);
        if (replaced.some((row) => isGone(rowKey(row)))) void confirmSelection();
      }
      knownTotal.current = res.total;
      setTotal(res.total);
      setRows((prev) => {
        const next = prev.slice(0, res.total);
        next.length = res.total;
        res.rows.forEach((row, i) => {
          if (page * PAGE + i < res.total) next[page * PAGE + i] = row;
        });
        return next;
      });
    } catch (e) {
      if (gen === generation.current) setLastError(String(e));
    } finally {
      // A page fetched for an older query must not block the same page
      // number of the current one.
      if (gen === generation.current) inflightPages.current.delete(key);
    }
    if (gen === generation.current && refresh !== refreshes.current) await reload.current();
  }, [confirmSelection]);

  /** Loads the pages covering the visible rows (plus one either side). */
  const ensureVisiblePages = useCallback(async () => {
    const { start, end } = visibleRange.current;
    const lastPage = Math.max(0, Math.ceil(knownTotal.current / PAGE) - 1);
    const first = Math.min(lastPage, Math.max(0, Math.floor(start / PAGE) - 1));
    const last = Math.min(lastPage, Math.floor(Math.max(end, 0) / PAGE) + 1);
    const fetches: Promise<void>[] = [];
    for (let page = first; page <= last; page++) {
      if (!freshPages.current.has(page)) fetches.push(fetchPage(page));
    }
    await Promise.all(fetches);
  }, [fetchPage]);
  reload.current = ensureVisiblePages;

  const onVisibleRange = useCallback(
    (start: number, end: number) => {
      visibleRange.current = { start, end };
      if (scrollTimer.current) clearTimeout(scrollTimer.current);
      scrollTimer.current = setTimeout(() => {
        scrollTimer.current = null;
        void ensureVisiblePages();
      }, SCROLL_SETTLE_MS);
    },
    [ensureVisiblePages],
  );

  // A new scope, filter, or sort starts the listing over from the top.
  useEffect(() => {
    generation.current += 1;
    const gen = generation.current;
    freshPages.current = new Set();
    currentPages.current = new Map();
    inflightPages.current = new Set();
    visibleRange.current = { start: 0, end: 0 };
    knownTotal.current = 0;
    setRows([]);
    setTotal(0);
    setLoading(true);
    fetchPage(0).finally(() => {
      if (gen === generation.current) setLoading(false);
    });
  }, [scope, queryFilter, sort, fetchPage]);

  /** Makes this the selection; a lookup still running no longer counts. */
  const replaceSelection = useCallback((next: Set<string>) => {
    wanted.current = null;
    latestSelection.current = next;
    setSelecting(false);
    setSelected(next);
  }, []);

  // Rows selected in another folder or under another filter may not be in the
  // new listing, and a drag must not carry files the user cannot see.
  useEffect(() => {
    replaceSelection(new Set());
  }, [scope, queryFilter, replaceSelection]);

  // Engine events: refresh the rows on screen in place. Pages off screen are
  // only marked stale and reload when scrolled back to.
  useEffect(() => {
    if (listTick === 0) return;
    outdateRows();
    refreshes.current += 1;
    freshPages.current = new Set();
    void ensureVisiblePages().then(confirmSelection);
  }, [listTick, ensureVisiblePages, confirmSelection, outdateRows]);

  useEffect(() => {
    let cancelled = false;
    api
      .scopeSummary(scope)
      .then((s) => !cancelled && setSummary(s))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [scope, listTick]);

  /** Counts what the player was asked for, and the last one it has answered. */
  const playRequest = useRef(0);
  const answeredRequest = useRef(0);
  // Poll the player while something is playing so the stop button and
  // waveform colour follow one-shots to their end.
  useEffect(() => {
    if (playingId === null) return;
    const t = setInterval(() => {
      const asked = playRequest.current;
      // Nothing may be playing yet.
      if (answeredRequest.current !== asked) return;
      api
        .playerState()
        .then((s) => {
          if (s.playing === null && playRequest.current === asked) {
            setPlayingRow(null);
            setPlayback(null);
          }
        })
        .catch(() => {});
    }, 500);
    return () => clearInterval(t);
  }, [playingId]);

  const heard = useCallback((row: SampleRow) => heardAs(withChoice(row), project), [withChoice, project]);
  const latestHeard = useRef(heard);
  latestHeard.current = heard;
  /** How the player was last asked to play. */
  const requested = useRef("");
  /** Done when it has answered that. */
  const settled = useRef<Promise<void>>(Promise.resolve());

  /** Lets the playhead follow what has started, unless it is outdated. */
  const follow = useCallback((request: number, sampleId: number, repeat: boolean, started: Started | null) => {
    if (request !== playRequest.current) return;
    answeredRequest.current = request;
    if (!started) return;
    const { at, seconds, speed } = started;
    setPlayback({
      sampleId,
      start: at,
      at: performance.now(),
      ...(speed > 0 && { speed }),
      ...(repeat && { repeatAt: seconds !== null && speed > 0 ? seconds * speed : 1 }),
    });
  }, []);

  const play = useCallback(
    (row: SampleRow, start = 0) => {
      const { sampleId } = row;
      const heard = latestHeard.current(row);
      const request = ++playRequest.current;
      requested.current = JSON.stringify(heard);
      setPlayingRow(row);
      // A loop that is rendered first starts when it is ready.
      setPlayback({ sampleId, start, at: performance.now(), ...(heard && { speed: 0 }) });
      settled.current = api
        .play(sampleId, start, heard)
        .then((started) => follow(request, sampleId, heard?.repeat === true, heard ? started : null))
        .catch((e) => {
          setLastError(String(e));
          if (request !== playRequest.current) return;
          answeredRequest.current = request;
          setPlayingRow(null);
          setPlayback(null);
        });
    },
    [follow],
  );

  const stop = useCallback(() => {
    answeredRequest.current = ++playRequest.current;
    setPlayingRow(null);
    setPlayback(null);
    api.stop().catch(() => {});
  }, []);

  /** Pauses what plays, or plays the shown sample from where it was paused. */
  const playPause = useCallback(() => {
    if (!playingRow) {
      if (current) play(current, playback?.sampleId === current.sampleId ? playback.start : 0);
      return;
    }
    const head = playback ? headAt(playback, playingRow.duration) : 0;
    // It has ended, which the app has not heard about yet.
    if (head >= 1) return play(playingRow);
    stop();
    setPlayback({ sampleId: playingRow.sampleId, start: head, at: performance.now(), speed: 0 });
  }, [playingRow, playback, current, play, stop]);
  useSpaceKey(playPause);

  // Another tempo, mode or Loop applies to what is playing, without a restart.
  useEffect(() => {
    if (!playingRow) return;
    const next = heard(playingRow);
    if (JSON.stringify(next) === requested.current) return;
    requested.current = JSON.stringify(next);
    const { sampleId } = playingRow;
    const request = ++playRequest.current;
    // One after the other, so that none can overtake the last one.
    settled.current = settled.current
      .then(async () => {
        if (request !== playRequest.current) return;
        const started = await api.changeHeard(sampleId, next ?? { tempo: null, repeat: false });
        follow(request, sampleId, next?.repeat === true, started);
      })
      .catch((e) => {
        if (request === playRequest.current) answeredRequest.current = request;
        setLastError(String(e));
      });
  }, [playingRow, heard, follow]);

  // The shown loop is the next one to be dragged, most of the time.
  const shownTempo = loopTempo(current, project);
  const shownId = current?.sampleId ?? null;
  // As text, which stays the same while nothing changes.
  const shownChange = shownTempo && JSON.stringify(shownTempo);
  useEffect(() => {
    if (shownId === null || shownChange === null) return;
    let running = false;
    const timer = setTimeout(() => {
      running = true;
      api
        .prepareLoop(shownId, JSON.parse(shownChange) as LoopTempo)
        // Playing or dragging it says what is wrong.
        .catch(() => {})
        .finally(() => (running = false));
    }, PREPARE_MS);
    return () => {
      clearTimeout(timer);
      if (running) api.cancelPrepare().catch(() => {});
    };
  }, [shownId, shownChange]);

  const pick = useCallback(
    (row: SampleRow, autoPlay: boolean) => {
      setFocused(row);
      setReference(row);
      setCurrent(row);
      if (autoPlay) play(row);
    },
    [play, setFocused, setReference, setCurrent],
  );

  const onSelect = useCallback(
    (next: Set<string>, row: SampleRow | null, autoPlay: boolean) => {
      replaceSelection(next);
      if (row) pick(row, autoPlay);
    },
    [pick, replaceSelection],
  );

  // The old selection stays until the answer is there, so a drag never carries
  // part of it. One lookup runs at a time: holding Shift+Arrow asks for many,
  // and only the last one matters.
  const lookUp = useCallback(
    async (lookup: Lookup) => {
      wanted.current = lookup;
      setSelecting(true);
      if (lookingUp.current) return;
      lookingUp.current = true;
      while (wanted.current) {
        const current: Lookup = wanted.current;
        const version = libraryVersion.current;
        try {
          const next = await current.run();
          if (wanted.current !== current) continue;
          if (next) replaceSelection(next);
          else current.onGone?.();
          // Outdated before it arrived.
          if (version !== libraryVersion.current) void confirmSelection();
        } catch (e) {
          if (wanted.current === current) setLastError(String(e));
        }
        if (wanted.current === current) wanted.current = null;
        if (!wanted.current) setSelecting(false);
      }
      lookingUp.current = false;
    },
    [confirmSelection, replaceSelection],
  );

  const currentSelection = useCallback(() => (wanted.current ? "wait" : latestSelection.current), []);

  /** Keys of the rows from index `a` to `b`, if all are loaded and current. */
  const currentKeys = useCallback(
    (a: number, b: number): string[] | null => {
      for (let page = Math.floor(a / PAGE); page <= Math.floor(b / PAGE); page++) {
        if (!currentPages.current.has(page)) return null;
      }
      const keys: string[] = [];
      for (let i = a; i <= b; i++) {
        const row = rows[i];
        if (!row) return null;
        keys.push(rowKey(row));
      }
      return keys;
    },
    [rows],
  );

  const onSelectRange = useCallback(
    (from: ListingPos, to: ListingPos, autoPlay: boolean, onRestart: () => void) => {
      pick(to.row, autoPlay);
      const start = rowKey(from.row);
      const isStart = (r: SampleRow | undefined) => r !== undefined && rowKey(r) === start;
      const at = isStart(rows[from.index]) ? from.index : rows.findIndex(isStart);
      const keys = at < 0 ? null : currentKeys(Math.min(at, to.index), Math.max(at, to.index));
      // To the selection as it is by then: rows may have left it meanwhile.
      const add = (more: string[]) => {
        const next = new Set(latestSelection.current);
        for (const key of more) next.add(key);
        return next;
      };
      if (keys) {
        replaceSelection(add(keys));
        return;
      }
      const q = query.current;
      void lookUp({
        run: async () => {
          const found = await api.listingRange(q, from, to);
          return found && add(found);
        },
        onGone: () => {
          replaceSelection(new Set([rowKey(to.row)]));
          onRestart();
          setLastError(`Only ${to.row.name} was selected: the row the range started from is no longer in the list.`);
        },
      });
    },
    [rows, currentKeys, lookUp, pick, replaceSelection],
  );

  const onSelectAll = useCallback(() => {
    const keys = currentKeys(0, rows.length - 1);
    if (keys) {
      replaceSelection(new Set(keys));
      return;
    }
    const q = query.current;
    void lookUp({ run: async () => new Set(await api.listingAll(q)) });
  }, [rows, currentKeys, lookUp, replaceSelection]);

  /** Loops go as new files at this tempo; undefined when all go as they are. */
  const dragProject = useRef<DragProject>(undefined);
  dragProject.current = dragAs(project, Object.fromEntries(choices));

  const onDrag = useCallback<OnDrag>(async (paths, press) => {
    try {
      if (paths.length > MAX_DRAG_FILES) {
        const n = (count: number) => count.toLocaleString("en-US");
        setLastError(`Nothing was dragged: ${n(paths.length)} files are selected, and at most ${n(MAX_DRAG_FILES)} can be dragged at once.`);
        return;
      }
      const { skipped, unreadable = [], unfinished } = await api.startDrag(paths, press, dragProject.current);
      if (skipped.length > 0) setLastError(skippedMessage(skipped));
      if (unreadable.length > 0) setLastError(unreadableMessage(unreadable));
      if (unfinished) setLastError("Nothing was dragged: the loops were not ready when you let go. Please drag them again.");
    } catch (e) {
      setLastError(`Drag failed: ${String(e)}`);
    }
  }, []);

  const onDragRows = useCallback<OnDrag>(
    async (keys, press) => {
      let gone: string[] = [];
      // Rows the list has loaded go as the user sees them, without waiting. Too
      // many files are refused below.
      const unseen = new Set(keys.length <= MAX_DRAG_FILES ? keys : []);
      if (unseen.size > 0) latestRows.current.forEach((row) => unseen.delete(rowKey(row)));
      if (unseen.size > 0) {
        try {
          gone = await api.listingGone(query.current, [...unseen]);
        } catch (e) {
          setLastError(`Drag failed: ${String(e)}`);
          return;
        }
      }
      if (gone.length > 0) {
        deselect(gone);
        const files = gone.length === 1 ? "1 selected file was" : `${gone.length.toLocaleString("en-US")} selected files were`;
        setLastError(`${files} not dragged: no longer in the list.`);
      }
      const left = new Set(gone);
      const paths = keys.filter((key) => !left.has(key)).map((key) => keyPath(rootsMap, key));
      const known = paths.filter((p): p is string => p !== null);
      if (known.length > 0) await onDrag(known, press);
    },
    [deselect, onDrag, rootsMap],
  );

  const onSelectScope = useCallback((next: Scope) => {
    setScope(next);
  }, []);

  const onCorrect = useCallback(async (sampleId: number, category: string | null) => {
    try {
      const suggest = await api.correctCategory(sampleId, category);
      setRetrainSuggested(suggest);
      // The row may belong elsewhere now, by category filter or sort.
      scheduleRefresh();
      // `map` skips the unloaded slots of the sparse list.
      setRows((prev) => prev.map((r) => (r.sampleId === sampleId ? { ...r, category } : r)));
    } catch (e) {
      setLastError(String(e));
    }
  }, [scheduleRefresh]);

  const onRetrain = useCallback(async () => {
    setRetraining(true);
    setRetrainError(null);
    try {
      await api.retrain();
      setRetrainSuggested(false);
      setListTick((t) => t + 1);
    } catch (e) {
      const message = String(e);
      setRetrainError(message.charAt(0).toUpperCase() + message.slice(1));
    } finally {
      setRetraining(false);
    }
  }, []);

  const onAnalyzeNow = useCallback((sampleId: number) => {
    api.analyzeNow(sampleId).catch((e) => setLastError(String(e)));
  }, []);

  const onAddRoot = useCallback(
    async (path: string) => {
      const root = await api.addRoot(path);
      await loadRoots();
      setScope({ root: root.id, folder: null });
    },
    [loadRoots],
  );

  const onRemoveRoot = useCallback(
    async (root: number) => {
      try {
        await api.removeRoot(root);
        const keep = (row: SampleRow | null) => (row?.rootId === root ? null : row);
        setFocused(keep);
        setReference(keep);
        // Rows keep their tempo by themselves from here on: the list until it is
        // loaded again, a copy that is not in the list for good.
        setRows((prev) => prev.map(withChoice));
        setCurrent((row) => withChoice(keep(row)));
        setPlayingRow(withChoice);
        forgetTempos();
        // The engine sends no new counts for this.
        setProgress((prev) => prev.filter((p) => p.root !== root));
      } catch (e) {
        setLastError(String(e));
      }
      await loadRoots();
      setScope((s) => (s.root === root ? { root: null, folder: null } : s));
      setListTick((t) => t + 1);
    },
    [loadRoots, setFocused, setReference, setCurrent, withChoice, forgetTempos],
  );

  const onRescanRoot = useCallback(async (root: number) => {
    try {
      await api.rescanRoot(root);
    } catch (e) {
      setLastError(String(e));
    }
  }, []);

  const currentId = current?.sampleId ?? null;

  /** Files per root, counted as in the list. The analysis progress counts
   * identical files once. */
  const [rootCounts, setRootCounts] = useState<Map<number, number>>(new Map());
  useEffect(() => {
    let live = true;
    const online = roots.filter((r) => r.state !== "offline");
    Promise.all(online.map(async ({ id }) => [id, (await api.scopeSummary({ root: id, folder: null })).total] as const))
      .then((counts) => live && setRootCounts(new Map(counts)))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [roots, treeTick]);
  const known = [...rootCounts.values()].reduce((a, b) => a + b, 0);

  const showColumn = (id: ExtraColumn, on: boolean) => {
    setColumns(EXTRA_COLUMNS.map((c) => c.id).filter((c) => (c === id ? on : columns.includes(c))));
    // Its heading is gone, and with it the way to sort by something else.
    if (!on && sort.key === id) setSort({ key: "path", descending: false });
  };

  return (
    <div className="app">
      <header className="top-bar">
        <div className="brand">
          <img src={logo} alt="" />
          <strong>BeatCache</strong>
        </div>
        <label className="search">
          <Icon name="search" />
          <input
            type="search"
            placeholder={known > 0 ? `Search ${known.toLocaleString("en-US")} samples` : "Search file names and paths"}
            aria-label="Text search"
            title="Searches file names and paths"
            value={filter.text}
            onChange={(e) => setFilter({ ...filter, text: e.target.value })}
          />
        </label>
        <FilterMenu filter={filter} onChange={setFilter} open={filtersOpen} onOpenChange={setFiltersOpen} />
        <SettingsMenu>
          <section>
            <ThemeMenu />
          </section>
          <section role="group" aria-label="Extra columns">
            <h3>Extra columns in the list</h3>
            <div className="toggles">
              {EXTRA_COLUMNS.map(({ id, name }) => (
                <label key={id} className="toggle">
                  <input type="checkbox" checked={columns.includes(id)} onChange={(e) => showColumn(id, e.target.checked)} />
                  {name}
                </label>
              ))}
            </div>
          </section>
          <section>
            <h3>Categories</h3>
            <div className="setting-line">
              <span className="muted">Learn from the categories you corrected.</span>
              <button type="button" onClick={onRetrain} disabled={retraining}>
                {retraining ? "Retraining…" : "Retrain now"}
              </button>
            </div>
          </section>
        </SettingsMenu>
      </header>
      <FolderTree
        roots={roots}
        counts={rootCounts}
        scope={scope}
        refreshTick={treeTick}
        onSelectScope={onSelectScope}
        onAddRoot={onAddRoot}
        onRemoveRoot={onRemoveRoot}
        onRescanRoot={onRescanRoot}
      />
      <main className="center">
        <CategoryChips filter={filter} categories={categories} onChange={setFilter} />
        {retrainSuggested && (
          <div className="banner">
            Enough corrections have accumulated to improve predictions.{" "}
            <button type="button" className="mini" onClick={onRetrain} disabled={retraining}>
              {retraining ? "Retraining…" : "Retrain now"}
            </button>
          </div>
        )}
        {retrainError && (
          <div className="banner error" role="alert">
            {retrainError}{" "}
            <button type="button" className="mini" onClick={() => setRetrainError(null)} aria-label="Dismiss retraining message">
              ✕
            </button>
          </div>
        )}
        <SampleList
          rows={rows}
          total={total}
          withChoice={withChoice}
          categories={categories}
          selected={selected}
          focusedKey={focused && rowKey(focused)}
          selecting={selecting}
          sort={sort}
          loading={loading}
          onSortChange={setSort}
          onSelect={onSelect}
          onSelectRange={onSelectRange}
          onSelectAll={onSelectAll}
          currentSelection={currentSelection}
          onDrag={onDragRows}
          onVisibleRange={onVisibleRange}
          onCorrect={onCorrect}
          onAnalyzeNow={onAnalyzeNow}
          playingKey={playingRow && rowKey(playingRow)}
          columns={columns}
          onStop={stop}
        >
          <ActiveFilters filter={filter} summary={summary} onChange={setFilter} onEdit={() => setFiltersOpen(true)} />
        </SampleList>
      </main>
      <SimilarPanel
        reference={reference}
        currentId={currentId}
        scope={scope}
        roots={rootsMap}
        withChoice={withChoice}
        refreshTick={listTick}
        onPreview={(row) => {
          setCurrent(row);
          play(row);
        }}
        onUseAsReference={setReference}
        onDrag={onDrag}
        onAnalyzeNow={onAnalyzeNow}
      />
        <Waveform
          sample={current}
          reachable={current === null || rootsMap.get(current.rootId)?.state !== "offline"}
          playing={playingId !== null && playingId === currentId}
          playback={playback !== null && playback.sampleId === currentId ? playback : null}
          onPlay={(_, start) => current && play(current, start)}
          onPause={playPause}
          path={current && absolutePath(rootsMap, current)}
          onDrag={onDrag}
          onCorrectBpm={onCorrectBpm}
          showHits={quantizeOf(current, project) !== null && quantizeOf(current, project) !== "long"}
          note={<SampleChange project={project} sample={current} />}
        >
          <ProjectControls project={project} onChange={setProject} />
        </Waveform>
      <div className="bottom-bar">
        <ProgressBar
          progress={progress}
          roots={rootsMap}
          messages={messages}
          onNextMessage={() => setLastError({ drop: "shown" })}
          onDismissMessages={() => setLastError({ drop: "all" })}
        />
        <span className="version">{version}</span>
      </div>
    </div>
  );
}
